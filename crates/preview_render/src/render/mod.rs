//! Transactional XDV analysis and selected-page rendering.

mod plan;
#[cfg(test)]
mod tests;
mod walker;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;
use std::sync::Arc;

use texyon_xdv::{FileType, XdvParser};

use crate::backend::{Backend, FontId, FontStyle};
use crate::fingerprint::page_digest;
use crate::pagesize::preamble_magnification;
use crate::resource::{Resource, ResourceIdentity, ResourceProvider};
use crate::units::{SP_TO_BP, fixed_16_16, sp_to_bp};
use crate::{Destination, Link, PageRotation, RenderError};

pub(crate) use plan::{DrawOperation, ImageKind, PagePlan};
use walker::{FontArtifacts, WalkResume, Walker};

/// Counts supported and unsupported constructs encountered during analysis.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CoverageLedger {
    supported: BTreeMap<String, u64>,
    unsupported: BTreeMap<String, u64>,
}

impl CoverageLedger {
    /// Supported operation counts by stable name.
    pub fn supported(&self) -> &BTreeMap<String, u64> {
        &self.supported
    }

    /// Unsupported operation counts by stable name.
    pub fn unsupported(&self) -> &BTreeMap<String, u64> {
        &self.unsupported
    }

    fn record_supported(&mut self, name: &str) {
        *self.supported.entry(name.into()).or_default() += 1;
    }

    fn record_unsupported(&mut self, name: &str) {
        *self.unsupported.entry(name.into()).or_default() += 1;
    }
}

/// Unsupported constructs local to one page.
pub type UnsupportedSummary = BTreeMap<String, u64>;

/// Renderer-owned visual identity for one page: a digest of everything the page draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageFingerprint(pub [u8; 32]);

/// Public analysis facts for one page.
#[derive(Clone, Debug, PartialEq)]
pub struct PageVisual {
    /// Renderer-owned visual identity.
    pub fingerprint: PageFingerprint,
    /// Displayed page size in PostScript big points.
    pub size_bp: [f32; 2],
    /// How far the page is turned for display.
    pub rotation: PageRotation,
    /// Clickable regions, in page coordinates.
    pub links: Vec<Link>,
    /// Named spots on this page that a link can reach.
    pub destinations: Vec<Destination>,
    /// Unsupported constructs the page draws without.
    pub unsupported: UnsupportedSummary,
}

impl PageVisual {
    /// Where a y-down point of the typeset page lands on the displayed page.
    pub fn display_point(&self, point: (f64, f64)) -> (f64, f64) {
        let typeset_size = self.rotation.turn_size(self.size_bp);
        self.rotation.matrix(typeset_size).map_point(point)
    }

    /// Where a point of the displayed page lies on the typeset page.
    pub fn typeset_point(&self, point: (f64, f64)) -> (f64, f64) {
        self.rotation
            .inverse()
            .matrix(self.size_bp)
            .map_point(point)
    }
}

/// One rendered page payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageSvg {
    /// Zero-based document page index.
    pub page_index: usize,
    /// Self-contained SVG markup.
    pub svg: String,
}

/// Immutable result of one XDV analysis.
pub struct Analysis {
    xdv: Arc<[u8]>,
    plans: Vec<Arc<PagePlan>>,
    resources: BTreeMap<ResourceIdentity, Resource>,
    pages: Vec<Arc<PageVisual>>,
    ledger: CoverageLedger,
    reused_pages: usize,
}

impl Analysis {
    /// Exact XDV bytes against which this operation was analyzed.
    pub fn xdv(&self) -> &Arc<[u8]> {
        &self.xdv
    }

    /// Leading pages taken unchanged from the previous analysis.
    pub fn reused_pages(&self) -> usize {
        self.reused_pages
    }

    /// Page visual facts in document order.
    pub fn pages(&self) -> &[Arc<PageVisual>] {
        &self.pages
    }

    /// Coverage facts for the entire operation.
    pub fn ledger(&self) -> &CoverageLedger {
        &self.ledger
    }
}

/// Last completed walk, reusable while a document keeps its leading bytes.
struct WalkCache {
    xdv: Arc<[u8]>,
    filetype: FileType,
    plans: Vec<Arc<PagePlan>>,
    pages: Vec<Arc<PageVisual>>,
    resumes: Vec<WalkResume>,
    /// Plans of the pages past `plans` from an earlier, longer walk.
    ///
    /// A viewport-bounded edit cuts the document short, and freeing the
    /// hundreds of plans below it at once cost that keystroke several
    /// milliseconds. They go as fresh pages replace them instead.
    stale: Vec<Arc<PagePlan>>,
    resources: BTreeMap<ResourceIdentity, Resource>,
    /// Resources the `stale` plans may draw that this walk did not touch.
    stale_resources: BTreeMap<ResourceIdentity, Resource>,
}

impl WalkCache {
    /// This walk's plans from page `len` on, which a walk of `len` pages leaves stale.
    fn stale_after(
        mut self,
        len: usize,
    ) -> (Vec<Arc<PagePlan>>, BTreeMap<ResourceIdentity, Resource>) {
        self.plans.append(&mut self.stale);
        if self.plans.len() > len {
            let mut resources = self.stale_resources;
            resources.extend(self.resources);
            (self.plans.split_off(len), resources)
        } else {
            (Vec::new(), BTreeMap::new())
        }
    }

    fn plan(&self, page_index: usize) -> Option<&Arc<PagePlan>> {
        self.plans
            .get(page_index)
            .or_else(|| self.stale.get(page_index.checked_sub(self.plans.len())?))
    }
}

/// Stateful renderer that retains only immutable resources and completed facts.
pub struct HotRenderer<P> {
    provider: P,
    last_completed: Option<(Vec<Arc<PageVisual>>, CoverageLedger)>,
    fonts: FontArtifacts,
    cache: Option<WalkCache>,
}

impl<P: ResourceProvider> HotRenderer<P> {
    /// Construct a renderer around an immutable-byte resource provider.
    pub fn new(provider: P) -> Self {
        Self {
            provider,
            last_completed: None,
            fonts: FontArtifacts::default(),
            cache: None,
        }
    }

    /// Analyze every page from byte zero, freezing all resources the walk uses.
    pub fn analyze(&mut self, xdv: Arc<[u8]>) -> Result<Analysis, RenderError> {
        self.analyze_from(xdv, &[])
    }

    /// Analyze every page, reusing leading pages whose bytes are unchanged.
    ///
    /// `page_offsets` are the absolute begin-page offsets in page order. Without
    /// them, or without a matching resume point, the whole document is walked.
    pub fn analyze_from(
        &mut self,
        xdv: Arc<[u8]>,
        page_offsets: &[u32],
    ) -> Result<Analysis, RenderError> {
        let magnification = preamble_magnification(&xdv)?;
        let (mut plans, mut pages, mut walker) = match self.resumption(&xdv, page_offsets) {
            Some(resumption) => {
                let offset = resumption.offset;
                let filetype = resumption.filetype;
                let walker = Walker::resume(
                    &self.provider,
                    &mut self.fonts,
                    resumption.resume,
                    filetype,
                    resumption.earlier,
                );
                let (walker, _) = XdvParser::process_from_page(
                    Cursor::new(&xdv[offset..]),
                    walker,
                    filetype,
                    offset as u64,
                )?;
                (resumption.plans, resumption.pages, walker)
            }
            None => {
                let walker = Walker::new(&self.provider, &mut self.fonts, magnification);
                let (walker, _) = XdvParser::process(Cursor::new(&xdv), walker)?;
                (Vec::new(), Vec::new(), walker)
            }
        };
        walker.finish_page();

        let first_fresh = plans.len();
        plans.reserve(walker.pages.len());
        pages.reserve(walker.pages.len());
        for plan in walker.pages {
            pages.push(Arc::new(PageVisual {
                fingerprint: PageFingerprint(page_digest(&plan)),
                size_bp: [plan.width_bp, plan.height_bp],
                rotation: plan.rotation,
                links: plan.links.clone(),
                destinations: plan.destinations.clone(),
                unsupported: plan.unsupported.clone(),
            }));
            plans.push(Arc::new(plan));
        }

        let (stale, stale_resources) =
            self.cache.take().map_or_else(Default::default, |previous| {
                previous.stale_after(plans.len())
            });
        self.cache = Some(WalkCache {
            xdv: Arc::clone(&xdv),
            filetype: walker.filetype,
            plans: plans.clone(),
            pages: pages.clone(),
            resumes: walker.resumes,
            stale,
            resources: walker.state.resources.clone(),
            stale_resources,
        });
        Ok(Analysis {
            xdv,
            plans,
            resources: walker.state.resources,
            pages,
            ledger: walker.state.ledger,
            reused_pages: first_fresh,
        })
    }

    /// Deepest resume point the new document reaches with unchanged bytes.
    fn resumption(&self, xdv: &[u8], page_offsets: &[u32]) -> Option<Resumption> {
        let cache = self.cache.as_ref()?;
        // Only bytes the renderer compared itself count as unchanged.
        let shared = shared_prefix(xdv, &cache.xdv);
        let (resume, offset) = cache.resumes.iter().rev().find_map(|resume| {
            let offset = *page_offsets.get(resume.page_index)? as usize;
            (resume.page_index <= cache.plans.len() && offset <= shared).then_some((resume, offset))
        })?;
        let page_index = resume.page_index;
        if page_index == 0 {
            return None;
        }
        Some(Resumption {
            resume: resume.clone(),
            offset,
            filetype: cache.filetype,
            plans: cache.plans.get(..page_index)?.to_vec(),
            pages: cache.pages.get(..page_index)?.to_vec(),
            // Kept so a later edit further up can still resume.
            earlier: cache
                .resumes
                .iter()
                .filter(|earlier| earlier.page_index < page_index)
                .cloned()
                .collect(),
        })
    }

    /// Render exactly the selected pages, committing analysis facts only once all succeed.
    pub fn render_pages<B: Backend>(
        &mut self,
        analysis: &Analysis,
        page_indices: &[usize],
        backend: &mut B,
    ) -> Result<Vec<PageSvg>, RenderError> {
        let mut seen = BTreeSet::new();
        for &page_index in page_indices {
            if page_index >= analysis.plans.len() {
                return Err(RenderError::InvalidSelection(format!(
                    "page {page_index} exceeds page count {}",
                    analysis.plans.len()
                )));
            }
            if !seen.insert(page_index) {
                return Err(RenderError::InvalidSelection(format!(
                    "page {page_index} was requested twice"
                )));
            }
        }

        let mut fonts = FontHandles::default();
        let mut rendered = Vec::with_capacity(page_indices.len());
        for &page_index in page_indices {
            let page = &analysis.plans[page_index];
            backend.begin_page(page.width_bp, page.height_bp)?;
            for operation in &page.operations {
                draw(&analysis.resources, &mut fonts, backend, operation)?;
            }
            let svg = String::from_utf8(backend.finish_page()?)
                .map_err(|_| RenderError::Backend("the backend emitted non-UTF-8 SVG".into()))?;
            rendered.push(PageSvg { page_index, svg });
        }
        self.commit(analysis);
        Ok(rendered)
    }

    /// Record an analysis as completed without drawing any of its pages.
    pub fn commit(&mut self, analysis: &Analysis) {
        self.last_completed = Some((analysis.pages.clone(), analysis.ledger.clone()));
    }

    /// Free the plans an earlier, longer walk left past the last one.
    ///
    /// For a host that knows the last walk covered the whole document.
    pub fn release_stale_plans(&mut self) {
        if let Some(cache) = &mut self.cache {
            cache.stale = Vec::new();
            cache.stale_resources = BTreeMap::new();
        }
    }

    /// Draw pages of the last walk again, its stale tail included, without analysis.
    ///
    /// For a host that draws pages on demand instead of with every frame.
    pub fn render_retained<B: Backend>(
        &self,
        page_indices: &[usize],
        backend: &mut B,
    ) -> Result<Vec<(usize, Vec<u8>)>, RenderError> {
        let cache = self
            .cache
            .as_ref()
            .ok_or_else(|| RenderError::InvalidSelection("nothing has been analyzed".into()))?;
        let resources = Retained(cache);
        let mut fonts = FontHandles::default();
        let mut rendered = Vec::with_capacity(page_indices.len());
        for &page_index in page_indices {
            let page = cache.plan(page_index).ok_or_else(|| {
                RenderError::InvalidSelection(format!("page {page_index} is not retained"))
            })?;
            backend.begin_page(page.width_bp, page.height_bp)?;
            for operation in &page.operations {
                draw(&resources, &mut fonts, backend, operation)?;
            }
            rendered.push((page_index, backend.finish_page()?));
        }
        Ok(rendered)
    }

    /// Visual and coverage facts from the last transactionally completed render.
    pub fn last_completed(&self) -> Option<(&[Arc<PageVisual>], &CoverageLedger)> {
        self.last_completed
            .as_ref()
            .map(|(pages, ledger)| (pages.as_slice(), ledger))
    }
}

/// Cached walk data a new analysis can restart from.
struct Resumption {
    resume: WalkResume,
    offset: usize,
    filetype: FileType,
    plans: Vec<Arc<PagePlan>>,
    pages: Vec<Arc<PageVisual>>,
    earlier: Vec<WalkResume>,
}

/// Backend font handles registered during one `render_pages` call.
#[derive(Default)]
struct FontHandles {
    native: BTreeMap<(ResourceIdentity, u32), FontId>,
    classic: BTreeMap<(ResourceIdentity, ResourceIdentity), FontId>,
}

trait Resources {
    fn get(&self, identity: &ResourceIdentity) -> Option<&Resource>;
}

impl Resources for BTreeMap<ResourceIdentity, Resource> {
    fn get(&self, identity: &ResourceIdentity) -> Option<&Resource> {
        BTreeMap::get(self, identity)
    }
}

/// The last walk's resources, then those of the earlier walk its stale tail came from.
struct Retained<'a>(&'a WalkCache);

impl Resources for Retained<'_> {
    fn get(&self, identity: &ResourceIdentity) -> Option<&Resource> {
        self.0
            .resources
            .get(identity)
            .or_else(|| self.0.stale_resources.get(identity))
    }
}

fn resource<'a>(
    resources: &'a impl Resources,
    identity: &ResourceIdentity,
    what: &str,
) -> Result<&'a Resource, RenderError> {
    resources
        .get(identity)
        .ok_or_else(|| RenderError::Resource(format!("analyzed {what} disappeared")))
}

fn draw<B: Backend>(
    resources: &impl Resources,
    fonts: &mut FontHandles,
    backend: &mut B,
    operation: &DrawOperation,
) -> Result<(), RenderError> {
    match operation {
        DrawOperation::Rule {
            height,
            width,
            transform,
            color,
        } => backend.fill_rule(sp_to_bp(*width), sp_to_bp(*height), *transform, *color),
        DrawOperation::NativeGlyphs {
            identity,
            face_index,
            size,
            glyphs,
            color,
            extend,
            slant,
            embolden,
            vertical,
        } => {
            let font = match fonts.native.entry((*identity, *face_index)) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    let resource = resource(resources, identity, "font bytes")?;
                    *entry.insert(backend.register_font(*identity, &resource.bytes, *face_index)?)
                }
            };
            let style = FontStyle {
                extend: fixed_16_16(*extend),
                slant: fixed_16_16(*slant),
                embolden: fixed_16_16(*embolden),
                vertical: *vertical,
            };
            backend.fill_glyphs(font, sp_to_bp(*size), glyphs, *color, style)
        }
        DrawOperation::Image {
            identity,
            kind,
            transform,
            page,
            width,
            height,
        } => {
            let resource = resource(resources, identity, "image bytes")?;
            match kind {
                ImageKind::Raster => {
                    backend.draw_image(&resource.bytes, *transform, *width, *height)
                }
                ImageKind::Pdf => backend.draw_pdf(&resource.bytes, *page, *transform),
            }
        }
        DrawOperation::ClassicChars {
            program_identity,
            encoding_identity,
            scale,
            chars,
            color,
            ..
        } => {
            let font = match fonts.classic.entry((*program_identity, *encoding_identity)) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    let program = resource(resources, program_identity, "classic font")?;
                    let encoding = resource(resources, encoding_identity, "font encoding")?;
                    *entry.insert(backend.register_classic_font(
                        *program_identity,
                        &program.bytes,
                        *encoding_identity,
                        &encoding.bytes,
                    )?)
                }
            };
            backend.fill_chars(font, *scale as f32 * SP_TO_BP, chars, *color)
        }
        DrawOperation::PathFill {
            path,
            even_odd,
            transform,
            color,
        } => backend.fill_path(path, *even_odd, *transform, *color),
        DrawOperation::PathStroke {
            path,
            style,
            transform,
            color,
        } => backend.stroke_path(path, *style, *transform, *color),
        DrawOperation::ClipPath {
            path,
            even_odd,
            transform,
        } => backend.clip_path(path, *even_odd, *transform),
        DrawOperation::PopClip => backend.pop_clip(),
    }
}

fn shared_prefix(left: &[u8], right: &[u8]) -> usize {
    const WORD: usize = std::mem::size_of::<usize>();
    let limit = left.len().min(right.len());
    let mut index = 0;
    while index + WORD <= limit {
        if left[index..index + WORD] != right[index..index + WORD] {
            break;
        }
        index += WORD;
    }
    while index < limit && left[index] == right[index] {
        index += 1;
    }
    index
}
