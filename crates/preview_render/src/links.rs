//! Link and destination overlay recovered from `pdf:` annotation specials.

use crate::backend::StrokeStyle;
use crate::color::Color;
use crate::pdfsyntax::{Cursor, Dictionary, Object};

/// Where following a link goes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LinkAction {
    /// Somewhere outside the document.
    Uri(String),
    /// A named destination in this document.
    Destination(String),
}

/// A rectangle on a page, in PostScript big points from its top-left corner.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectBp {
    /// Left edge.
    pub left: f32,
    /// Top edge.
    pub top: f32,
    /// Right edge.
    pub right: f32,
    /// Bottom edge.
    pub bottom: f32,
}

/// One clickable region of a page, one per line of a broken link.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// The region that responds to a click.
    pub rect: RectBp,
    /// Where following it goes.
    pub action: LinkAction,
}

/// How a viewer paints a link's border, from its `/C`, `/Border` and `/BS` entries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LinkBorder {
    pub(crate) shape: BorderShape,
    pub(crate) style: StrokeStyle,
    pub(crate) color: Color,
}

/// Which edges of a link's rectangle its border paints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BorderShape {
    Box,
    Underline,
}

/// A named spot a link can jump to.
#[derive(Clone, Debug, PartialEq)]
pub struct Destination {
    /// Destination name.
    pub name: String,
    /// Horizontal position in big points from the page's left edge.
    pub x_bp: f32,
    /// Vertical position in big points from the page's top edge.
    pub y_bp: f32,
}

/// Name from `dest (name) [ ... ]`, ignoring the view array.
pub(crate) fn parse_destination_name(args: &str) -> Option<String> {
    let mut cursor = Cursor::new(args.as_bytes());
    if cursor.ident()? != b"dest" {
        return None;
    }
    destination_name(&cursor.object()?)
}

/// The annotation dictionary of a `bann` special.
pub(crate) fn parse_annotation(args: &str) -> Option<Dictionary<'_>> {
    let mut cursor = Cursor::new(args.as_bytes());
    if cursor.ident()? != b"bann" {
        return None;
    }
    match cursor.object()? {
        Object::Dictionary(annotation) => Some(annotation),
        _ => None,
    }
}

/// Where following a link goes, or `None` when it leaves this document's reach.
pub(crate) fn link_action(annotation: &Dictionary) -> Option<LinkAction> {
    if let Some(destination) = annotation.get(b"Dest") {
        return destination_name(destination).map(LinkAction::Destination);
    }
    let action = annotation.get(b"A")?.dictionary()?;
    match action.get(b"S")?.name()? {
        b"URI" => {
            let uri = action.get(b"URI")?.string()?;
            Some(LinkAction::Uri(String::from_utf8_lossy(uri).into_owned()))
        }
        b"GoTo" => destination_name(action.get(b"D")?).map(LinkAction::Destination),
        _ => None,
    }
}

/// The border a viewer paints around a link, or `None` when it paints nothing.
pub(crate) fn link_border(annotation: &Dictionary) -> Option<LinkBorder> {
    // Without `/C` the border has no color, so viewers leave it out.
    let color = Color::from_components(&annotation.get(b"C")?.numbers()?)?;

    // `/BS` overrides `/Border`, whose default is `[0 0 1]`.
    let (shape, width, dash) = match annotation.get(b"BS").and_then(Object::dictionary) {
        Some(style) => {
            let kind = style.get(b"S").and_then(Object::name);
            let shape = match kind {
                Some(b"U") => BorderShape::Underline,
                _ => BorderShape::Box,
            };
            let dash = match kind {
                Some(b"D") => style
                    .get(b"D")
                    .and_then(Object::numbers)
                    .unwrap_or_else(|| vec![3.0]),
                _ => Vec::new(),
            };
            let width = style.get(b"W").and_then(Object::number).unwrap_or(1.0);
            (shape, width, dash)
        }
        None => match annotation.get(b"Border").map(Object::array) {
            None => (BorderShape::Box, 1.0, Vec::new()),
            Some(Some([_, _, width, dash @ ..])) => {
                let dash = match dash {
                    [] => Vec::new(),
                    [dash] => dash.numbers()?,
                    _ => return None,
                };
                (BorderShape::Box, width.number()?, dash)
            }
            Some(_) => return None,
        },
    };

    if width <= 0.0 {
        return None;
    }
    let mut style = StrokeStyle::solid(width);
    style.set_dash(&dash, 0.0);
    Some(LinkBorder {
        shape,
        style,
        color,
    })
}

/// A named destination, which PDF writes as a string or a name.
fn destination_name(object: &Object) -> Option<String> {
    let name = object.string().or_else(|| object.name())?;
    Some(String::from_utf8_lossy(name).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_link_action(args: &str) -> Option<LinkAction> {
        link_action(&parse_annotation(args)?)
    }

    #[test]
    fn a_url_is_read_from_its_action() {
        let action = parse_link_action(
            "bann<</Type/Annot/Subtype/Link/Border[0 0 0]/A<</S/URI/URI(https://example.com/a)>>>>",
        );
        assert_eq!(
            action,
            Some(LinkAction::Uri("https://example.com/a".into()))
        );
    }

    #[test]
    fn an_internal_reference_names_its_destination() {
        let action =
            parse_link_action("bann<</Type/Annot/Subtype/Link/A<</S/GoTo/D(section.1)>>>>");
        assert_eq!(action, Some(LinkAction::Destination("section.1".into())));
        assert_eq!(
            parse_link_action("bann<</Dest/top>>"),
            Some(LinkAction::Destination("top".into()))
        );
    }

    #[test]
    fn a_link_into_another_file_is_not_a_jump_in_this_one() {
        assert_eq!(
            parse_link_action("bann<</A<</S/GoToR/F(other.pdf)/D(section.1)>>>>"),
            None
        );
    }

    #[test]
    fn a_destination_special_yields_its_name() {
        assert_eq!(
            parse_destination_name("dest (section.1) [@thispage /XYZ @xpos @ypos null]"),
            Some("section.1".into())
        );
    }

    #[test]
    fn a_url_containing_parentheses_survives() {
        let action = parse_link_action(
            r"bann<</A<</S/URI/URI(https://en.wikipedia.org/wiki/Bracket_\(disambiguation\))>>>>",
        );
        assert_eq!(
            action,
            Some(LinkAction::Uri(
                "https://en.wikipedia.org/wiki/Bracket_(disambiguation)".into()
            ))
        );
    }

    #[test]
    fn balanced_parentheses_need_no_escaping() {
        let action = parse_link_action("bann<</A<</S/URI/URI(https://x.test/a(b)c)>>>>");
        assert_eq!(action, Some(LinkAction::Uri("https://x.test/a(b)c".into())));
    }

    #[test]
    fn an_annotation_that_goes_nowhere_is_not_a_link() {
        assert_eq!(parse_link_action("bann<</Type/Annot/Subtype/Link>>"), None);
        assert_eq!(parse_link_action("bann<<>>"), None);
    }

    fn parse_link_border(args: &str) -> Option<LinkBorder> {
        link_border(&parse_annotation(args)?)
    }

    fn solid_box(width: f32, color: Color) -> Option<LinkBorder> {
        Some(LinkBorder {
            shape: BorderShape::Box,
            style: StrokeStyle::solid(width),
            color,
        })
    }

    #[test]
    fn hyperref_boxes_a_link_in_its_border_color() {
        let border = parse_link_border(
            "bann<</Type/Annot/Subtype/Link/Border[0 0 1]/H/I/C[0 .65 0]/A<</S/GoTo/D(cite.sample)>>>>",
        );
        assert_eq!(border, solid_box(1.0, Color::rgb(0.0, 0.65, 0.0)));
    }

    #[test]
    fn a_border_takes_the_color_space_of_its_component_count() {
        assert_eq!(
            parse_link_border("bann<</C[0.5]>>"),
            solid_box(1.0, Color::gray(0.5))
        );
        assert_eq!(
            parse_link_border("bann<</C[0 1 1 0]>>"),
            solid_box(1.0, Color::cmyk(0.0, 1.0, 1.0, 0.0))
        );
    }

    #[test]
    fn a_border_without_width_or_color_paints_nothing() {
        assert_eq!(parse_link_border("bann<</Border[0 0 0]/C[1 0 0]>>"), None);
        assert_eq!(parse_link_border("bann<</Border[0 0 1]>>"), None);
        assert_eq!(parse_link_border("bann<</Border[0 0 1]/C[]>>"), None);
    }

    #[test]
    fn a_border_array_can_dash() {
        let border = parse_link_border("bann<</Border[0 0 2[3 2]]/C[1 0 0]>>").unwrap();
        assert_eq!(border.style.width, 2.0);
        assert_eq!(border.style.dash[..border.style.dash_len], [3.0, 2.0]);
    }

    #[test]
    fn a_border_style_overrides_the_border_array() {
        let underline =
            parse_link_border("bann<</Border[0 0 0]/BS<</Type/Border/W 2/S/U>>/C[1 0 0]>>")
                .unwrap();
        assert_eq!(underline.shape, BorderShape::Underline);
        assert_eq!(underline.style.width, 2.0);

        let dashed = parse_link_border("bann<</BS<</S/D>>/C[1 0 0]>>").unwrap();
        assert_eq!(dashed.shape, BorderShape::Box);
        assert_eq!(dashed.style.width, 1.0);
        assert_eq!(dashed.style.dash[..dashed.style.dash_len], [3.0]);

        let hidden = parse_link_border("bann<</Border[0 0 1]/BS<</W 0>>/C[1 0 0]>>");
        assert_eq!(hidden, None);
    }

    #[test]
    fn an_unterminated_string_is_refused() {
        assert_eq!(
            parse_link_action("bann<</A<</S/URI/URI(https://x.test"),
            None
        );
        assert_eq!(parse_destination_name("dest (unclosed"), None);
    }
}
