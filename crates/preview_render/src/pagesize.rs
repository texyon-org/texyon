//! Per-page media sizes with xdvipdfmx-compatible persistence rules.

#[cfg(test)]
use texyon_xdv::{XdvEvents, XdvParser};

use crate::RenderError;
use crate::pdfsyntax::Cursor;
use crate::units::normalize_zero;

pub(crate) const DEFAULT_BP: [f32; 2] = [595.276, 841.89];

pub(crate) fn preamble_magnification(xdv: &[u8]) -> Result<f32, RenderError> {
    if xdv.len() < 14 || xdv[0] != 247 {
        return Err(RenderError::Xdv("missing XDV preamble".into()));
    }
    let raw_mag = u32::from_be_bytes([xdv[10], xdv[11], xdv[12], xdv[13]]);
    Ok(if raw_mag == 0 {
        1.0
    } else {
        raw_mag as f32 / 1000.0
    })
}

#[cfg(test)]
pub(crate) fn scan_page_sizes(xdv: &[u8]) -> Result<Vec<[f32; 2]>, RenderError> {
    let mag = preamble_magnification(xdv)?;
    let (scanner, _) = XdvParser::process(std::io::Cursor::new(xdv), SizeScanner::new(mag))?;
    Ok(scanner.finish())
}

pub(crate) fn is_page_size_special(contents: &[u8]) -> bool {
    let (namespace, keyword, _) = special_head(contents);
    (namespace == Some(b"pdf".as_slice()) && keyword == Some(b"pagesize".as_slice()))
        || keyword == Some(b"papersize".as_slice())
}

/// Forward-only media-size state machine for one XDV walk.
#[derive(Clone, Debug)]
pub(crate) struct PageSizeState {
    mag: f32,
    default_size: [f32; 2],
    current_size: [f32; 2],
    completed_pages: usize,
}

impl PageSizeState {
    pub(crate) fn new(mag: f32) -> Self {
        Self {
            mag,
            default_size: DEFAULT_BP,
            current_size: DEFAULT_BP,
            completed_pages: 0,
        }
    }

    /// The DVI magnification, 1 at `\mag=1000`.
    pub(crate) fn magnification(&self) -> f32 {
        self.mag
    }

    pub(crate) fn current(&self) -> [f32; 2] {
        self.current_size
    }

    pub(crate) fn begin_page(&mut self) {
        self.current_size = self.default_size;
    }

    pub(crate) fn finish_page(&mut self) {
        self.completed_pages += 1;
    }

    pub(crate) fn apply(&mut self, contents: &[u8]) {
        let (namespace, keyword, mut cursor) = special_head(contents);
        let first_page = self.completed_pages == 0;
        if namespace == Some(b"pdf") && keyword == Some(b"pagesize") {
            let mut size = self.current_size;
            while let Some(key) = cursor.ident() {
                if key == b"default" {
                    size = self.default_size;
                    continue;
                }
                if !matches!(key, b"width" | b"height" | b"xoffset" | b"yoffset") {
                    break;
                }
                let Some(value) = cursor.length(self.mag) else {
                    return;
                };
                match key {
                    b"width" => size[0] = normalize_zero(value * self.mag),
                    b"height" => size[1] = normalize_zero(value * self.mag),
                    _ => {}
                }
            }
            self.current_size = size;
            if first_page {
                self.default_size = size;
            }
        } else if keyword == Some(b"papersize") {
            cursor.eat(b'=');
            if !cursor.eat(b'\'') {
                cursor.eat(b'"');
            }
            let Some(width) = cursor.length(1.0) else {
                return;
            };
            cursor.eat(b',');
            let Some(height) = cursor.length(1.0) else {
                return;
            };
            let size = [normalize_zero(width), normalize_zero(height)];
            self.current_size = size;
            self.default_size = size;
        }
    }
}

#[cfg(test)]
struct SizeScanner {
    state: PageSizeState,
    page_open: bool,
    sizes: Vec<[f32; 2]>,
}

#[cfg(test)]
impl SizeScanner {
    fn new(mag: f32) -> Self {
        Self {
            state: PageSizeState::new(mag),
            page_open: false,
            sizes: Vec::new(),
        }
    }

    fn finish(mut self) -> Vec<[f32; 2]> {
        if self.page_open {
            self.sizes.push(self.state.current());
        }
        self.sizes
    }
}

#[cfg(test)]
impl XdvEvents for SizeScanner {
    type Error = RenderError;

    fn handle_begin_page(
        &mut self,
        _counters: &[i32],
        _previous_bop: i32,
    ) -> Result<(), Self::Error> {
        if self.page_open {
            self.sizes.push(self.state.current());
            self.state.finish_page();
        }
        self.page_open = true;
        self.state.begin_page();
        Ok(())
    }

    fn handle_special(&mut self, _x: i32, _y: i32, contents: &[u8]) -> Result<(), Self::Error> {
        if self.page_open {
            self.state.apply(contents);
        }
        Ok(())
    }
}

/// The namespace and keyword a special starts with, and a cursor after them.
fn special_head(input: &[u8]) -> (Option<&[u8]>, Option<&[u8]>, Cursor<'_>) {
    let mut cursor = Cursor::new(input);
    let Some(first) = cursor.ident() else {
        return (None, None, cursor);
    };
    if matches!(first, b"pdf" | b"x" | b"dvipdfmx") {
        let mut ahead = cursor;
        if ahead.eat(b':') {
            return (Some(first), ahead.ident(), ahead);
        }
    }
    (None, Some(first), cursor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testxdv::XdvBuilder;

    fn xdv_with_specials(specials: &[&[&str]], mag: u32) -> Vec<u8> {
        let mut xdv = XdvBuilder::new(mag);
        for page in specials {
            xdv.begin_page();
            for special in *page {
                xdv.special(special);
            }
            xdv.end_page();
        }
        xdv.finish()
    }

    fn close(actual: [f32; 2], expected: [f32; 2]) {
        assert!((actual[0] - expected[0]).abs() < 0.01, "{actual:?}");
        assert!((actual[1] - expected[1]).abs() < 0.01, "{actual:?}");
    }

    #[test]
    fn first_pdf_size_becomes_default_but_later_pdf_size_is_local() {
        let xdv = xdv_with_specials(
            &[
                &["pdf:pagesize width 400bp height 500bp"],
                &[],
                &["pdf:pagesize width 200bp height 300bp"],
                &[],
            ],
            1000,
        );
        let sizes = scan_page_sizes(&xdv).unwrap();
        assert_eq!(sizes.len(), 4);
        close(sizes[0], [400.0, 500.0]);
        close(sizes[1], [400.0, 500.0]);
        close(sizes[2], [200.0, 300.0]);
        close(sizes[3], [400.0, 500.0]);
    }

    #[test]
    fn dvips_papersize_persists_and_units_are_converted() {
        let xdv = xdv_with_specials(&[&["papersize=8.5in,11in"], &[]], 1000);
        let sizes = scan_page_sizes(&xdv).unwrap();
        close(sizes[0], [612.0, 792.0]);
        close(sizes[1], [612.0, 792.0]);
    }

    #[test]
    fn true_dimensions_cancel_magnification() {
        let xdv = xdv_with_specials(&[&["pdf:pagesize width 2truein height 3truein"]], 2000);
        close(scan_page_sizes(&xdv).unwrap()[0], [144.0, 216.0]);
    }
}
