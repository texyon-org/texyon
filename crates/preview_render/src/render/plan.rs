//! Frozen per-page drawing plans produced by analysis.

use crate::backend::{Matrix, Path, PositionedChar, PositionedGlyph, StrokeStyle};
use crate::color::Color;
use crate::links::{Destination, Link, RectBp};
use crate::resource::{ResourceIdentity, ResourceKind};
use crate::rotation::PageRotation;

use super::UnsupportedSummary;

#[derive(Clone)]
pub(crate) struct PagePlan {
    pub(crate) width_bp: f32,
    pub(crate) height_bp: f32,
    pub(crate) rotation: PageRotation,
    pub(crate) operations: Vec<DrawOperation>,
    pub(crate) links: Vec<Link>,
    pub(crate) destinations: Vec<Destination>,
    pub(crate) unsupported: UnsupportedSummary,
}

impl PagePlan {
    /// Turn the page the way a viewer displays it.
    pub(crate) fn apply_rotation(&mut self) {
        // Most pages are upright, and turning them would still touch every glyph.
        if self.rotation == PageRotation::None {
            return;
        }
        let size = [self.width_bp, self.height_bp];
        let turn = self.rotation.matrix(size);
        [self.width_bp, self.height_bp] = self.rotation.turn_size(size);
        for operation in &mut self.operations {
            operation.concat(turn);
        }
        let point = |x: f32, y: f32| {
            let (x, y) = turn.map_point((x.into(), y.into()));
            (x as f32, y as f32)
        };
        for link in &mut self.links {
            let (x0, y0) = point(link.rect.left, link.rect.top);
            let (x1, y1) = point(link.rect.right, link.rect.bottom);
            link.rect = RectBp {
                left: x0.min(x1),
                top: y0.min(y1),
                right: x0.max(x1),
                bottom: y0.max(y1),
            };
        }
        for destination in &mut self.destinations {
            (destination.x_bp, destination.y_bp) = point(destination.x_bp, destination.y_bp);
        }
    }
}

#[derive(Clone)]
pub(crate) enum DrawOperation {
    Rule {
        height: i32,
        width: i32,
        transform: Matrix,
        color: Color,
    },
    NativeGlyphs {
        identity: ResourceIdentity,
        face_index: u32,
        size: i32,
        glyphs: Vec<PositionedGlyph>,
        color: Color,
        extend: u32,
        slant: u32,
        embolden: u32,
        vertical: bool,
    },
    Image {
        identity: ResourceIdentity,
        kind: ImageKind,
        transform: Matrix,
        page: u32,
        width: Option<f32>,
        height: Option<f32>,
    },
    ClassicChars {
        tfm_identity: ResourceIdentity,
        program_identity: ResourceIdentity,
        encoding_identity: ResourceIdentity,
        scale: u32,
        chars: Vec<PositionedChar>,
        color: Color,
    },
    PathFill {
        path: Path,
        even_odd: bool,
        transform: Matrix,
        color: Color,
    },
    PathStroke {
        path: Path,
        style: StrokeStyle,
        transform: Matrix,
        color: Color,
    },
    ClipPath {
        path: Path,
        even_odd: bool,
        transform: Matrix,
    },
    PopClip,
}

impl DrawOperation {
    /// Apply `outer` after the operation's own transforms.
    fn concat(&mut self, outer: Matrix) {
        match self {
            Self::Rule { transform, .. }
            | Self::Image { transform, .. }
            | Self::PathFill { transform, .. }
            | Self::PathStroke { transform, .. }
            | Self::ClipPath { transform, .. } => *transform = transform.concat(outer),
            Self::NativeGlyphs { glyphs, .. } => {
                for glyph in glyphs {
                    glyph.transform = glyph.transform.concat(outer);
                }
            }
            Self::ClassicChars { chars, .. } => {
                for char in chars {
                    char.transform = char.transform.concat(outer);
                }
            }
            Self::PopClip => {}
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ImageKind {
    Raster,
    Pdf,
}

impl ImageKind {
    pub(crate) fn resource_kind(self) -> ResourceKind {
        match self {
            Self::Raster => ResourceKind::Image,
            Self::Pdf => ResourceKind::Pdf,
        }
    }

    pub(crate) fn ledger_name(self) -> &'static str {
        match self {
            Self::Raster => "raster-image",
            Self::Pdf => "embedded-pdf",
        }
    }
}
