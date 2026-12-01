//! One resident LaTeX project, driven by whichever host embeds it.
//!
//! The host decides how calls arrive (a Web Worker, a native thread) and
//! supplies the engine's support files and the project's sources. Everything
//! else, from staging edits to drawing pages, lives here so every host gets
//! the same features.
//!
//! Only one session may exist per process, since XeTeX keeps process-wide
//! state.

use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::{Instant, SystemTime},
};

use texyon_engine_xdvipdfmx::XdvipdfmxEngine;
use texyon_engine_xetex::{
    EngineCancellation, EnginePreviewConfig, TexOutcome, introspect::DefinedCommand,
};
use texyon_errors::{
    Result,
    anyhow::{anyhow, bail},
};
use texyon_io_base::MemoryIo;
use texyon_preview_protocol::{
    OperationMetrics, ProtocolLimits, RequestSeq, SourceFile, SourceLocation,
    session::{ListPatch, Outcome, PixelRect, SourceEdit},
};
use texyon_preview_render::{Backend, Destination, Link, PageVisual, ResourceProvider};

use crate::{
    AcceptedSourceSnapshot, CollectingSink, DocumentRoot, EngineSupport, ForwardSearch,
    PreviewWorkerProcessor, PublishedFrame, ResidentPreviewError, ResidentPreviewProcessor,
    ResidentXeTeX, SourceSet, WorkerRun,
    diagnostics::Diagnostic,
    raster_patch::{DrawnPages, changed_rect, crop},
    transcript::SentTranscript,
};

/// Pages either side of the visible ones that the host keeps drawn.
const RASTER_OVERSCAN: usize = 1;

/// What one pipeline operation returned. The sink cannot fail.
type PipelineRun =
    WorkerRun<Option<PublishedFrame>, ResidentPreviewError<std::convert::Infallible>>;

/// Present a foreground run in the same shape a tail continuation returns.
fn normalize(
    run: WorkerRun<PublishedFrame, ResidentPreviewError<std::convert::Infallible>>,
) -> PipelineRun {
    match run {
        WorkerRun::Complete(frame) => WorkerRun::Complete(Some(frame)),
        WorkerRun::Cancelled => WorkerRun::Cancelled,
        WorkerRun::Aborted(error) => WorkerRun::Aborted(error),
        WorkerRun::Fatal(error) => WorkerRun::Fatal(error),
    }
}

/// What the session needs from its embedder beyond the engine's support files.
pub trait SessionHost {
    /// The text of a project source the session holds no current revision
    /// of, by the caller's path spelling. `Ok(None)` means there is none.
    fn read_source(&mut self, path: &str) -> Result<Option<Vec<u8>>>;

    /// Status messages reported since the last call.
    fn take_messages(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Support files the host has handed in, and their total bytes.
    fn support_stats(&self) -> (usize, usize) {
        (0, 0)
    }
}

/// How a session is set up.
pub struct SessionConfig {
    /// Engine tuning. The session installs its own cancellation.
    pub engine: EnginePreviewConfig,
    /// Where source paths are anchored. A virtual root suits a host without a
    /// file system.
    pub root: DocumentRoot,
    /// The primary source, relative to `root`.
    pub primary: String,
    /// Leave pages out of compile output and draw them to pixels on request.
    pub raster: bool,
    /// Let a compile send only the part of a page that changed, see [`RasterPage::region`].
    pub patches: bool,
    /// Source size limits.
    pub limits: ProtocolLimits,
}

/// What a viewer draws over one page.
#[derive(PartialEq)]
pub struct PageOverlay {
    /// Clickable regions.
    pub links: Vec<Link>,
    /// Named link targets.
    pub destinations: Vec<Destination>,
}

/// One changed page's size and overlay.
#[derive(PartialEq)]
pub struct PageInfo {
    /// Zero-based page index.
    pub index: usize,
    /// Width and height in bp.
    pub size_bp: [f32; 2],
    /// Links and destinations.
    pub overlay: PageOverlay,
}

/// One page as SVG.
pub struct RenderedPage {
    /// Zero-based page index.
    pub index: usize,
    /// SVG markup.
    pub svg: String,
}

/// One page drawn to pixels, in the backend's raster layout.
pub struct RasterPage {
    /// Zero-based page index.
    pub index: usize,
    /// Where `pixels` go on the page last drawn at this scale, or `None` for the whole page.
    pub region: Option<PixelRect>,
    /// Width and height as little-endian `u32`, then RGBA rows.
    pub pixels: Vec<u8>,
}

/// Which pages the host shows, and at how many pixels per bp.
#[derive(Clone, Copy)]
struct RasterView {
    first: usize,
    last: usize,
    scale: f32,
}

/// What one compile produced, as a patch: `pages` and `rasters` hold only
/// changed pages.
pub struct CompileOutput {
    /// False for a cancelled or aborted run, whose page fields mean "keep
    /// what you have".
    pub published: bool,
    /// The changed pages as SVG, in a session that does not draw pixels.
    pub pages: Vec<RenderedPage>,
    /// The changed pages around the viewport, in a raster session.
    pub rasters: Vec<RasterPage>,
    /// Added or changed page indices.
    pub changed: Vec<usize>,
    /// Removed page indices.
    pub removed: Vec<usize>,
    /// Size and overlay of every page in `changed`.
    pub page_info: Vec<PageInfo>,
    /// Pages after this patch.
    pub page_count: usize,
    /// The TeX transcript by line, as a patch on the last report's.
    pub log: ListPatch<String>,
    /// How TeX graded the run.
    pub outcome: Outcome,
    /// Why the run was abandoned, keeping the last frame.
    pub aborted: Option<String>,
    /// Whether pages past the viewport are left to typeset.
    pub tail_pending: bool,
    /// Status lines from the host and the renderer.
    pub messages: Vec<String>,
    /// Errors and warnings by source line, as a patch on the last report's.
    pub diagnostics: ListPatch<Diagnostic>,
    /// Engine and renderer counters, including any pages drawn to pixels.
    pub metrics: OperationMetrics,
}

/// A resident project.
pub struct PreviewSession<P, B, H> {
    processor: ResidentPreviewProcessor<P, B, CollectingSink>,
    host: H,
    root: DocumentRoot,
    /// Established by the first compile.
    sources: Option<SourceSet>,
    /// Every file's text as last staged, by the caller's path spelling.
    staged: BTreeMap<String, Staged>,
    /// The host revision each staged file was pulled at.
    revisions: BTreeMap<String, u64>,
    cancellation: EngineCancellation,
    request_seq: RequestSeq,
    primary_name: String,
    log_name: String,
    xdv_name: String,
    pdf_name: String,
    limits: ProtocolLimits,
    raster: bool,
    /// What the client was last sent of each page, in a session that sends patches.
    drawn: Option<DrawnPages>,
    /// Where the last compile asked for pixels, kept for its tail.
    view: Option<RasterView>,
    /// What protocol replies last sent, which the next report is a patch against.
    transcript: SentTranscript,
}

impl<P: ResourceProvider + 'static, B: Backend + 'static, H: SessionHost> PreviewSession<P, B, H> {
    /// Create a session. The format is read on the first compile.
    pub fn new(
        config: SessionConfig,
        support: impl EngineSupport + 'static,
        provider: P,
        backend: B,
        host: H,
    ) -> Self {
        let SessionConfig {
            engine: mut engine_config,
            root,
            primary,
            raster,
            patches,
            limits,
        } = config;
        let cancellation = EngineCancellation::new();
        engine_config.cancellation = cancellation.clone();

        let engine = ResidentXeTeX::new(support, engine_config);
        let mut processor =
            ResidentPreviewProcessor::new(engine, provider, backend, CollectingSink::default());
        if raster {
            processor.pipeline_mut().draw_on_demand();
        }

        let stem = primary.strip_suffix(".tex").unwrap_or(&primary);
        let (log_name, xdv_name, pdf_name) = (
            format!("{stem}.log"),
            format!("{stem}.xdv"),
            format!("{stem}.pdf"),
        );

        Self {
            processor,
            host,
            root,
            sources: None,
            staged: BTreeMap::new(),
            revisions: BTreeMap::new(),
            cancellation,
            request_seq: RequestSeq::ZERO,
            primary_name: primary,
            log_name,
            xdv_name,
            pdf_name,
            limits,
            raster,
            drawn: patches.then(DrawnPages::default),
            view: None,
            transcript: SentTranscript::default(),
        }
    }

    /// The embedder's side of the session.
    pub fn host(&self) -> &H {
        &self.host
    }

    /// The TeX transcript as of the last report.
    pub fn log(&self) -> &[u8] {
        self.transcript.bytes()
    }

    /// A handle that stops the running operation from another thread.
    pub fn cancellation(&self) -> EngineCancellation {
        self.cancellation.clone()
    }

    /// Typeset the project at its current state.
    ///
    /// `files` is the complete set of paths the host holds with their
    /// revisions, and must include the primary. `texts` and `edits` carry new
    /// revisions, and any other revision the session lacks is read through
    /// the host. `viewport` bounds the foreground work, leaving the rest for
    /// [`continue_tail`](Self::continue_tail).
    pub fn compile(
        &mut self,
        files: BTreeMap<String, u64>,
        edits: BTreeMap<String, SourceEdit>,
        texts: BTreeMap<String, String>,
        viewport: Option<(usize, usize)>,
        scale: Option<f32>,
    ) -> Result<CompileOutput> {
        if !files.contains_key(&self.primary_name) {
            bail!(
                "the project does not contain its primary file {}",
                self.primary_name
            );
        }

        let assembled = self.assemble(&files, edits, texts)?;
        let snapshot = self.apply(assembled)?;
        self.revisions = files;

        self.begin_operation()?;
        let run = self
            .processor
            .compile(snapshot, self.request_seq, viewport, &self.cancellation);
        self.view = viewport
            .zip(scale)
            .map(|((first, last), scale)| RasterView { first, last, scale });
        self.collect(normalize(run))
    }

    /// Draw published pages to pixels at `scale` pixels per bp, whole.
    pub fn rasterize(&mut self, pages: &[usize], scale: f32) -> Result<Vec<RasterPage>> {
        Ok(self
            .draw(pages, scale)?
            .into_iter()
            .map(|(index, pixels)| {
                if let Some(drawn) = &mut self.drawn {
                    drawn.replace(index, scale, pixels.clone());
                }
                RasterPage {
                    index,
                    region: None,
                    pixels,
                }
            })
            .collect())
    }

    /// Draw changed pages, as patches against what the client has where that is smaller.
    fn rasterize_patched(&mut self, pages: &[usize], scale: f32) -> Result<Vec<RasterPage>> {
        let Some(mut drawn) = self.drawn.take() else {
            return self.rasterize(pages, scale);
        };
        let pages = self.draw(pages, scale).map(|pages| {
            pages
                .into_iter()
                .map(|(index, pixels)| {
                    let patch = drawn
                        .replace(index, scale, pixels.clone())
                        .and_then(|before| changed_rect(&before, &pixels))
                        .and_then(|rect| Some((rect, crop(&pixels, rect)?)));
                    match patch {
                        Some((rect, pixels)) => RasterPage {
                            index,
                            region: Some(rect),
                            pixels,
                        },
                        None => RasterPage {
                            index,
                            region: None,
                            pixels,
                        },
                    }
                })
                .collect()
        });
        self.drawn = Some(drawn);
        pages
    }

    fn draw(&mut self, pages: &[usize], scale: f32) -> Result<Vec<(usize, Vec<u8>)>> {
        if !self.raster {
            bail!("this session draws SVG");
        }
        self.processor
            .pipeline_mut()
            .rasterize(pages, scale)
            .map_err(|error| anyhow!("could not draw the pages: {error}"))
    }

    /// The changed pages the host is showing, drawn at its scale.
    fn rasterize_changed(&mut self, changed: &[usize]) -> Result<(Vec<RasterPage>, f64)> {
        let Some(view) = self.view.filter(|_| self.raster) else {
            return Ok((Vec::new(), 0.0));
        };
        let first = view.first.saturating_sub(RASTER_OVERSCAN);
        let last = view.last.saturating_add(RASTER_OVERSCAN);
        let pages: Vec<usize> = changed
            .iter()
            .copied()
            .filter(|index| (first..=last).contains(index))
            .collect();
        let started = Instant::now();
        let rasters = self.rasterize_patched(&pages, view.scale)?;
        Ok((rasters, started.elapsed().as_secs_f64() * 1000.0))
    }

    /// Whether a viewport-bounded compile left pages to typeset.
    pub fn has_pending_tail(&self) -> bool {
        self.processor.has_pending_tail()
    }

    /// Finish a viewport-bounded compile. `None` when nothing is pending.
    pub fn continue_tail(&mut self) -> Result<Option<CompileOutput>> {
        if !self.processor.has_pending_tail() {
            return Ok(None);
        }

        self.begin_operation()?;
        let run = self
            .processor
            .continue_tail(self.request_seq, &self.cancellation);

        if let WorkerRun::Complete(None) = run {
            return Ok(None);
        }
        self.collect(run).map(Some)
    }

    /// Advance the request sequence and re-arm cancellation for a new operation.
    fn begin_operation(&mut self) -> Result<()> {
        self.request_seq = self
            .request_seq
            .checked_next()
            .map_err(|_| anyhow!("request sequence exhausted"))?;
        // A cancel stops the operation it found, not every later one.
        self.cancellation.rearm();
        Ok(())
    }

    /// Ask the engine to stop at its next cooperative cancellation point.
    pub fn cancel(&self) {
        self.cancellation.request();
    }

    /// Every control sequence the engine has defined, for completion.
    pub fn defined_commands(&self) -> Vec<DefinedCommand> {
        self.processor.defined_commands()
    }

    /// Find the boxes a source line produced.
    pub fn forward_search(&self, path: &str, line: usize) -> ForwardSearch {
        self.processor.forward_search(path, line)
    }

    /// Find which source line produced a point, with the path spelled
    /// relative to the document root as the caller spells it.
    pub fn backward_search(
        &self,
        page_index: usize,
        h_bp: f64,
        v_bp: f64,
    ) -> Option<SourceLocation> {
        let mut found = self.processor.backward_search(page_index, h_bp, v_bp)?;
        let root = self.root.path().to_string_lossy();
        if let Some(relative) = found
            .path
            .strip_prefix(root.as_ref())
            .and_then(|path| path.strip_prefix(['/', '\\']))
        {
            found.path = relative.to_owned();
        }
        Some(found)
    }

    /// Typeset the whole document again from the top, so what it reads back
    /// from its own last run (the `.aux`, the `.toc`) is read afresh.
    ///
    /// Also returns whether any such file came out different, which means
    /// another pass would typeset differently.
    pub fn full_pass(&mut self) -> Result<(CompileOutput, bool)> {
        let Some(sources) = self.sources.as_ref() else {
            bail!("nothing has been typeset yet");
        };
        let snapshot = sources.snapshot();
        let skip = [self.log_name.as_str(), self.xdv_name.as_str()];
        let before = self.processor.engine().written_fingerprint(&skip);

        self.begin_operation()?;
        self.processor.replay_from_start();
        let run = self
            .processor
            .compile(snapshot, self.request_seq, None, &self.cancellation);
        let output = self.collect(normalize(run))?;

        let skip = [self.log_name.as_str(), self.xdv_name.as_str()];
        let rerun = self.processor.engine().written_fingerprint(&skip) != before;
        Ok((output, rerun))
    }

    /// Run the preview's own XDV through xdvipdfmx, so the export matches
    /// what is on screen.
    ///
    /// Refuses while a tail is pending, which would truncate the PDF. `now`
    /// is the creation date to record, since the engine's clock is pinned.
    pub fn export_pdf(&mut self, now: SystemTime) -> Result<Vec<u8>> {
        let Some(document) = self.processor.pipeline().last_document() else {
            bail!("nothing has been typeset yet");
        };

        if self.processor.has_pending_tail() {
            bail!("the document has pages left to typeset; settle the tail before exporting");
        }

        // xdvipdfmx writes to the terminal without checking the handle, so
        // the sink has to be real.
        let mut files = MemoryIo::new(true);
        files.create_entry(&self.xdv_name, document.bytes().to_vec());

        {
            let _registry = PdfFileRegistryLoan::take();
            let (xdv_name, pdf_name) = (self.xdv_name.as_str(), self.pdf_name.as_str());
            self.processor
                .engine_mut()
                .with_support(&mut files, &mut |launcher| {
                    let mut engine = XdvipdfmxEngine::default();
                    engine.build_date(now);
                    engine.process(launcher, xdv_name, pdf_name)
                })
                .map_err(|error| anyhow!("could not write the PDF: {error}"))?;
        }

        let pdf = files
            .files
            .borrow_mut()
            .remove(&self.pdf_name)
            .ok_or_else(|| anyhow!("xdvipdfmx finished without writing {}", self.pdf_name))?;
        Ok(pdf.data)
    }

    /// Release the engine's process-global resources.
    pub fn finish(&mut self) -> Result<()> {
        self.processor
            .shutdown()
            .map_err(|error| anyhow!("{error}"))
    }

    /// Resolve a revision manifest into file texts, splicing in the edits
    /// made to ones held and pulling the rest from the host.
    fn assemble(
        &mut self,
        files: &BTreeMap<String, u64>,
        mut edits: BTreeMap<String, SourceEdit>,
        mut texts: BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, Staged>> {
        let mut assembled = BTreeMap::new();
        for (path, revision) in files {
            let held = self.staged.get(path);
            let held_revision = self.revisions.get(path);
            let spliced = edits.remove(path).and_then(|edit| {
                held.filter(|_| held_revision == Some(&edit.base))?
                    .splice(&edit)
            });

            let text = if held_revision == Some(revision) {
                held.cloned()
                    .ok_or_else(|| anyhow!("revision held for {path} but no text staged"))?
            } else if let Some(spliced) = spliced {
                spliced
            } else if let Some(text) = texts.remove(path) {
                Staged::new(text)
            } else {
                let bytes = self
                    .host
                    .read_source(path)?
                    .ok_or_else(|| anyhow!("the host has no source for {path}"))?;
                Staged::new(
                    String::from_utf8(bytes)
                        .map_err(|error| anyhow!("the source {path} is not UTF-8: {error}"))?,
                )
            };
            assembled.insert(path.clone(), text);
        }
        Ok(assembled)
    }

    /// Stage this file set into the source authority, creating it on first use.
    fn apply(&mut self, files: BTreeMap<String, Staged>) -> Result<AcceptedSourceSnapshot> {
        let Some(sources) = self.sources.as_mut() else {
            let primary_text = files.get(&self.primary_name).ok_or_else(|| {
                anyhow!(
                    "the project does not contain its primary file {}",
                    self.primary_name
                )
            })?;
            let children = files
                .iter()
                .filter(|(path, _)| **path != self.primary_name)
                .map(|(path, staged)| SourceFile {
                    path: path.clone(),
                    text: staged.text.to_string(),
                })
                .collect();

            let set = SourceSet::initialize(
                self.root.clone(),
                &self.primary_name,
                primary_text.text.to_string(),
                children,
                self.limits,
            )
            .map_err(|error| anyhow!("invalid sources: {error}"))?;

            self.staged = files;
            return Ok(self.sources.insert(set).snapshot());
        };

        // Unchanged files are skipped, since every accepted replacement
        // advances the revision even for identical bytes.
        for (path, staged) in &files {
            if self.staged.get(path).map(|held| &held.text) == Some(&staged.text) {
                continue;
            }
            sources
                .replace_shared(Some(path), Arc::clone(&staged.text))
                .map_err(|error| anyhow!("invalid source {path}: {error}"))?;
        }

        self.staged = files;
        Ok(sources.snapshot())
    }

    /// Turn one pipeline run into the report the host receives.
    fn collect(&mut self, run: PipelineRun) -> Result<CompileOutput> {
        let mut messages = self.host.take_messages();
        let (outcome, aborted) = match run {
            WorkerRun::Complete(Some(published)) => (outcome(published.tex_outcome), None),
            WorkerRun::Complete(None) | WorkerRun::Cancelled => (Outcome::Warnings, None),
            WorkerRun::Aborted(error) => (Outcome::Warnings, Some(error.to_string())),
            // A fatal error poisons the session, so the host must start a new one.
            WorkerRun::Fatal(error) => bail!("the preview session failed: {error}"),
        };

        let mut metrics = self.processor.sink().metrics();
        let tail_pending = self.processor.sink().tail_pending();
        let frame = self.processor.sink_mut().take();
        let published = frame.is_some();

        let (page_count, changed, removed) = match frame {
            Some(frame) => (frame.page_count, frame.changed, frame.removed),
            None => Default::default(),
        };
        let changed_indices: Vec<usize> = changed.iter().map(|page| page.page_index).collect();

        let (rasters, raster_ms) = if published {
            // The frame is published, so report it and let the viewer ask for its stale pages again.
            self.rasterize_changed(&changed_indices)
                .unwrap_or_else(|error| {
                    messages.push(format!("{error:#}"));
                    (Vec::new(), 0.0)
                })
        } else {
            (Vec::new(), 0.0)
        };

        if published {
            let approximated = unsupported_summary(
                self.processor
                    .pipeline()
                    .publisher()
                    .belief()
                    .pages()
                    .iter()
                    .map(|page| page.visual.as_ref()),
            );
            if !approximated.is_empty() {
                messages.push(format!(
                    "the renderer approximated: {}",
                    approximated.join(", ")
                ));
            }
        }

        let raster = self.raster;
        let mut pages = Vec::new();
        let mut page_info = Vec::with_capacity(changed.len());
        for page in changed {
            if !raster {
                pages.push(RenderedPage {
                    index: page.page_index,
                    svg: page.svg.to_string(),
                });
            }
            page_info.push(PageInfo {
                index: page.page_index,
                size_bp: page.visual.size_bp,
                overlay: PageOverlay {
                    links: page.visual.links.clone(),
                    destinations: page.visual.destinations.clone(),
                },
            });
        }

        metrics.pages_rendered += rasters.len();
        metrics.render_ms += raster_ms;

        // Taken only once nothing can fail, so a lost report is covered by the next.
        let log = self.transcript.patch(
            self.processor
                .engine()
                .written_file(&self.log_name)
                .as_deref()
                .unwrap_or_default(),
        );
        let diagnostics = self.processor.engine_mut().take_diagnostics_patch();

        Ok(CompileOutput {
            published,
            pages,
            rasters,
            changed: changed_indices,
            removed,
            page_count,
            page_info,
            log,
            outcome,
            aborted,
            tail_pending,
            messages,
            diagnostics,
            metrics,
        })
    }
}

/// One file's text as the session holds it.
#[derive(Clone)]
struct Staged {
    text: Arc<str>,
    /// Lets UTF-16 offsets be used as byte offsets without a scan.
    ascii: bool,
    /// Where the last edit ended, so the next one, usually close by, scans from there.
    mark: Mark,
}

/// A UTF-16 offset into a text and the byte offset of the same character boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Mark {
    units: usize,
    byte: usize,
}

impl Staged {
    fn new(text: String) -> Self {
        let ascii = text.is_ascii();
        Self {
            text: Arc::from(text),
            ascii,
            mark: Mark::default(),
        }
    }

    /// The text with `edit` applied, or `None` when its range does not fit.
    fn splice(&self, edit: &SourceEdit) -> Option<Self> {
        if edit.from > edit.to {
            return None;
        }
        let (from, to) = if self.ascii {
            (edit.from, edit.to)
        } else {
            let from = byte_offset_from(&self.text, self.mark, edit.from)?;
            (
                from,
                from + byte_offset(&self.text[from..], edit.to - edit.from)?,
            )
        };
        let before = self.text.get(..from)?;
        let after = self.text.get(to..)?;

        let mut text = String::with_capacity(before.len() + edit.insert.len() + after.len());
        text.push_str(before);
        text.push_str(&edit.insert);
        text.push_str(after);
        Some(Self {
            text: Arc::from(text),
            ascii: self.ascii && edit.insert.is_ascii(),
            mark: Mark {
                units: edit.from + edit.insert.encode_utf16().count(),
                byte: from + edit.insert.len(),
            },
        })
    }
}

/// The byte offset `units` UTF-16 code units into `text`, if one falls there.
/// The byte offset `units` UTF-16 units into `text`, scanning from `mark` either way.
fn byte_offset_from(text: &str, mark: Mark, units: usize) -> Option<usize> {
    if units >= mark.units {
        return byte_offset(text.get(mark.byte..)?, units - mark.units)
            .map(|offset| mark.byte + offset);
    }
    let mut counted = mark.units;
    for (offset, character) in text.get(..mark.byte)?.char_indices().rev() {
        counted = counted.checked_sub(character.len_utf16())?;
        if counted <= units {
            return (counted == units).then_some(offset);
        }
    }
    None
}

fn byte_offset(text: &str, units: usize) -> Option<usize> {
    let mut counted = 0;
    for (offset, character) in text.char_indices() {
        if counted >= units {
            return (counted == units).then_some(offset);
        }
        counted += character.len_utf16();
    }
    (counted == units).then_some(text.len())
}

fn outcome(outcome: TexOutcome) -> Outcome {
    match outcome {
        TexOutcome::Spotless => Outcome::Spotless,
        TexOutcome::Warnings => Outcome::Warnings,
        TexOutcome::Errors => Outcome::Errors,
    }
}

unsafe extern "C" {
    fn pdf_files_suspend() -> *mut std::ffi::c_void;
    fn pdf_files_restore(state: *mut std::ffi::c_void);
    fn pdf_files_close_if_open();
}

/// Lends `pdf_io`'s process-global open-PDF registry to one xdvipdfmx run.
///
/// A resident XeTeX session holds it for its whole life, and `pdf_files_init`
/// asserts it is vacant. Restoring on drop survives the bridge's longjmp.
struct PdfFileRegistryLoan(*mut std::ffi::c_void);

impl PdfFileRegistryLoan {
    fn take() -> Self {
        // SAFETY: takes no arguments, called from the engines' only thread.
        Self(unsafe { pdf_files_suspend() })
    }
}

impl Drop for PdfFileRegistryLoan {
    fn drop(&mut self) {
        // SAFETY: called on the engines' thread, and `self.0` came from
        // pdf_files_suspend. Closing first discards whatever an aborted run
        // left installed.
        unsafe {
            pdf_files_close_if_open();
            pdf_files_restore(self.0);
        }
    }
}

/// Constructs the renderer had to approximate, counted across the document.
fn unsupported_summary<'a>(visuals: impl Iterator<Item = &'a PageVisual>) -> Vec<String> {
    let mut counts: HashMap<&str, u64> = HashMap::new();

    for page in visuals {
        for (name, count) in &page.unsupported {
            *counts.entry(name.as_str()).or_default() += count;
        }
    }

    let mut summary: Vec<_> = counts.into_iter().collect();
    summary.sort_unstable();
    summary
        .into_iter()
        .map(|(name, count)| format!("{name} ({count})"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Mark, SourceEdit, Staged, byte_offset};

    fn edit(from: usize, to: usize, insert: &str) -> SourceEdit {
        SourceEdit {
            base: 0,
            from,
            to,
            insert: insert.into(),
        }
    }

    fn spliced(text: &str, from: usize, to: usize, insert: &str) -> Option<String> {
        Staged::new(text.into())
            .splice(&edit(from, to, insert))
            .map(|staged| staged.text.to_string())
    }

    #[test]
    fn splices_ascii_by_offset() {
        assert_eq!(spliced("abcdef", 2, 4, "XY").as_deref(), Some("abXYef"));
        assert_eq!(spliced("abc", 3, 3, "!").as_deref(), Some("abc!"));
    }

    #[test]
    fn splices_utf16_offsets_past_wide_characters() {
        // The emoji is two UTF-16 units and four UTF-8 bytes.
        assert_eq!(spliced("é😀x", 3, 4, "y").as_deref(), Some("é😀y"));
        assert_eq!(spliced("é😀x", 1, 3, "").as_deref(), Some("éx"));
    }

    #[test]
    fn refuses_ranges_that_do_not_fit() {
        assert_eq!(spliced("abc", 2, 1, ""), None);
        assert_eq!(spliced("abc", 1, 9, ""), None);
        // Inside a surrogate pair.
        assert_eq!(spliced("😀", 1, 2, ""), None);
    }

    #[test]
    fn non_ascii_insert_switches_to_scanning() {
        let staged = Staged::new("ab".into()).splice(&edit(1, 1, "😀")).unwrap();
        assert!(!staged.ascii);
        let next = staged.splice(&edit(3, 4, "c")).unwrap();
        assert_eq!(&*next.text, "a😀c");
    }

    #[test]
    fn edits_on_either_side_of_the_last_one_land_past_wide_characters() {
        // Each emoji is two UTF-16 units and four UTF-8 bytes.
        let staged = Staged::new("é1😀2😀3".into());
        let after_end = staged.splice(&edit(8, 8, "!")).unwrap();
        assert_eq!(&*after_end.text, "é1😀2😀3!");
        assert_eq!(after_end.mark, Mark { units: 9, byte: 14 });

        let before = after_end.splice(&edit(4, 5, "two")).unwrap();
        assert_eq!(&*before.text, "é1😀two😀3!");
        assert_eq!(before.mark, Mark { units: 7, byte: 10 });

        let after = before.splice(&edit(9, 10, "three")).unwrap();
        assert_eq!(&*after.text, "é1😀two😀three!");
        assert_eq!(
            after.mark,
            Mark {
                units: 14,
                byte: 19
            }
        );
    }

    #[test]
    fn a_range_inside_a_surrogate_pair_is_refused_either_side_of_the_mark() {
        let staged = Staged::new("😀a😀".into())
            .splice(&edit(3, 3, "b"))
            .unwrap();
        assert_eq!(staged.mark, Mark { units: 4, byte: 6 });
        assert!(staged.splice(&edit(1, 1, "x")).is_none());
        assert!(staged.splice(&edit(5, 5, "x")).is_none());
        assert_eq!(&*staged.splice(&edit(0, 0, "x")).unwrap().text, "x😀ab😀");
        assert_eq!(&*staged.splice(&edit(6, 6, "x")).unwrap().text, "😀ab😀x");
    }

    #[test]
    fn byte_offset_counts_utf16_units() {
        assert_eq!(byte_offset("a😀b", 3), Some(5));
        assert_eq!(byte_offset("a😀b", 4), Some(6));
        assert_eq!(byte_offset("a😀b", 5), None);
    }
}
