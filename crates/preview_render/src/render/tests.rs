use super::*;
use crate::resource::{ResourceKind, ResourceRequest};
use crate::testxdv::XdvBuilder;
use crate::{
    Color, LinkAction, Matrix, Path, PathCommand, PositionedChar, PositionedGlyph, RectBp,
    StrokeStyle,
};
use sha2::{Digest, Sha256};
use std::cell::RefCell;

const ONE_PAGE: &[u8] = include_bytes!("../../../../tests/tex-outputs/the_letter_a.xdv");
const IMAGE_PAGE: &[u8] = include_bytes!("../../../../tests/tex-outputs/redbox_png.xdv");

struct MutableResources(RefCell<Vec<u8>>);

struct ClassicResources;
struct BuiltinClassicResources;
struct MappedClassicResources;

impl ResourceProvider for MutableResources {
    fn resolve(&self, _request: &ResourceRequest) -> Result<Option<Resource>, RenderError> {
        Ok(Some(Resource::from_bytes(self.0.borrow().clone())))
    }
}

impl ResourceProvider for ClassicResources {
    fn resolve(&self, request: &ResourceRequest) -> Result<Option<Resource>, RenderError> {
        let bytes = match request.kind {
            ResourceKind::Tfm => {
                let mut bytes = crate::tfm::tests::synthetic_tfm();
                bytes[4..6].copy_from_slice(&97u16.to_be_bytes());
                bytes[6..8].copy_from_slice(&97u16.to_be_bytes());
                bytes
            }
            ResourceKind::FontProgram => b"font-program".to_vec(),
            ResourceKind::Encoding => b"/Encoding [ /A ] def".to_vec(),
            _ => return Ok(None),
        };
        Ok(Some(Resource::from_bytes(bytes)))
    }
}

impl ResourceProvider for BuiltinClassicResources {
    fn resolve(&self, request: &ResourceRequest) -> Result<Option<Resource>, RenderError> {
        let bytes: &[u8] = match request.kind {
            ResourceKind::Tfm => include_bytes!("../../../../tests/assets/cmr10.tfm"),
            ResourceKind::FontProgram => include_bytes!("../../../../tests/assets/cmr10.pfb"),
            ResourceKind::Encoding => return Ok(None),
            _ => return Ok(None),
        };
        Ok(Some(Resource::from_bytes(bytes)))
    }
}

impl ResourceProvider for MappedClassicResources {
    fn resolve(&self, request: &ResourceRequest) -> Result<Option<Resource>, RenderError> {
        let bytes: Option<&[u8]> = match (request.kind, request.name.as_str()) {
            (ResourceKind::FontMap, "pdftex.map") => {
                Some(b"cmr10 CMR10 \"TeXBase1Encoding ReEncodeFont\" <mapped.enc <mapped.pfb\n")
            }
            (ResourceKind::Tfm, "cmr10") => {
                Some(include_bytes!("../../../../tests/assets/cmr10.tfm"))
            }
            (ResourceKind::FontProgram, "mapped.pfb") => {
                Some(include_bytes!("../../../../tests/assets/cmr10.pfb"))
            }
            (ResourceKind::Encoding, "mapped.enc") => Some(b"/Encoding [ /A ] def"),
            _ => None,
        };
        Ok(bytes.map(Resource::from_bytes))
    }
}

fn rule_xdv(color_special: &str) -> Arc<[u8]> {
    let mut xdv = XdvBuilder::new(1000);
    xdv.begin_page();
    xdv.special(color_special)
        .set_rule(65_536, 131_072)
        .end_page();
    Arc::from(xdv.finish())
}

/// One rule per page, so documents can share bytes up to a chosen page.
fn paged_xdv(widths: &[i32]) -> (Arc<[u8]>, Vec<u32>) {
    let mut xdv = XdvBuilder::new(1000);
    let offsets = widths
        .iter()
        .map(|&width| {
            let offset = xdv.begin_page();
            xdv.set_rule(65_536, width).end_page();
            offset
        })
        .collect();
    (Arc::from(xdv.finish()), offsets)
}

#[test]
fn resumed_analysis_matches_a_complete_walk_of_the_same_document() {
    let pages = 40;
    let first: Vec<i32> = (0..pages).map(|index| 1_000 + index).collect();
    let mut second = first.clone();
    for width in second.iter_mut().skip(33) {
        *width += 7;
    }
    let (before, before_offsets) = paged_xdv(&first);
    let (after, after_offsets) = paged_xdv(&second);
    assert_eq!(
        before_offsets, after_offsets,
        "page geometry must be stable"
    );

    let mut warm = HotRenderer::new(ClassicResources);
    let baseline = warm
        .analyze_from(Arc::clone(&before), &before_offsets)
        .unwrap();
    assert_eq!(baseline.reused_pages(), 0);
    let resumed = warm
        .analyze_from(Arc::clone(&after), &after_offsets)
        .unwrap();

    let mut cold = HotRenderer::new(ClassicResources);
    let complete = cold
        .analyze_from(Arc::clone(&after), &after_offsets)
        .unwrap();
    assert_eq!(complete.reused_pages(), 0);

    assert!(
        resumed.reused_pages() >= 24,
        "expected substantial reuse, got {}",
        resumed.reused_pages()
    );
    assert_eq!(resumed.pages(), complete.pages());
    assert_eq!(resumed.ledger(), complete.ledger());
    assert_eq!(resumed.plans.len(), complete.plans.len());
    for (index, (left, right)) in resumed.plans.iter().zip(&complete.plans).enumerate() {
        assert_eq!(
            page_digest(left),
            page_digest(right),
            "page {index} differs"
        );
    }
}

#[test]
fn reuse_survives_an_edit_that_moves_back_up_the_document() {
    let pages = 40;
    let base: Vec<i32> = (0..pages).map(|index| 1_000 + index).collect();
    let mut deep = base.clone();
    deep[35] += 7;
    let mut shallow = base.clone();
    shallow[12] += 9;

    let (first, first_offsets) = paged_xdv(&base);
    let (second, second_offsets) = paged_xdv(&deep);
    let (third, third_offsets) = paged_xdv(&shallow);

    let mut warm = HotRenderer::new(ClassicResources);
    warm.analyze_from(first, &first_offsets).unwrap();
    let deep_walk = warm.analyze_from(second, &second_offsets).unwrap();
    assert!(deep_walk.reused_pages() >= 24);
    let shallow_walk = warm
        .analyze_from(Arc::clone(&third), &third_offsets)
        .unwrap();
    assert!(
        shallow_walk.reused_pages() >= 8,
        "an edit above the last resume point lost all reuse: {}",
        shallow_walk.reused_pages()
    );

    let mut cold = HotRenderer::new(ClassicResources);
    let complete = cold.analyze_from(third, &third_offsets).unwrap();
    assert_eq!(shallow_walk.pages(), complete.pages());
    assert_eq!(shallow_walk.ledger(), complete.ledger());
}

#[test]
fn a_changed_leading_page_defeats_reuse() {
    let pages = 40;
    let first: Vec<i32> = (0..pages).map(|index| 1_000 + index).collect();
    let mut second = first.clone();
    second[0] += 3;
    let (before, offsets) = paged_xdv(&first);
    let (after, after_offsets) = paged_xdv(&second);

    let mut warm = HotRenderer::new(ClassicResources);
    warm.analyze_from(before, &offsets).unwrap();
    let resumed = warm
        .analyze_from(Arc::clone(&after), &after_offsets)
        .unwrap();
    assert_eq!(resumed.reused_pages(), 0);

    let mut cold = HotRenderer::new(ClassicResources);
    let complete = cold.analyze_from(after, &after_offsets).unwrap();
    assert_eq!(resumed.pages(), complete.pages());
}

/// Two specials with a rule between them, so they sit at different positions.
fn bracketed_link_xdv(open: &str, close: &str) -> Arc<[u8]> {
    let mut xdv = XdvBuilder::new(1000);
    xdv.begin_page();
    xdv.special(open)
        .set_rule(655_360, 1_310_720)
        .special(close)
        .end_page();
    Arc::from(xdv.finish())
}

#[test]
fn a_page_rotation_turns_that_page_and_its_overlay_only() {
    let mut xdv = XdvBuilder::new(1000);
    for put in [
        "pdf: put @thispage <</Tabs /S>>",
        "pdf: put @thispage <</Rotate 90>>",
        "pdf:put @thispage <</Rotate 180>>",
        "pdf: put @thispage <</Rotate -90>>",
        "pdf: put @thispage <</Tabs /S>>",
    ] {
        xdv.begin_page();
        xdv.special("pdf:pagesize width 612bp height 792bp")
            .special("pdf:dest (target) [@thispage /XYZ @xpos @ypos null]")
            .special("pdf:bann <</A<</S/GoTo/D(target)>>>>")
            .set_rule(655_360, 1_310_720)
            .special("pdf:eann")
            .special(put)
            .end_page();
    }
    let analysis = HotRenderer::new(())
        .analyze(Arc::from(xdv.finish()))
        .unwrap();
    let pages = analysis.pages();
    assert_eq!(
        pages.iter().map(|page| page.size_bp).collect::<Vec<_>>(),
        [
            [612., 792.],
            [792., 612.],
            [612., 792.],
            [792., 612.],
            [612., 792.]
        ]
    );

    let upright = |x: f32, y: f32| (x, y);
    let turns: [&dyn Fn(f32, f32) -> (f32, f32); 5] = [
        &upright,
        &|x, y| (792. - y, x),
        &|x, y| (612. - x, 792. - y),
        &|x, y| (y, 612. - x),
        &upright,
    ];
    let rect = pages[0].links[0].rect;
    let destination = &pages[0].destinations[0];
    let DrawOperation::Rule {
        transform: rule, ..
    } = analysis.plans[0].operations[0]
    else {
        panic!("expected the rule first");
    };
    for ((page, plan), turn) in pages.iter().zip(&analysis.plans).zip(turns) {
        let (x0, y0) = turn(rect.left, rect.top);
        let (x1, y1) = turn(rect.right, rect.bottom);
        assert_eq!(
            page.links[0].rect,
            RectBp {
                left: x0.min(x1),
                top: y0.min(y1),
                right: x0.max(x1),
                bottom: y0.max(y1),
            }
        );
        assert_eq!(
            (page.destinations[0].x_bp, page.destinations[0].y_bp),
            turn(destination.x_bp, destination.y_bp)
        );
        let DrawOperation::Rule { transform, .. } = plan.operations[0] else {
            panic!("expected the rule first");
        };
        let corner = rule.map_point((4., 8.));
        let turned = turn(corner.0 as f32, corner.1 as f32);
        assert_eq!(
            transform.map_point((4., 8.)),
            (turned.0.into(), turned.1.into())
        );

        let typeset = (16., 35.);
        let display = turn(16., 35.);
        let display = (display.0.into(), display.1.into());
        assert_eq!(page.display_point(typeset), display);
        assert_eq!(page.typeset_point(display), typeset);
    }
}

fn special_xdv(specials: &[&str]) -> Arc<[u8]> {
    Arc::from(XdvBuilder::specials_page(specials))
}

fn pdf_code_xdv(specials: &[&str]) -> Arc<[u8]> {
    let owned: Vec<_> = specials
        .iter()
        .map(|special| format!("pdf:code {special}"))
        .collect();
    let borrowed: Vec<_> = owned.iter().map(String::as_str).collect();
    special_xdv(&borrowed)
}

fn wrap_page_in_transform(xdv: &[u8], matrix: &str) -> Arc<[u8]> {
    let mut bytes = xdv.to_vec();
    let bop = bytes.iter().position(|byte| *byte == 139).unwrap();
    let content = bop + 45;
    let eop = bytes[content..]
        .iter()
        .position(|byte| *byte == 140)
        .map(|offset| content + offset)
        .unwrap();
    let begin = format!("pdf:btrans matrix {matrix}");
    let special = |text: &str| {
        let mut encoded = vec![239, text.len() as u8];
        encoded.extend_from_slice(text.as_bytes());
        encoded
    };
    let begin = special(&begin);
    let end = special("pdf:etrans");
    bytes.splice(eop..eop, end);
    bytes.splice(content..content, begin);

    let post = bytes.iter().position(|byte| *byte == 248).unwrap();
    let post_post = bytes.iter().position(|byte| *byte == 249).unwrap();
    bytes[post_post + 1..post_post + 5].copy_from_slice(&(post as u32).to_be_bytes());
    Arc::from(bytes)
}

fn styled_native_xdv() -> Arc<[u8]> {
    let mut define = vec![252];
    define.extend(0i32.to_be_bytes());
    define.extend((10i32 << 16).to_be_bytes());
    define.extend(0x7300u16.to_be_bytes());
    define.push(4);
    define.extend(b"font");
    define.extend(2u32.to_be_bytes());
    define.extend(0xff000080u32.to_be_bytes());
    define.extend((2u32 << 16).to_be_bytes());
    define.extend((-16_384i32).to_be_bytes());
    define.extend(6_554u32.to_be_bytes());
    let mut glyphs = vec![253];
    glyphs.extend((12i32 << 16).to_be_bytes());
    glyphs.extend(1u16.to_be_bytes());
    glyphs.extend(0i32.to_be_bytes());
    glyphs.extend(0i32.to_be_bytes());
    glyphs.extend(34u16.to_be_bytes());

    let mut xdv = XdvBuilder::new(1000);
    xdv.begin_page();
    xdv.raw(&define).raw(&glyphs).end_page();
    Arc::from(xdv.finish())
}

#[test]
fn real_xdv_without_its_tfm_reports_it_missing() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    assert_eq!(analysis.pages().len(), 1);
    assert!(analysis.pages()[0].unsupported.contains_key("missing-tfm"));
    assert!(analysis.ledger().unsupported().contains_key("missing-tfm"));
}

#[test]
fn approximated_pages_keep_their_fingerprint_across_analyses() {
    let mut renderer = HotRenderer::new(());
    let first = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    let second = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    assert!(!first.pages()[0].unsupported.is_empty());
    assert_eq!(first.pages()[0].fingerprint, second.pages()[0].fingerprint);
}

#[test]
fn resource_identity_uses_exact_bytes() {
    let resource = Resource::from_bytes(b"font".to_vec());
    let expected: [u8; 32] = Sha256::digest(b"font").into();
    assert_eq!(resource.identity, ResourceIdentity(expected));
}

#[test]
fn duplicate_or_missing_page_selection_is_transactional() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    let mut backend = crate::NullBackend;
    assert!(
        renderer
            .render_pages(&analysis, &[0, 0], &mut backend)
            .is_err()
    );
    assert!(renderer.last_completed().is_none());
    assert!(
        renderer
            .render_pages(&analysis, &[1], &mut backend)
            .is_err()
    );
    assert!(renderer.last_completed().is_none());
    assert_eq!(
        renderer
            .render_pages(&analysis, &[0], &mut backend)
            .unwrap()
            .len(),
        1
    );
    assert!(renderer.last_completed().is_some());
}

#[test]
fn same_name_image_overwrite_changes_the_analyzed_identity() {
    let mut renderer = HotRenderer::new(MutableResources(RefCell::new(b"first".to_vec())));
    let first = renderer.analyze(Arc::from(IMAGE_PAGE)).unwrap();
    let first_identity = first.plans[0]
        .operations
        .iter()
        .find_map(|operation| match operation {
            DrawOperation::Image { identity, .. } => Some(*identity),
            _ => None,
        })
        .unwrap();
    renderer.provider.0.replace(b"second".to_vec());
    let second = renderer.analyze(Arc::from(IMAGE_PAGE)).unwrap();
    let second_identity = second.plans[0]
        .operations
        .iter()
        .find_map(|operation| match operation {
            DrawOperation::Image { identity, .. } => Some(*identity),
            _ => None,
        })
        .unwrap();

    assert_ne!(first_identity, second_identity);
    assert_eq!(&*first.resources[&first_identity].bytes, b"first");
    assert_eq!(&*second.resources[&second_identity].bytes, b"second");
}

#[test]
fn drawing_color_participates_in_a_stable_fingerprint() {
    let mut renderer = HotRenderer::new(());
    let red = renderer.analyze(rule_xdv("color rgb 1 0 0")).unwrap();
    let blue = renderer
        .analyze(rule_xdv("pdfcolorstack 0 set (0 0 1 rg)"))
        .unwrap();
    assert!(red.pages()[0].unsupported.is_empty());
    assert!(blue.pages()[0].unsupported.is_empty());
    assert_ne!(red.pages()[0].fingerprint, blue.pages()[0].fingerprint);
}

#[test]
fn dvips_color_names_draw_like_their_cmyk_values() {
    let mut renderer = HotRenderer::new(());
    let named = renderer.analyze(rule_xdv("color push  Red")).unwrap();
    let cmyk = renderer.analyze(rule_xdv("color cmyk 0 1 1 0")).unwrap();
    assert!(named.pages()[0].unsupported.is_empty());
    assert!(named.pages()[0].unsupported.is_empty());
    assert_eq!(named.pages()[0].fingerprint, cmyk.pages()[0].fingerprint);
}

#[test]
fn pdf_code_fragments_form_a_stable_clipped_path_plan() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(pdf_code_xdv(&[
            "q",
            "1 0 0 rg",
            "0 0 10 10 re",
            "W n",
            "0 0 20 20 re f",
            "Q",
        ]))
        .unwrap();
    assert!(analysis.pages()[0].unsupported.is_empty());
    assert!(analysis.pages()[0].unsupported.is_empty());
    assert!(matches!(
        analysis.plans[0].operations.as_slice(),
        [
            DrawOperation::ClipPath { .. },
            DrawOperation::PathFill { .. },
            DrawOperation::PopClip
        ]
    ));
}

#[test]
fn wrapper_transforms_compose_into_images_and_restore() {
    let mut renderer = HotRenderer::new(MutableResources(RefCell::new(b"image".to_vec())));
    let analysis = renderer
        .analyze(special_xdv(&[
            "pdf:btrans matrix 2 0 0 3 4 5",
            "x:scale 10 20",
            "pdf:image (figure.png)",
            "pdf:etrans",
            "pdf:image (figure.png)",
        ]))
        .unwrap();
    let transforms: Vec<_> = analysis.plans[0]
        .operations
        .iter()
        .filter_map(|operation| match operation {
            DrawOperation::Image { transform, .. } => Some(*transform),
            _ => None,
        })
        .collect();
    assert_eq!(transforms.len(), 2);
    assert_eq!(
        (
            transforms[0].a,
            transforms[0].d,
            transforms[0].e,
            transforms[0].f,
        ),
        (20.0, -60.0, 76.0, 67.0)
    );
    assert_eq!(
        (
            transforms[1].a,
            transforms[1].d,
            transforms[1].e,
            transforms[1].f,
        ),
        (1.0, -1.0, 72.0, 72.0)
    );
    assert!(analysis.pages()[0].unsupported.is_empty());
}

#[test]
fn pdf_color_stack_initializes_fill_and_stroke_independently() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(special_xdv(&[
            "pdfcolorstackinit 0 (1 0 0 rg 0 0 1 RG)",
            "pdf:code 0 0 10 10 re B",
        ]))
        .unwrap();
    let [
        DrawOperation::PathFill { color: fill, .. },
        DrawOperation::PathStroke { color: line, .. },
    ] = analysis.plans[0].operations.as_slice()
    else {
        panic!("expected one fill and one stroke");
    };
    assert_eq!(*fill, Color::rgb(1.0, 0.0, 0.0));
    assert_eq!(*line, Color::rgb(0.0, 0.0, 1.0));
    assert!(analysis.pages()[0].unsupported.is_empty());
}

#[test]
fn nonvisual_pdf_specials_are_supported() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(special_xdv(&[
            "pdf:bann<</Type/Annot/Subtype/Link>>",
            "pdf:eann",
            "pdf:docinfo<</Title(Test)>>",
        ]))
        .unwrap();
    assert!(analysis.plans[0].operations.is_empty());
    assert!(analysis.pages()[0].unsupported.is_empty());
    assert!(analysis.pages()[0].unsupported.is_empty());
    assert!(analysis.pages()[0].links.is_empty());
    assert_eq!(analysis.ledger().supported().get("pdf-nonvisual"), Some(&3));
}

#[test]
fn a_destination_is_recorded_where_its_special_sits() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(special_xdv(&[
            "pdf:dest (section.1) [@thispage /XYZ @xpos @ypos null]",
        ]))
        .unwrap();

    let [destination] = analysis.pages()[0].destinations.as_slice() else {
        panic!("expected exactly one destination");
    };
    assert_eq!(destination.name, "section.1");
    assert!(analysis.plans[0].operations.is_empty());
    assert!(analysis.pages()[0].unsupported.is_empty());
}

#[test]
fn a_link_takes_its_width_from_the_specials_that_bracket_it() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(bracketed_link_xdv(
            "pdf:bann<</Type/Annot/Subtype/Link/A<</S/URI/URI(https://x.test)>>>>",
            "pdf:eann",
        ))
        .unwrap();

    let [link] = analysis.pages()[0].links.as_slice() else {
        panic!(
            "expected exactly one link, got {:?}",
            analysis.pages()[0].links
        );
    };
    assert_eq!(link.action, LinkAction::Uri("https://x.test".into()));
    assert!(
        link.rect.right > link.rect.left,
        "link has no width: {:?}",
        link.rect
    );
    assert!(
        link.rect.bottom > link.rect.top,
        "link has no height: {:?}",
        link.rect
    );
}

#[test]
fn a_link_sits_over_what_it_wraps() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(bracketed_link_xdv(
            "pdf:bann<</A<</S/URI/URI(https://x.test)>>>>",
            "pdf:eann",
        ))
        .unwrap();

    let [DrawOperation::Rule { transform, .. }] = analysis.plans[0].operations.as_slice() else {
        panic!("expected exactly one rule");
    };
    let [link] = analysis.pages()[0].links.as_slice() else {
        panic!("expected exactly one link");
    };
    assert_eq!(link.rect.left, transform.e);
    assert_eq!(link.rect.bottom, transform.f);
}

#[test]
fn a_link_follows_the_transform_around_it() {
    let link_xdv =
        || bracketed_link_xdv("pdf:bann<</A<</S/URI/URI(https://x.test)>>>>", "pdf:eann");
    let mut renderer = HotRenderer::new(());
    let plain = renderer.analyze(link_xdv()).unwrap().pages()[0].links[0].rect;
    let scaled = renderer
        .analyze(wrap_page_in_transform(&link_xdv(), "2 0 0 2 0 0"))
        .unwrap();

    let [DrawOperation::Rule { transform, .. }] = scaled.plans[0].operations.as_slice() else {
        panic!("expected exactly one rule");
    };
    let [link] = scaled.pages()[0].links.as_slice() else {
        panic!("expected exactly one link");
    };
    assert_eq!(link.rect.left, transform.e);
    assert_eq!(link.rect.bottom, transform.f);
    let width = link.rect.right - link.rect.left;
    assert!((width - 2.0 * (plain.right - plain.left)).abs() < 1e-3);
}

#[test]
fn a_destination_shares_the_page_origin() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(special_xdv(&[
            "pdf:dest (top) [@thispage /XYZ @xpos @ypos null]",
        ]))
        .unwrap();

    let [destination] = analysis.pages()[0].destinations.as_slice() else {
        panic!("expected exactly one destination");
    };
    assert_eq!((destination.x_bp, destination.y_bp), (72.0, 72.0));
}

#[test]
fn an_annotation_left_open_is_closed_by_the_page() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(bracketed_link_xdv(
            "pdf:bann<</A<</S/GoTo/D(section.1)>>>>",
            "pdf:docinfo<</Title(Test)>>",
        ))
        .unwrap();

    let [link] = analysis.pages()[0].links.as_slice() else {
        panic!("expected the dangling annotation to be closed at the page end");
    };
    assert_eq!(link.action, LinkAction::Destination("section.1".into()));
}

/// A bordered link around one rule, followed by a second rule outside it.
fn bordered_link_xdv(open: &str) -> Arc<[u8]> {
    let mut xdv = XdvBuilder::new(1000);
    xdv.begin_page();
    xdv.special(open)
        .set_rule(655_360, 1_310_720)
        .special("pdf:eann")
        .set_rule(655_360, 655_360)
        .end_page();
    Arc::from(xdv.finish())
}

#[test]
fn a_link_border_is_stroked_inside_its_rectangle_over_the_page() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(bordered_link_xdv(
            "pdf:bann<</Border[0 0 2]/C[1 0 0]/A<</S/GoTo/D(a)>>>>",
        ))
        .unwrap();

    let [
        DrawOperation::Rule { .. },
        DrawOperation::Rule { .. },
        DrawOperation::PathStroke {
            path,
            style,
            transform,
            color,
        },
    ] = analysis.plans[0].operations.as_slice()
    else {
        panic!("expected two rules under one border stroke");
    };
    let [link] = analysis.pages()[0].links.as_slice() else {
        panic!("expected exactly one link");
    };
    let rect = link.rect;
    assert_eq!(
        path.commands,
        [PathCommand::Rect(
            rect.left + 1.0,
            rect.top + 1.0,
            rect.right - 1.0,
            rect.bottom - 1.0
        )]
    );
    assert_eq!(*style, StrokeStyle::solid(2.0));
    assert_eq!(*transform, Matrix::IDENTITY);
    assert_eq!(*color, Color::rgb(1.0, 0.0, 0.0));
}

#[test]
fn a_link_into_another_file_draws_its_border_without_a_click_target() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(bordered_link_xdv(
            "pdf:bann<</C[1 0 0]/A<</S/GoToR/F(other.pdf)/D(a)>>>>",
        ))
        .unwrap();

    assert!(analysis.pages()[0].links.is_empty());
    assert!(matches!(
        analysis.plans[0].operations.last(),
        Some(DrawOperation::PathStroke { .. })
    ));
}

#[test]
fn an_underline_border_runs_along_the_bottom_of_the_link() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(bordered_link_xdv(
            "pdf:bann<</BS<</W 1/S/U>>/C[0 0 1]/A<</S/GoTo/D(a)>>>>",
        ))
        .unwrap();

    let Some(DrawOperation::PathStroke { path, .. }) = analysis.plans[0].operations.last() else {
        panic!("expected the border stroke last");
    };
    let rect = analysis.pages()[0].links[0].rect;
    assert_eq!(
        path.commands,
        [
            PathCommand::MoveTo(rect.left, rect.bottom - 0.5),
            PathCommand::LineTo(rect.right, rect.bottom - 0.5),
        ]
    );
}

#[test]
fn a_link_around_native_text_spans_the_font_line_height() {
    let mut define = vec![252];
    define.extend(0i32.to_be_bytes());
    define.extend((10i32 << 16).to_be_bytes());
    define.extend(0u16.to_be_bytes());
    define.push(4);
    define.extend(b"font");
    define.extend(0u32.to_be_bytes());
    let mut glyphs = vec![253];
    glyphs.extend((5i32 << 16).to_be_bytes());
    glyphs.extend(1u16.to_be_bytes());
    glyphs.extend(0i32.to_be_bytes());
    glyphs.extend(0i32.to_be_bytes());
    glyphs.extend(34u16.to_be_bytes());
    let mut xdv = XdvBuilder::new(1000);
    xdv.begin_page();
    xdv.raw(&define)
        .special("pdf:bann<</A<</S/GoTo/D(a)>>>>")
        .raw(&glyphs)
        .special("pdf:eann")
        .end_page();
    let font = include_bytes!("../../../../tests/assets/Inconsolatazi4-Regular.otf");
    let mut renderer = HotRenderer::new(MutableResources(RefCell::new(font.to_vec())));
    let analysis = renderer.analyze(Arc::from(xdv.finish())).unwrap();

    let [link] = analysis.pages()[0].links.as_slice() else {
        panic!("expected exactly one link");
    };
    // `hhea` gives 835 above and 177 below the baseline, per 1000 units of the 10 pt size.
    assert_eq!(link.rect.top, 72.0 - crate::units::sp_to_bp(547_225));
    assert_eq!(link.rect.bottom, 72.0 + crate::units::sp_to_bp(115_998));
}

#[test]
fn a_link_changes_a_page_that_looks_otherwise_identical() {
    let mut renderer = HotRenderer::new(());
    let first = renderer
        .analyze(bracketed_link_xdv(
            "pdf:bann<</A<</S/URI/URI(https://one.test)>>>>",
            "pdf:eann",
        ))
        .unwrap()
        .pages()[0]
        .fingerprint;
    let second = renderer
        .analyze(bracketed_link_xdv(
            "pdf:bann<</A<</S/URI/URI(https://two.test)>>>>",
            "pdf:eann",
        ))
        .unwrap()
        .pages()[0]
        .fingerprint;

    assert_ne!(first, second);
}

#[test]
fn native_font_style_and_rgba_are_preserved_in_the_render_plan() {
    let mut renderer = HotRenderer::new(MutableResources(RefCell::new(b"font-data".to_vec())));
    let analysis = renderer.analyze(styled_native_xdv()).unwrap();
    let DrawOperation::NativeGlyphs {
        color,
        extend,
        slant,
        embolden,
        vertical,
        ..
    } = &analysis.plans[0].operations[0]
    else {
        panic!("missing native glyph operation");
    };
    assert_eq!(*color, Color::rgba(1.0, 0.0, 0.0, 128.0 / 255.0));
    assert_eq!(*extend, 2 << 16);
    assert_eq!(fixed_16_16(*slant), -0.25);
    assert!((fixed_16_16(*embolden) - 0.1).abs() < 0.001);
    assert!(*vertical);
    assert!(analysis.pages()[0].unsupported.is_empty());
}

#[test]
fn pdf_wrapper_transform_applies_to_native_text_and_rules() {
    let matrix = "2 0 0 3 4 5";
    let mut renderer = HotRenderer::new(MutableResources(RefCell::new(b"font-data".to_vec())));
    let native = styled_native_xdv();
    let native = renderer
        .analyze(wrap_page_in_transform(&native, matrix))
        .unwrap();
    let DrawOperation::NativeGlyphs { glyphs, .. } = &native.plans[0].operations[0] else {
        panic!("missing transformed native glyph");
    };
    let rule = renderer
        .analyze(wrap_page_in_transform(&rule_xdv("color rgb 1 0 0"), matrix))
        .unwrap();
    let DrawOperation::Rule { transform, .. } = &rule.plans[0].operations[0] else {
        panic!("missing transformed rule");
    };
    let components = |transform: Matrix| {
        (
            transform.a,
            transform.b,
            transform.c,
            transform.d,
            transform.e,
            transform.f,
        )
    };

    let expected = (2.0, 0.0, 0.0, -3.0, 76.0, 67.0);
    assert_eq!(components(glyphs[0].transform), expected);
    assert_eq!(components(*transform), expected);
}

#[test]
fn classic_font_run_uses_tfm_advance_and_frozen_resources() {
    let mut renderer = HotRenderer::new(ClassicResources);
    let analysis = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    let DrawOperation::ClassicChars { chars, scale, .. } = &analysis.plans[0].operations[0] else {
        panic!("missing classic character operation");
    };
    assert_eq!(*scale, 655_360);
    assert_eq!(chars.len(), 1);
    assert_eq!(chars[0].character, 97);
    assert!(analysis.pages()[0].unsupported.is_empty());
    assert_eq!(analysis.resources.len(), 3);
}

#[test]
fn classic_type1_font_uses_its_builtin_encoding() {
    let mut renderer = HotRenderer::new(BuiltinClassicResources);
    let analysis = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    assert!(analysis.pages()[0].unsupported.is_empty());
    assert_eq!(analysis.resources.len(), 3);
}

#[test]
fn classic_font_uses_mapped_program_and_external_encoding() {
    let mut renderer = HotRenderer::new(MappedClassicResources);
    let analysis = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    assert!(analysis.pages()[0].unsupported.is_empty());
    assert_eq!(analysis.resources.len(), 3);
    assert!(
        analysis
            .ledger()
            .unsupported()
            .get("classic-font-resource")
            .is_none()
    );
}

#[cfg(all(feature = "backend-mupdf", target_os = "linux"))]
#[test]
fn pdf_code_plan_renders_through_mupdf() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(pdf_code_xdv(&[
            "q",
            "0 0 20 20 re W n",
            "0 1 0 rg",
            "0 0 40 40 re f",
            "Q",
        ]))
        .unwrap();
    let mut backend = crate::MupdfBackend::new().unwrap();
    let pages = renderer
        .render_pages(&analysis, &[0], &mut backend)
        .unwrap();
    assert!(pages[0].svg.contains("<clipPath"));
    assert!(pages[0].svg.contains("#00ff00"));
}

#[cfg(all(feature = "backend-mupdf", target_os = "linux"))]
#[test]
fn pdf_wrapper_transform_moves_classic_text() {
    let mut renderer = HotRenderer::new(BuiltinClassicResources);
    let plain = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    let transformed = renderer
        .analyze(wrap_page_in_transform(ONE_PAGE, "1 0 0 1 20 0"))
        .unwrap();
    assert_ne!(
        plain.pages()[0].fingerprint,
        transformed.pages()[0].fingerprint
    );
    let mut backend = crate::MupdfBackend::new().unwrap();
    let plain_svg = renderer
        .render_pages(&plain, &[0], &mut backend)
        .unwrap()
        .pop()
        .unwrap()
        .svg;
    let transformed_svg = renderer
        .render_pages(&transformed, &[0], &mut backend)
        .unwrap()
        .pop()
        .unwrap()
        .svg;
    let plain = backend.rasterize_svg(plain_svg.as_bytes(), 72.0).unwrap();
    let transformed = backend
        .rasterize_svg(transformed_svg.as_bytes(), 72.0)
        .unwrap();
    let left_edge = |pixmap: &crate::Pixmap| {
        pixmap
            .samples
            .chunks_exact(pixmap.components)
            .enumerate()
            .filter(|(_, pixel)| pixel[..3] != [255, 255, 255])
            .map(|(index, _)| index % pixmap.width)
            .min()
            .unwrap()
    };

    assert_eq!(left_edge(&transformed), left_edge(&plain) + 20);
}

#[cfg(all(feature = "backend-mupdf", target_os = "linux"))]
#[test]
fn real_classic_xdv_renders_to_path_svg_transactionally() {
    let mut renderer = HotRenderer::new(BuiltinClassicResources);
    let analysis = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    let mut backend = crate::MupdfBackend::new().unwrap();
    let pages = renderer
        .render_pages(&analysis, &[0], &mut backend)
        .unwrap();
    assert_eq!(pages.len(), 1);
    assert!(pages[0].svg.contains("path"));
    assert!(renderer.last_completed().is_some());
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let pdf = std::fs::read(root.join("tests/tex-outputs/the_letter_a.pdf")).unwrap();
    let preview = backend
        .rasterize_svg(pages[0].svg.as_bytes(), 72.0)
        .unwrap();
    let canonical = backend.rasterize_pdf(&pdf, 0, 72.0).unwrap();
    assert_eq!(
        (preview.width, preview.height),
        (canonical.width, canonical.height)
    );
    let diff = crate::compare_rasters(
        &canonical.samples,
        &preview.samples,
        canonical.width,
        canonical.height,
        canonical.components,
        64,
    );
    let bounds = |pixmap: &crate::Pixmap| {
        let mut bounds = (usize::MAX, usize::MAX, 0, 0);
        for y in 0..pixmap.height {
            for x in 0..pixmap.width {
                let offset = (y * pixmap.width + x) * pixmap.components;
                if pixmap.samples[offset..offset + 3] != [255, 255, 255] {
                    bounds.0 = bounds.0.min(x);
                    bounds.1 = bounds.1.min(y);
                    bounds.2 = bounds.2.max(x);
                    bounds.3 = bounds.3.max(y);
                }
            }
        }
        bounds
    };
    assert!(
        diff.agreement > 0.95,
        "{diff:?}; canonical={:?}, preview={:?}",
        bounds(&canonical),
        bounds(&preview)
    );
}

/// Records native font registrations and draws nothing.
#[derive(Default)]
struct FaceRecorder(Vec<u32>);

impl Backend for FaceRecorder {
    fn begin_page(&mut self, _: f32, _: f32) -> Result<(), RenderError> {
        Ok(())
    }

    fn register_font(
        &mut self,
        _: ResourceIdentity,
        _: &[u8],
        face_index: u32,
    ) -> Result<FontId, RenderError> {
        self.0.push(face_index);
        Ok(FontId(face_index))
    }

    fn register_classic_font(
        &mut self,
        _: ResourceIdentity,
        _: &[u8],
        _: ResourceIdentity,
        _: &[u8],
    ) -> Result<FontId, RenderError> {
        Ok(FontId(0))
    }

    fn fill_rule(&mut self, _: f32, _: f32, _: Matrix, _: Color) -> Result<(), RenderError> {
        Ok(())
    }

    fn fill_path(&mut self, _: &Path, _: bool, _: Matrix, _: Color) -> Result<(), RenderError> {
        Ok(())
    }

    fn stroke_path(
        &mut self,
        _: &Path,
        _: StrokeStyle,
        _: Matrix,
        _: Color,
    ) -> Result<(), RenderError> {
        Ok(())
    }

    fn clip_path(&mut self, _: &Path, _: bool, _: Matrix) -> Result<(), RenderError> {
        Ok(())
    }

    fn pop_clip(&mut self) -> Result<(), RenderError> {
        Ok(())
    }

    fn fill_glyphs(
        &mut self,
        _: FontId,
        _: f32,
        _: &[PositionedGlyph],
        _: Color,
        _: FontStyle,
    ) -> Result<(), RenderError> {
        Ok(())
    }

    fn fill_chars(
        &mut self,
        _: FontId,
        _: f32,
        _: &[PositionedChar],
        _: Color,
    ) -> Result<(), RenderError> {
        Ok(())
    }

    fn draw_image(
        &mut self,
        _: &[u8],
        _: Matrix,
        _: Option<f32>,
        _: Option<f32>,
    ) -> Result<(), RenderError> {
        Ok(())
    }

    fn draw_pdf(&mut self, _: &[u8], _: u32, _: Matrix) -> Result<(), RenderError> {
        Ok(())
    }

    fn finish_page(&mut self) -> Result<Vec<u8>, RenderError> {
        Ok(Vec::new())
    }
}

#[test]
fn each_face_of_a_font_collection_gets_its_own_handle() {
    let collection = Resource::from_bytes(b"font-collection".to_vec());
    let glyphs = |face_index| DrawOperation::NativeGlyphs {
        identity: collection.identity,
        face_index,
        size: 10 << 16,
        glyphs: Vec::new(),
        color: Color::BLACK,
        extend: crate::units::FIXED_ONE,
        slant: 0,
        embolden: 0,
        vertical: false,
    };
    let analysis = Analysis {
        xdv: Arc::from(&[][..]),
        plans: vec![Arc::new(PagePlan {
            width_bp: 100.0,
            height_bp: 100.0,
            rotation: PageRotation::None,
            operations: vec![glyphs(0), glyphs(1), glyphs(0)],
            links: Vec::new(),
            destinations: Vec::new(),
            unsupported: BTreeMap::new(),
        })],
        resources: BTreeMap::from([(collection.identity, collection.clone())]),
        pages: Vec::new(),
        ledger: CoverageLedger::default(),
        reused_pages: 0,
    };
    let mut backend = FaceRecorder::default();
    HotRenderer::new(())
        .render_pages(&analysis, &[0], &mut backend)
        .unwrap();
    assert_eq!(backend.0, [0, 1]);
}

#[cfg(all(feature = "backend-mupdf", target_os = "linux"))]
#[test]
fn retained_page_rasterizes_like_its_svg() {
    let mut renderer = HotRenderer::new(BuiltinClassicResources);
    let analysis = renderer.analyze(Arc::from(ONE_PAGE)).unwrap();
    let mut backend = crate::MupdfBackend::new().unwrap();
    let svg = renderer
        .render_pages(&analysis, &[0], &mut backend)
        .unwrap()
        .pop()
        .unwrap()
        .svg;
    let expected = backend.rasterize_svg(svg.as_bytes(), 144.0).unwrap();

    backend.set_raster(Some(2.0)).unwrap();
    let (index, raster) = renderer
        .render_retained(&[0], &mut backend)
        .unwrap()
        .pop()
        .unwrap();
    backend.set_raster(None).unwrap();
    assert_eq!(index, 0);
    let width = u32::from_le_bytes(raster[..4].try_into().unwrap()) as usize;
    let height = u32::from_le_bytes(raster[4..8].try_into().unwrap()) as usize;
    assert_eq!((width, height), (expected.width, expected.height));
    let pixels = &raster[8..];
    assert_eq!(pixels.len(), width * height * 4);
    assert!(pixels.chunks_exact(4).all(|pixel| pixel[3] == 255));
    let rgb: Vec<u8> = pixels
        .chunks_exact(4)
        .flat_map(|pixel| pixel[..3].to_vec())
        .collect();
    // Glyphs come from MuPDF's glyph cache rather than filled outlines, so only edges differ.
    let diff = crate::compare_rasters(&expected.samples, &rgb, width, height, 3, 128);
    assert!(diff.agreement > 0.95, "agreement {}", diff.agreement);
    assert!(rgb.iter().any(|&sample| sample < 128));

    assert!(renderer.render_retained(&[1], &mut backend).is_err());
}

#[test]
fn background_fills_the_page_beneath_its_content() {
    let mut renderer = HotRenderer::new(());
    let analysis = renderer
        .analyze(special_xdv(&[
            "pdf:code 0 0 m 1 1 l S",
            "background rgb 1 0 0",
        ]))
        .unwrap();
    let plan = &analysis.plans[0];
    let DrawOperation::PathFill {
        path,
        transform,
        color,
        ..
    } = &plan.operations[0]
    else {
        panic!("the background is not drawn first");
    };
    assert_eq!(
        path.commands,
        [PathCommand::Rect(0.0, 0.0, plan.width_bp, plan.height_bp)]
    );
    assert_eq!(*transform, Matrix::IDENTITY);
    assert_eq!(*color, Color::rgb(1.0, 0.0, 0.0));
    assert!(matches!(
        plan.operations[1],
        DrawOperation::PathStroke { .. }
    ));
    assert!(plan.unsupported.is_empty());

    let white = renderer.analyze(special_xdv(&["pdf:bgcolor [1]"])).unwrap();
    assert!(white.plans[0].operations.is_empty());
}

fn rule_colors(plan: &PagePlan) -> Vec<Color> {
    plan.operations
        .iter()
        .filter_map(|operation| match operation {
            DrawOperation::Rule { color, .. } => Some(*color),
            _ => None,
        })
        .collect()
}

fn stroke_offsets(plan: &PagePlan) -> Vec<f32> {
    plan.operations
        .iter()
        .filter_map(|operation| match operation {
            DrawOperation::PathStroke { transform, .. } => Some(transform.e.round()),
            _ => None,
        })
        .collect()
}

/// A `right4` of one inch, 72.27 pt.
fn one_inch_right() -> Vec<u8> {
    let mut right = vec![146];
    right.extend((72i32 * 65_536 + 17_695).to_be_bytes());
    right
}

#[test]
fn pdf_color_specials_push_and_pop_the_color() {
    let mut xdv = XdvBuilder::new(1000);
    xdv.begin_page();
    xdv.special("pdf:bc [1 0 0]")
        .set_rule(10, 10)
        .special("pdf:ec")
        .set_rule(10, 10)
        .end_page();
    let analysis = HotRenderer::new(())
        .analyze(Arc::from(xdv.finish()))
        .unwrap();
    assert_eq!(
        rule_colors(&analysis.plans[0]),
        [Color::rgb(1.0, 0.0, 0.0), Color::BLACK]
    );
    assert!(analysis.plans[0].unsupported.is_empty());
}

#[test]
fn pdf_code_draws_at_the_origin_and_literal_at_the_pen() {
    let mut xdv = XdvBuilder::new(1000);
    xdv.begin_page();
    xdv.raw(&one_inch_right())
        .special("pdf:code 0 0 m 1 0 l S")
        .special("pdf:literal direct 0 0 m 1 0 l S")
        .special("pdf:literal 0 0 m 1 0 l S")
        .end_page();
    let analysis = HotRenderer::new(())
        .analyze(Arc::from(xdv.finish()))
        .unwrap();
    assert_eq!(stroke_offsets(&analysis.plans[0]), [72.0, 72.0, 144.0]);
    assert!(analysis.plans[0].unsupported.is_empty());
}

#[test]
fn pdf_content_moves_the_origin_to_the_pen_until_it_ends() {
    let mut xdv = XdvBuilder::new(1000);
    xdv.begin_page();
    xdv.raw(&one_inch_right())
        .special("pdf: bcontent")
        .special("pdf:code 0 0 m 1 0 l S")
        .special("pdf: econtent")
        .special("pdf:code 0 0 m 1 0 l S")
        .end_page();
    let analysis = HotRenderer::new(())
        .analyze(Arc::from(xdv.finish()))
        .unwrap();
    assert_eq!(stroke_offsets(&analysis.plans[0]), [144.0, 72.0]);
    assert!(analysis.plans[0].unsupported.is_empty());
}

#[test]
fn the_color_stack_carries_into_the_next_page() {
    let mut xdv = XdvBuilder::new(1000);
    xdv.begin_page();
    xdv.special("color push rgb 1 0 0")
        .set_rule(10, 10)
        .end_page();
    xdv.begin_page();
    xdv.special("pdf:code 1 w")
        .set_rule(10, 10)
        .special("pdf:code 0 0 1 rg")
        .set_rule(10, 10)
        .special("color pop")
        .set_rule(10, 10)
        .end_page();
    xdv.begin_page();
    xdv.set_rule(10, 10).end_page();
    let analysis = HotRenderer::new(())
        .analyze(Arc::from(xdv.finish()))
        .unwrap();
    let colors: Vec<_> = analysis
        .plans
        .iter()
        .map(|plan| rule_colors(plan))
        .collect();
    let (red, blue) = (Color::rgb(1.0, 0.0, 0.0), Color::rgb(0.0, 0.0, 1.0));
    assert_eq!(
        colors,
        [vec![red], vec![red, blue, Color::BLACK], vec![Color::BLACK]]
    );
}
