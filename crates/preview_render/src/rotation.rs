//! Page rotation from a `/Rotate` entry put on the page.

use crate::backend::Matrix;
use crate::pdfsyntax::{Cursor, Object};

/// How far a viewer turns a page clockwise to display it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PageRotation {
    /// Upright.
    #[default]
    None,
    /// A quarter turn.
    Clockwise90,
    /// A half turn.
    Clockwise180,
    /// Three quarter turns.
    Clockwise270,
}

impl PageRotation {
    /// The rotation of `/Rotate degrees`, which PDF allows only in quarter turns.
    fn from_degrees(degrees: f32) -> Option<Self> {
        match degrees.rem_euclid(360.0) {
            0.0 => Some(Self::None),
            90.0 => Some(Self::Clockwise90),
            180.0 => Some(Self::Clockwise180),
            270.0 => Some(Self::Clockwise270),
            _ => None,
        }
    }

    pub(crate) fn inverse(self) -> Self {
        match self {
            Self::Clockwise90 => Self::Clockwise270,
            Self::Clockwise270 => Self::Clockwise90,
            upright_or_half => upright_or_half,
        }
    }

    /// The displayed size of a page of `size`.
    pub(crate) fn turn_size(self, [width, height]: [f32; 2]) -> [f32; 2] {
        match self {
            Self::None | Self::Clockwise180 => [width, height],
            Self::Clockwise90 | Self::Clockwise270 => [height, width],
        }
    }

    /// Maps y-down points on a page of `size` to the displayed page.
    pub(crate) fn matrix(self, [width, height]: [f32; 2]) -> Matrix {
        let (a, b, c, d, e, f) = match self {
            Self::None => (1.0, 0.0, 0.0, 1.0, 0.0, 0.0),
            Self::Clockwise90 => (0.0, 1.0, -1.0, 0.0, height, 0.0),
            Self::Clockwise180 => (-1.0, 0.0, 0.0, -1.0, width, height),
            Self::Clockwise270 => (0.0, -1.0, 1.0, 0.0, 0.0, width),
        };
        Matrix { a, b, c, d, e, f }
    }
}

/// The rotation a `pdf:put` special sets on the current page, from its arguments.
pub(crate) fn put_page_rotation(args: &str) -> Option<PageRotation> {
    let mut cursor = Cursor::new(args.as_bytes());
    if cursor.object()? != Object::Keyword(b"@thispage") {
        return None;
    }
    let degrees = cursor.object()?.dictionary()?.get(b"Rotate")?.number()?;
    PageRotation::from_degrees(degrees)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_reads_from_the_page_dictionary_only() {
        assert_eq!(
            put_page_rotation(" @thispage <</Rotate 90>>"),
            Some(PageRotation::Clockwise90)
        );
        assert_eq!(
            put_page_rotation("@thispage<</Group<</Rotate 90>>/Label(/Rotate 90)/Rotate -90>>"),
            Some(PageRotation::Clockwise270)
        );
        assert_eq!(
            put_page_rotation(" @thispage <</Rotate 540>>"),
            Some(PageRotation::Clockwise180)
        );
        assert_eq!(
            put_page_rotation(" @thispage <</Rotate 0>>"),
            Some(PageRotation::None)
        );
        assert_eq!(put_page_rotation(" @thispage <</Rotate 45>>"), None);
        assert_eq!(
            put_page_rotation(" @thispage <</Group<</Rotate 90>>>>"),
            None
        );
        assert_eq!(put_page_rotation(" @pages <</Rotate 90>>"), None);
    }
}
