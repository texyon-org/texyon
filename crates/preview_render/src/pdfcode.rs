//! Persistent interpreter for `pdf:code` content-stream fragments.

use crate::pdfsyntax::{Cursor, Object};
use crate::render::DrawOperation;
use crate::units::sp_to_bp;
use crate::{Color, Matrix, Path, PathCommand, StrokeStyle};

const ONE_INCH_BP: f32 = 72.0;

#[derive(Clone, Copy)]
struct SavedState {
    ctm: Matrix,
    gh: i32,
    gv: i32,
    fill: Color,
    line: Color,
    style: StrokeStyle,
    clip_depth: u32,
}

/// Persistent PDF graphics state. XeTeX commonly splits one path over many specials.
#[derive(Clone)]
pub(crate) struct PdfGraphics {
    ctm: Matrix,
    gh: i32,
    gv: i32,
    pub(crate) fill: Color,
    line: Color,
    style: StrokeStyle,
    clip_depth: u32,
    path: Path,
    stack: Vec<SavedState>,
}

pub(crate) struct PdfRun {
    pub(crate) operations: Vec<DrawOperation>,
    pub(crate) supported: Vec<&'static str>,
    pub(crate) unsupported: Vec<String>,
}

impl Default for PdfGraphics {
    fn default() -> Self {
        Self {
            ctm: Matrix {
                d: -1.0,
                e: ONE_INCH_BP,
                f: ONE_INCH_BP,
                ..Matrix::IDENTITY
            },
            gh: 0,
            gv: 0,
            fill: Color::BLACK,
            line: Color::BLACK,
            style: StrokeStyle::solid(1.0),
            clip_depth: 0,
            path: Path::default(),
            stack: Vec::new(),
        }
    }
}

impl PdfGraphics {
    pub(crate) fn reset_page(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn set_colors(&mut self, fill: Color, line: Color) {
        self.fill = fill;
        self.line = line;
    }

    pub(crate) fn colors(&self) -> (Color, Color) {
        (self.fill, self.line)
    }

    /// Pen position relative to the last transform origin, in PDF user space.
    fn user_offset(&self, pen_x: i32, pen_y: i32) -> (f32, f32) {
        (
            sp_to_bp(pen_x.wrapping_sub(self.gh)),
            -sp_to_bp(pen_y.wrapping_sub(self.gv)),
        )
    }

    pub(crate) fn current_transform(&self, pen_x: i32, pen_y: i32) -> Matrix {
        let (e, f) = self.user_offset(pen_x, pen_y);
        Matrix {
            e,
            f,
            ..Matrix::IDENTITY
        }
        .concat(self.ctm)
    }

    /// The pen position of the last transform.
    pub(crate) fn origin(&self) -> (i32, i32) {
        (self.gh, self.gv)
    }

    /// A DVI position in big points from the page's top-left corner.
    pub(crate) fn page_point(&self, pen_x: i32, pen_y: i32) -> (f32, f32) {
        let Matrix { e, f, .. } = self.current_transform(pen_x, pen_y);
        (e, f)
    }

    pub(crate) fn save_state(&mut self) {
        self.stack.push(SavedState {
            ctm: self.ctm,
            gh: self.gh,
            gv: self.gv,
            fill: self.fill,
            line: self.line,
            style: self.style,
            clip_depth: self.clip_depth,
        });
    }

    fn restore(&mut self, operations: &mut Vec<DrawOperation>) -> bool {
        let Some(saved) = self.stack.pop() else {
            return false;
        };
        for _ in saved.clip_depth..self.clip_depth {
            operations.push(DrawOperation::PopClip);
        }
        self.ctm = saved.ctm;
        self.gh = saved.gh;
        self.gv = saved.gv;
        self.fill = saved.fill;
        self.line = saved.line;
        self.style = saved.style;
        self.clip_depth = saved.clip_depth;
        true
    }

    pub(crate) fn restore_state(&mut self) -> Option<Vec<DrawOperation>> {
        let mut operations = Vec::new();
        self.restore(&mut operations).then_some(operations)
    }

    pub(crate) fn begin_transform(&mut self, transform: Matrix, pen_x: i32, pen_y: i32) {
        self.save_state();
        self.ctm = self.current_transform(pen_x, pen_y);
        self.gh = pen_x;
        self.gv = pen_y;
        self.ctm = transform.concat(self.ctm);
    }

    /// Apply the linear part of `matrix` about the pen instead of the origin.
    pub(crate) fn concatenate_about_pen(&mut self, matrix: Matrix, pen_x: i32, pen_y: i32) {
        let Matrix { a, b, c, d, e, f } = matrix;
        let (user_x, user_y) = self.user_offset(pen_x, pen_y);
        let transform = Matrix {
            e: (1.0 - a) * user_x - c * user_y + e,
            f: (1.0 - d) * user_y - b * user_x + f,
            ..matrix
        };
        self.ctm = transform.concat(self.ctm);
    }

    pub(crate) fn run(&mut self, payload: &[u8], pen_x: i32, pen_y: i32) -> PdfRun {
        let mut run = PdfRun {
            operations: Vec::new(),
            supported: Vec::new(),
            unsupported: Vec::new(),
        };
        let mut operands = Vec::new();
        for object in Cursor::new(payload) {
            match object {
                Object::Keyword(operator) => {
                    self.execute(operator, &operands, pen_x, pen_y, &mut run);
                    operands.clear();
                }
                operand => operands.push(operand),
            }
        }
        run
    }

    fn execute(
        &mut self,
        operator: &[u8],
        operands: &[Object],
        pen_x: i32,
        pen_y: i32,
        run: &mut PdfRun,
    ) {
        let operand = |count: usize, index: usize| {
            operands
                .len()
                .checked_sub(count)
                .and_then(|start| operands.get(start + index))
        };
        let arg = |count: usize, index: usize| {
            operand(count, index)
                .and_then(Object::number)
                .unwrap_or(0.0)
        };
        if let Some((paint, count)) = device_color_operator(operator) {
            let mut components = [0.0; 4];
            for (index, component) in components[..count].iter_mut().enumerate() {
                *component = arg(count, index);
            }
            if let Some(color) = Color::from_components(&components[..count]) {
                match paint {
                    Paint::Fill => self.fill = color,
                    Paint::Stroke => self.line = color,
                }
            }
            run.supported.push("pdf-code-color");
            return;
        }
        match operator {
            b"cm" => {
                let matrix = Matrix {
                    a: arg(6, 0),
                    b: arg(6, 1),
                    c: arg(6, 2),
                    d: arg(6, 3),
                    e: arg(6, 4),
                    f: arg(6, 5),
                };
                self.ctm = matrix.concat(self.current_transform(pen_x, pen_y));
                self.gh = pen_x;
                self.gv = pen_y;
                run.supported.push("pdf-code-transform");
            }
            b"q" => {
                self.save_state();
                run.supported.push("pdf-code-save");
            }
            b"Q" => {
                if self.restore(&mut run.operations) {
                    run.supported.push("pdf-code-restore");
                } else {
                    run.unsupported.push("pdf-code-stack-underflow".into());
                }
            }
            b"w" => {
                self.style.width = arg(1, 0);
                run.supported.push("pdf-code-stroke-state");
            }
            b"j" => {
                self.style.join = arg(1, 0) as i32;
                run.supported.push("pdf-code-stroke-state");
            }
            b"J" => {
                self.style.cap = arg(1, 0) as i32;
                run.supported.push("pdf-code-stroke-state");
            }
            b"M" => {
                self.style.miter_limit = arg(1, 0);
                run.supported.push("pdf-code-stroke-state");
            }
            b"d" => {
                if let Some(dash) = operand(2, 0).and_then(Object::numbers) {
                    self.style.set_dash(&dash, arg(2, 1));
                    run.supported.push("pdf-code-stroke-state");
                }
            }
            b"m" => self
                .path
                .commands
                .push(PathCommand::MoveTo(arg(2, 0), arg(2, 1))),
            b"l" => self
                .path
                .commands
                .push(PathCommand::LineTo(arg(2, 0), arg(2, 1))),
            b"c" => self.path.commands.push(PathCommand::CurveTo(
                arg(6, 0),
                arg(6, 1),
                arg(6, 2),
                arg(6, 3),
                arg(6, 4),
                arg(6, 5),
            )),
            b"v" => self.path.commands.push(PathCommand::CurveTo(
                arg(4, 0),
                arg(4, 1),
                arg(4, 0),
                arg(4, 1),
                arg(4, 2),
                arg(4, 3),
            )),
            b"y" => self.path.commands.push(PathCommand::CurveTo(
                arg(4, 0),
                arg(4, 1),
                arg(4, 2),
                arg(4, 3),
                arg(4, 2),
                arg(4, 3),
            )),
            b"re" => self.path.commands.push(PathCommand::Rect(
                arg(4, 0),
                arg(4, 1),
                arg(4, 0) + arg(4, 2),
                arg(4, 1) + arg(4, 3),
            )),
            b"h" => self.path.commands.push(PathCommand::Close),
            b"n" => {
                self.path.commands.clear();
                run.supported.push("pdf-code-path");
            }
            b"f" | b"F" | b"f*" => {
                run.operations.push(DrawOperation::PathFill {
                    path: self.path.clone(),
                    even_odd: operator == b"f*",
                    transform: self.current_transform(pen_x, pen_y),
                    color: self.fill,
                });
                self.path.commands.clear();
                run.supported.push("pdf-code-fill");
            }
            b"S" | b"s" => {
                if operator == b"s" {
                    self.path.commands.push(PathCommand::Close);
                }
                run.operations.push(DrawOperation::PathStroke {
                    path: self.path.clone(),
                    style: self.style,
                    transform: self.current_transform(pen_x, pen_y),
                    color: self.line,
                });
                self.path.commands.clear();
                run.supported.push("pdf-code-stroke");
            }
            b"b" | b"b*" | b"B" | b"B*" => {
                if matches!(operator, b"b" | b"b*") {
                    self.path.commands.push(PathCommand::Close);
                }
                let even_odd = operator.ends_with(b"*");
                let transform = self.current_transform(pen_x, pen_y);
                run.operations.push(DrawOperation::PathFill {
                    path: self.path.clone(),
                    even_odd,
                    transform,
                    color: self.fill,
                });
                run.operations.push(DrawOperation::PathStroke {
                    path: self.path.clone(),
                    style: self.style,
                    transform,
                    color: self.line,
                });
                self.path.commands.clear();
                run.supported.push("pdf-code-fill-stroke");
            }
            b"W" | b"W*" => {
                run.operations.push(DrawOperation::ClipPath {
                    path: self.path.clone(),
                    even_odd: operator == b"W*",
                    transform: self.current_transform(pen_x, pen_y),
                });
                self.clip_depth += 1;
                run.supported.push("pdf-code-clip");
            }
            b"ri" | b"i" | b"BMC" | b"BDC" | b"EMC" | b"MP" | b"DP" | b"BX" | b"EX" | b"d0"
            | b"d1" => run.supported.push("pdf-code-noop"),
            b"BT" | b"ET" | b"Tj" | b"TJ" | b"Tf" | b"Td" | b"TD" | b"Tm" | b"T*" | b"Tc"
            | b"Tw" | b"Tz" | b"TL" | b"Tr" | b"Ts" | b"'" | b"\"" => {
                run.unsupported.push("pdf-code-text".into())
            }
            b"Do" => run.unsupported.push("pdf-code-xobject".into()),
            b"sh" => run.unsupported.push("pdf-code-shading".into()),
            b"gs" => run.unsupported.push("pdf-code-extgstate".into()),
            b"cs" | b"CS" | b"sc" | b"SC" | b"scn" | b"SCN" => {
                run.unsupported.push("pdf-code-colorspace".into())
            }
            other => run
                .unsupported
                .push(format!("pdf-code-op-{}", String::from_utf8_lossy(other))),
        }
    }
}

/// Which of the current colors an operator sets.
#[derive(Clone, Copy)]
pub(crate) enum Paint {
    Fill,
    Stroke,
}

/// What a device color operator sets, and how many components it takes.
pub(crate) fn device_color_operator(operator: &[u8]) -> Option<(Paint, usize)> {
    match operator {
        b"g" => Some((Paint::Fill, 1)),
        b"G" => Some((Paint::Stroke, 1)),
        b"rg" => Some((Paint::Fill, 3)),
        b"RG" => Some((Paint::Stroke, 3)),
        b"k" => Some((Paint::Fill, 4)),
        b"K" => Some((Paint::Stroke, 4)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_and_transform_persist_across_fragments() {
        let mut graphics = PdfGraphics::default();
        graphics.run(b"2 0 0 2 0 0 cm", 0, 0);
        graphics.run(b"0 0 m", 0, 0);
        graphics.run(b"10 20 l", 0, 0);
        let run = graphics.run(b"S", 0, 0);
        let DrawOperation::PathStroke {
            path, transform, ..
        } = &run.operations[0]
        else {
            panic!("expected stroke");
        };
        assert_eq!(path.commands.len(), 2);
        assert_eq!(
            (transform.a, transform.d, transform.e, transform.f),
            (2.0, -2.0, 72.0, 72.0)
        );
    }

    #[test]
    fn restore_balances_nested_clip() {
        let mut graphics = PdfGraphics::default();
        graphics.run(b"q", 0, 0);
        graphics.run(b"0 0 10 10 re W n", 0, 0);
        let run = graphics.run(b"Q", 0, 0);
        assert!(matches!(
            run.operations.as_slice(),
            [DrawOperation::PopClip]
        ));
    }
}
