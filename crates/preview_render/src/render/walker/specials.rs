//! Special handlers for color, transforms, links and nonvisual PDF specials.

use crate::RenderError;
use crate::backend::Matrix;
use crate::color::Color;
use crate::links::{Destination, parse_destination_name};
use crate::pdfcode::{Paint, device_color_operator};
use crate::pdfsyntax::{Cursor, Object};
use crate::resource::ResourceProvider;
use crate::rotation::put_page_rotation;
use crate::units::normalize_zero;

use super::super::ImageKind;
use super::Walker;

/// Arguments of a `pdf:` special named by any of `keywords`.
fn pdf_args<'a>(text: &'a str, keywords: &[&str]) -> Option<&'a str> {
    let text = text.strip_prefix("pdf:")?.trim_start();
    keywords
        .iter()
        .find_map(|keyword| keyword_args(text, keyword))
}

/// Arguments after `keyword` when `text` is exactly it or it plus a space.
fn keyword_args<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(keyword)?;
    (rest.is_empty() || rest.starts_with(' ')).then_some(rest)
}

impl<P: ResourceProvider> Walker<'_, P> {
    pub(super) fn set_colors(&mut self, fill: Color, line: Color) {
        self.state.color = fill;
        self.state.stack_colors = (fill, line);
        self.state.pdf_graphics.set_colors(fill, line);
    }

    /// Pop one saved graphics state, recording `underflow` when there is none.
    fn restore_graphics(&mut self, underflow: &str) -> Result<bool, RenderError> {
        let Some(operations) = self.state.pdf_graphics.restore_state() else {
            self.unsupported(underflow)?;
            return Ok(false);
        };
        self.state.color = self.state.pdf_graphics.fill;
        self.append_pdf_operations(operations)?;
        Ok(true)
    }

    pub(super) fn apply_transform_special(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
    ) -> Result<bool, RenderError> {
        if let Some(args) = pdf_args(text, &["btrans", "begintransform", "begintrans", "bt"]) {
            let Some(transform) = parse_transform(args) else {
                self.unsupported("malformed-pdf-transform")?;
                return Ok(true);
            };
            self.state.pdf_graphics.begin_transform(transform, x, y);
            self.state.ledger.record_supported("pdf-begin-transform");
            return Ok(true);
        }
        if pdf_args(text, &["bcontent"]).is_some() {
            self.state
                .pdf_graphics
                .begin_transform(Matrix::IDENTITY, x, y);
            self.state.ledger.record_supported("pdf-begin-content");
            return Ok(true);
        }
        if pdf_args(text, &["econtent"]).is_some() {
            if self.restore_graphics("pdf-content-stack-underflow")? {
                self.state.ledger.record_supported("pdf-end-content");
            }
            return Ok(true);
        }
        if pdf_args(text, &["etrans", "endtransform", "endtrans", "et"]).is_some() {
            if self.restore_graphics("pdf-transform-stack-underflow")? {
                self.state.ledger.record_supported("pdf-end-transform");
            }
            return Ok(true);
        }
        let Some(args) = text.strip_prefix("x:") else {
            return Ok(false);
        };
        let mut tokens = args.split_whitespace();
        let Some(command) = tokens.next() else {
            return Ok(false);
        };
        match command {
            "scale" => {
                let values: Vec<_> = tokens
                    .filter_map(|value| value.parse::<f32>().ok())
                    .collect();
                let [sx, sy, ..] = values[..] else {
                    self.unsupported("malformed-x-scale")?;
                    return Ok(true);
                };
                let scale = Matrix {
                    a: sx,
                    d: sy,
                    ..Matrix::IDENTITY
                };
                self.state.pdf_graphics.concatenate_about_pen(scale, x, y);
                self.state.ledger.record_supported("x-scale");
            }
            "rotate" => {
                let Some(degrees) = tokens.next().and_then(|value| value.parse::<f32>().ok())
                else {
                    self.unsupported("malformed-x-rotate")?;
                    return Ok(true);
                };
                let (sin, cos) = degrees.to_radians().sin_cos();
                let rotation = Matrix {
                    a: cos,
                    b: sin,
                    c: -sin,
                    d: cos,
                    e: 0.0,
                    f: 0.0,
                };
                self.state
                    .pdf_graphics
                    .concatenate_about_pen(rotation, x, y);
                self.state.ledger.record_supported("x-rotate");
            }
            "gsave" => {
                self.state.pdf_graphics.save_state();
                self.state.ledger.record_supported("x-save");
            }
            "grestore" => {
                if self.restore_graphics("x-transform-stack-underflow")? {
                    self.state.ledger.record_supported("x-restore");
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(super) fn apply_nonvisual_special(&mut self, text: &str) -> bool {
        if text == "landscape" {
            self.state.ledger.record_supported("landscape");
            return true;
        }
        if keyword_args(text, "dvipdfmx:config").is_some() {
            self.state.ledger.record_supported("dvipdfmx-config");
            return true;
        }
        let Some(args) = text.strip_prefix("pdf:") else {
            return false;
        };
        let args = args.trim_start();
        let keyword = &args[..args
            .find(|character: char| !character.is_ascii_alphabetic())
            .unwrap_or(args.len())];
        if keyword == "put"
            && let Some(rotation) = put_page_rotation(&args[keyword.len()..])
            && let Some(page) = &mut self.page
        {
            page.rotation = rotation;
            self.state.ledger.record_supported("page-rotation");
            return true;
        }
        if matches!(
            keyword,
            "out"
                | "outline"
                | "article"
                | "art"
                | "bead"
                | "thread"
                | "link"
                | "nolink"
                | "object"
                | "stream"
                | "trailerid"
                | "tounicode"
                | "names"
                | "annot"
                | "annotate"
                | "ann"
                | "obj"
                | "put"
                | "close"
                | "docinfo"
                | "docview"
                | "pagesize"
                | "majorversion"
                | "minorversion"
                | "bxobj"
                | "exobj"
                | "bform"
                | "eform"
                | "fstream"
        ) {
            self.state.ledger.record_supported("pdf-nonvisual");
            return true;
        }
        false
    }

    /// Links and destinations draw nothing but make up the page's click overlay.
    pub(super) fn apply_link_special(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
    ) -> Result<bool, RenderError> {
        let Some(args) = text.strip_prefix("pdf:") else {
            return Ok(false);
        };
        let args = args.trim_start();

        if args.starts_with("dest") {
            if let Some(name) = parse_destination_name(args) {
                let (x_bp, y_bp) = self.state.pdf_graphics.page_point(x, y);
                self.page_mut()?
                    .destinations
                    .push(Destination { name, x_bp, y_bp });
                self.state.ledger.record_supported("pdf-destination");
            } else {
                // Still draws nothing, so the page stays certain.
                self.state.ledger.record_supported("pdf-nonvisual");
            }
            return Ok(true);
        }

        if args.starts_with("bann") {
            self.begin_link(args, x, y);
            self.state
                .ledger
                .record_supported(if self.open_link.is_some() {
                    "pdf-link"
                } else {
                    "pdf-nonvisual"
                });
            return Ok(true);
        }

        if args.starts_with("eann") {
            // The closing special marks the right edge, which glyph positions cannot supply.
            self.extend_link(x, x, y, 0, 0);
            self.close_link();
            self.state.ledger.record_supported("pdf-nonvisual");
            return Ok(true);
        }

        Ok(false)
    }

    pub(super) fn apply_color_special(&mut self, text: &str) -> Result<bool, RenderError> {
        let background = keyword_args(text, "background")
            .map(parse_color_spec)
            .or_else(|| keyword_args(text, "x:backgroundcolor").map(parse_pdfm_color))
            .or_else(|| pdf_args(text, &["bgcolor", "bgc", "bbc", "bbg"]).map(parse_pdfm_color));
        if let Some(color) = background {
            match color {
                Some(color) => {
                    self.state.background = color;
                    self.state.ledger.record_supported("background");
                }
                None => self.unsupported("malformed-background")?,
            }
            return Ok(true);
        }
        if let Some(args) = pdf_args(
            text,
            &["bcolor", "bc", "begincolor", "bgray", "bg", "begingray"],
        ) {
            let (fill, stroke) = parse_pdfm_fill_stroke(args, self.state.pdf_graphics.colors());
            self.state
                .color_stack
                .push(self.state.pdf_graphics.colors());
            self.set_colors(fill, stroke);
            self.state.ledger.record_supported("pdf-color");
            return Ok(true);
        }
        if let Some(args) = pdf_args(text, &["scolor", "sc", "setcolor"]) {
            let (fill, stroke) = parse_pdfm_fill_stroke(args, self.state.pdf_graphics.colors());
            self.set_colors(fill, stroke);
            self.state.ledger.record_supported("pdf-color");
            return Ok(true);
        }
        if pdf_args(
            text,
            &["ecolor", "ec", "endcolor", "egray", "eg", "endgray"],
        )
        .is_some()
        {
            let Some((fill, stroke)) = self.state.color_stack.pop() else {
                self.unsupported("color-stack-underflow")?;
                return Ok(true);
            };
            self.set_colors(fill, stroke);
            self.state.ledger.record_supported("pdf-color");
            return Ok(true);
        }
        if let Some(args) = keyword_args(text, "pdfcolorstackinit") {
            let Some((fill, line)) = parse_pdf_colors(args, self.state.pdf_graphics.colors())
            else {
                self.unsupported("malformed-pdfcolorstackinit")?;
                return Ok(true);
            };
            self.set_colors(fill, line);
            self.state.ledger.record_supported("pdfcolorstackinit");
            return Ok(true);
        }
        if let Some(args) = keyword_args(text, "color") {
            let args = args.trim();
            if let Some(spec) = args.strip_prefix("push") {
                let Some(color) = parse_color_spec(spec.trim()) else {
                    self.unsupported("malformed-color")?;
                    return Ok(true);
                };
                self.state
                    .color_stack
                    .push(self.state.pdf_graphics.colors());
                self.set_colors(color, color);
            } else if args == "pop" {
                let Some((fill, line)) = self.state.color_stack.pop() else {
                    self.unsupported("color-stack-underflow")?;
                    return Ok(true);
                };
                self.set_colors(fill, line);
            } else {
                let Some(color) = parse_color_spec(args) else {
                    self.unsupported("malformed-color")?;
                    return Ok(true);
                };
                self.state.color_stack.clear();
                self.set_colors(color, color);
            }
            self.state.ledger.record_supported("color");
            return Ok(true);
        }
        if let Some(args) = keyword_args(text, "pdfcolorstack") {
            let mut tokens = args.split_whitespace();
            let stack_number = tokens.next().and_then(|value| value.parse::<i32>().ok());
            let (Some(stack_number), Some(action)) = (stack_number, tokens.next()) else {
                self.unsupported("malformed-pdfcolorstack")?;
                return Ok(true);
            };
            match action {
                "push" | "set" => {
                    let Some((fill, line)) =
                        parse_pdf_colors(args, self.state.pdf_graphics.colors())
                    else {
                        self.unsupported("malformed-pdfcolorstack")?;
                        return Ok(true);
                    };
                    if action == "push" {
                        self.state
                            .pdf_color_stacks
                            .entry(stack_number)
                            .or_default()
                            .push(self.state.pdf_graphics.colors());
                    }
                    self.set_colors(fill, line);
                }
                "pop" => {
                    let colors = self
                        .state
                        .pdf_color_stacks
                        .get_mut(&stack_number)
                        .and_then(Vec::pop);
                    let Some((fill, line)) = colors else {
                        self.unsupported("pdfcolorstack-underflow")?;
                        return Ok(true);
                    };
                    self.set_colors(fill, line);
                }
                "current" => {}
                _ => {
                    self.unsupported("unknown-pdfcolorstack-action")?;
                    return Ok(true);
                }
            }
            self.state.ledger.record_supported("pdfcolorstack");
            return Ok(true);
        }
        Ok(false)
    }
}

/// `pdf:image` placement, before the pen transform is applied.
pub(super) struct ImageSpecial {
    pub(super) path: String,
    pub(super) kind: ImageKind,
    matrix: Matrix,
    pub(super) page: u32,
    pub(super) width: Option<f32>,
    pub(super) height: Option<f32>,
}

impl ImageSpecial {
    /// Page transform for an image drawn at `origin`.
    pub(super) fn transform(&self, mut origin: Matrix) -> Matrix {
        if matches!(self.kind, ImageKind::Pdf) {
            origin.b = -origin.b;
            origin.d = -origin.d;
        }
        self.matrix.concat(origin)
    }
}

fn parse_color_spec(spec: &str) -> Option<Color> {
    let mut tokens = spec.split_whitespace();
    let model = tokens.next()?;
    let values: Vec<f32> = tokens.filter_map(|value| value.parse().ok()).collect();
    match (model.to_ascii_lowercase().as_str(), values.as_slice()) {
        ("gray", &[gray, ..]) => Some(Color::gray(gray)),
        ("rgb", &[red, green, blue, ..]) => Some(Color::rgb(red, green, blue)),
        ("cmyk", &[cyan, magenta, yellow, black, ..]) => {
            Some(Color::cmyk(cyan, magenta, yellow, black))
        }
        (_, []) => Color::dvips_named(model),
        _ => None,
    }
}

/// The first color in `args`, as dvipdfmx reads a whole special argument.
fn parse_pdfm_color(args: &str) -> Option<Color> {
    read_pdfm_color(&mut Cursor::new(args.as_bytes()))
}

/// One color as dvipdfmx's `spc_read_color_pdf` reads it.
fn read_pdfm_color(cursor: &mut Cursor) -> Option<Color> {
    let mut ahead = *cursor;
    let count = match ahead.object() {
        Some(Object::Name(space)) => {
            *cursor = ahead;
            Some(match space {
                b"DeviceGray" => 1,
                b"DeviceRGB" => 3,
                b"DeviceCMYK" => 4,
                _ => return None,
            })
        }
        _ => None,
    };
    let bracketed = cursor.eat(b'[');
    let mut components = Vec::with_capacity(4);
    while components.len() < count.unwrap_or(4)
        && let Some(component) = cursor.number()
    {
        components.push(component);
    }
    if count.is_some_and(|count| count != components.len()) {
        return None;
    }
    let color = match Color::from_components(&components) {
        Some(color) => color,
        None if components.is_empty() => {
            Color::dvips_named(std::str::from_utf8(cursor.ident()?).ok()?)?
        }
        None => return None,
    };
    if bracketed && !cursor.eat(b']') {
        return None;
    }
    Some(color)
}

/// The fill and stroke colors of `pdf:bcolor` or `pdf:scolor`, keeping a current one that does not read.
fn parse_pdfm_fill_stroke(args: &str, current: (Color, Color)) -> (Color, Color) {
    let (mut fill, mut stroke) = current;
    let mut cursor = Cursor::new(args.as_bytes());
    let mut ahead = cursor;
    if matches!(ahead.ident(), Some(b"fill" | b"stroke")) {
        loop {
            let target = match cursor.ident() {
                Some(b"fill") => &mut fill,
                Some(b"stroke") => &mut stroke,
                _ => break,
            };
            let Some(color) = read_pdfm_color(&mut cursor) else {
                break;
            };
            *target = color;
        }
        return (fill, stroke);
    }
    let Some(color) = read_pdfm_color(&mut cursor) else {
        return current;
    };
    let stroke = if cursor.at_end() {
        color
    } else {
        read_pdfm_color(&mut cursor).unwrap_or(stroke)
    };
    (color, stroke)
}

/// The colors the device color operators in the first string of `args` set.
fn parse_pdf_colors(args: &str, current: (Color, Color)) -> Option<(Color, Color)> {
    let mut cursor = Cursor::new(args.as_bytes());
    let content = loop {
        if let Object::String(content) = cursor.object()? {
            break content;
        }
    };
    let (mut fill, mut line) = current;
    let mut numbers = Vec::new();
    let mut recognized = false;
    for object in Cursor::new(&content) {
        match object {
            Object::Number(value) => numbers.push(value),
            Object::Keyword(operator) => {
                let (paint, count) = device_color_operator(operator)?;
                let color =
                    Color::from_components(numbers.get(numbers.len().checked_sub(count)?..)?)?;
                match paint {
                    Paint::Fill => fill = color,
                    Paint::Stroke => line = color,
                }
                recognized = true;
                numbers.clear();
            }
            _ => return None,
        }
    }
    recognized.then_some((fill, line))
}

/// Six matrix entries, or `None` unless every one reads.
fn read_matrix(cursor: &mut Cursor) -> Option<Matrix> {
    let mut values = [0.0; 6];
    for value in &mut values {
        *value = normalize_zero(cursor.number()?);
    }
    let [a, b, c, d, e, f] = values;
    Some(Matrix { a, b, c, d, e, f })
}

/// A transformation as dvipdfmx's `spc_read_dimtrns_pdfm` reads it, ignoring dimensions.
fn parse_transform(args: &str) -> Option<Matrix> {
    let mut cursor = Cursor::new(args.as_bytes());
    let (mut scale, mut xscale, mut yscale, mut rotate, mut matrix) = (None, None, None, 0.0, None);
    while !cursor.at_end() {
        match cursor.ident()? {
            b"scale" => scale = Some(cursor.number()?),
            b"xscale" => xscale = Some(cursor.number()?),
            b"yscale" => yscale = Some(cursor.number()?),
            b"rotate" => rotate = cursor.number()?,
            b"matrix" => matrix = Some(read_matrix(&mut cursor)?),
            // Only whether the length reads matters, so magnification does not.
            b"width" | b"height" | b"depth" => {
                cursor.length(1.0)?;
            }
            b"clip" => {
                cursor.number()?;
            }
            b"bbox" => {
                for _ in 0..4 {
                    cursor.number()?;
                }
            }
            b"hide" => {}
            _ => return None,
        }
    }
    if scale.is_some() && (xscale.is_some() || yscale.is_some()) {
        return None;
    }
    if matrix.is_some() {
        return matrix;
    }
    let xscale = xscale.or(scale).unwrap_or(1.0);
    let yscale = yscale.or(scale).unwrap_or(1.0);
    let (sin, cos) = rotate.to_radians().sin_cos();
    Some(Matrix {
        a: normalize_zero(xscale * cos),
        b: normalize_zero(xscale * sin),
        c: normalize_zero(-yscale * sin),
        d: normalize_zero(yscale * cos),
        e: 0.0,
        f: 0.0,
    })
}

/// `pdf:image` options and file, as dvipdfmx reads them, with `mag` the DVI magnification.
pub(super) fn parse_image_special(text: &str, mag: f32) -> Option<ImageSpecial> {
    let mut cursor = Cursor::new(text.strip_prefix("pdf:image")?.as_bytes());
    let mut matrix = Matrix::IDENTITY;
    let mut page = 0;
    let mut width = None;
    let mut height = None;
    let path = loop {
        let mut ahead = cursor;
        match ahead.ident() {
            Some(b"matrix") => {
                cursor = ahead;
                matrix = read_matrix(&mut cursor)?;
            }
            Some(b"page") => {
                cursor = ahead;
                page = cursor.number()?.max(1.0) as u32 - 1;
            }
            Some(b"width") => {
                cursor = ahead;
                width = Some(normalize_zero(cursor.length(mag)?));
            }
            Some(b"height") => {
                cursor = ahead;
                height = Some(normalize_zero(cursor.length(mag)?));
            }
            _ => {
                if let Object::String(path) = cursor.object()? {
                    break String::from_utf8(path).ok()?;
                }
            }
        }
    };
    let is_pdf = path
        .rsplit('.')
        .next()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"));
    Some(ImageSpecial {
        path,
        kind: if is_pdf {
            ImageKind::Pdf
        } else {
            ImageKind::Raster
        },
        matrix,
        page,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rounded(matrix: Matrix) -> [f32; 6] {
        [matrix.a, matrix.b, matrix.c, matrix.d, matrix.e, matrix.f]
            .map(|value| normalize_zero((value * 1000.0).round() / 1000.0))
    }

    #[test]
    fn pdf_colors_read_as_dvipdfmx_reads_them() {
        assert_eq!(parse_pdfm_color("[1 0 0]"), Some(Color::rgb(1.0, 0.0, 0.0)));
        assert_eq!(parse_pdfm_color(" 0.5"), Some(Color::gray(0.5)));
        assert_eq!(
            parse_pdfm_color("/DeviceCMYK [0 0 1 0]"),
            Some(Color::cmyk(0.0, 0.0, 1.0, 0.0))
        );
        assert_eq!(parse_pdfm_color("Yellow"), Color::dvips_named("Yellow"));
        assert_eq!(parse_pdfm_color("/DeviceRGB [1 0]"), None);
        assert_eq!(parse_pdfm_color("[1 0"), None);
        assert_eq!(parse_pdfm_color("/Pattern @p"), None);
    }

    #[test]
    fn pdf_fill_and_stroke_colors_read_as_dvipdfmx_reads_them() {
        let red = Color::rgb(1.0, 0.0, 0.0);
        let blue = Color::rgb(0.0, 0.0, 1.0);
        let current = (Color::BLACK, Color::BLACK);
        let read = |args| parse_pdfm_fill_stroke(args, current);
        assert_eq!(read(" [1 0 0]"), (red, red));
        assert_eq!(
            read(" 1 0 0 0 0 1"),
            (Color::cmyk(1.0, 0.0, 0.0, 0.0), Color::BLACK)
        );
        assert_eq!(read(" [1 0 0] [0 0 1]"), (red, blue));
        assert_eq!(read(" stroke [0 0 1]"), (Color::BLACK, blue));
        assert_eq!(read(" fill [1 0 0] stroke 0 0 1"), (red, blue));
        assert_eq!(read(" [0.5]"), (Color::gray(0.5), Color::gray(0.5)));
        assert_eq!(read(" frobnicate"), current);
    }

    #[test]
    fn image_options_read_as_dvipdfmx_reads_them() {
        let image = parse_image_special(
            r"pdf:image width 5cm height 1truein page 2 matrix 2 0 0 2 0 0 (fig\(1\).pdf)",
            2.0,
        )
        .unwrap();
        assert_eq!(image.width, Some(5.0 * (72.0 / 2.54)));
        assert_eq!(image.height, Some(36.0));
        assert_eq!(image.page, 1);
        assert_eq!(rounded(image.matrix), [2.0, 0.0, 0.0, 2.0, 0.0, 0.0]);
        assert_eq!(image.path, "fig(1).pdf");
        assert!(matches!(image.kind, ImageKind::Pdf));

        assert_eq!(
            parse_image_special("pdf:image width 5 furlongs (a.png)", 1.0).map(|image| image.path),
            None
        );
        assert_eq!(
            parse_image_special("pdf:image (unclosed.png", 1.0).map(|image| image.path),
            None
        );
    }

    #[test]
    fn transforms_read_as_dvipdfmx_reads_them() {
        let read = |args| parse_transform(args).map(rounded);
        assert_eq!(read(" rotate 90"), Some([0.0, 1.0, -1.0, 0.0, 0.0, 0.0]));
        assert_eq!(read(" rotate 180"), Some([-1.0, 0.0, 0.0, -1.0, 0.0, 0.0]));
        assert_eq!(
            read(" xscale -1 yscale 1"),
            Some([-1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
        );
        assert_eq!(
            read(" scale 2 rotate 90"),
            Some([0.0, 2.0, -2.0, 0.0, 0.0, 0.0])
        );
        assert_eq!(
            read(" rotate 90 matrix 2 0 0 3 4 5"),
            Some([2.0, 0.0, 0.0, 3.0, 4.0, 5.0])
        );
        assert_eq!(read(" width 3 cm rotate 90"), read(" rotate 90"));
        assert_eq!(read(""), Some([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]));
        assert_eq!(read(" scale 2 xscale 3"), None);
        assert_eq!(read(" rotate"), None);
        assert_eq!(read(" spin 90"), None);
        assert_eq!(read(" matrix 1 0 0 1"), None);
    }
}
