//! Locations of the parameters, registers, fonts and shapes.

use bytemuck::{Pod, Zeroable};

use crate::base::codes::code_enum;
use crate::base::command::Command;
use crate::base::consts::LEVEL_ZERO;
use crate::base::params::{DimenPar, GluePar, IntPar, TokPar};
use crate::base::token::TokenList;
use crate::base::units::{FontId, MemPtr, Scaled};
use crate::memory::glue_store::GlueSpecId;
use crate::memory::mem::MemState;
use crate::memory::node::{BoxNode, NodePtr, ParShapeNode, PenaltiesNode};
use crate::print::errors::Abort;
use crate::tables::cs::CsId;

use super::table::{EqValue, impl_eq_loc};

impl_eq_loc!(
    CsId,
    Table,
    Command,
    meanings,
    Cs,
    |cs| CsId::index(cs),
    LEVEL_ZERO
);

/// A register number: `\count`, `\dimen`, `\skip`, `\muskip`, `\toks` or `\box` 0 to 32767.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash, Default)]
pub(crate) struct Register(u16);

impl Register {
    pub(crate) const COUNT: u32 = 32768;

    pub(crate) fn new(n: i32) -> Option<Register> {
        u16::try_from(n)
            .ok()
            .filter(|&r| u32::from(r) < Self::COUNT)
            .map(Register)
    }

    pub(crate) const fn get(self) -> u16 {
        self.0
    }

    pub(crate) const fn of(n: u8) -> Register {
        Register(n as u16)
    }
}

impl From<u8> for Register {
    fn from(n: u8) -> Register {
        Register(u16::from(n))
    }
}

impl From<Register> for i32 {
    fn from(n: Register) -> i32 {
        i32::from(n.0)
    }
}

macro_rules! eq_loc {
    ($(#[$doc:meta])* $loc:ident, $len:expr, $value:ty, $table:ident, $restore:ident) => {
        $(#[$doc])*
        #[derive(Copy, Clone, PartialEq, Eq, Debug)]
        pub(crate) struct $loc(u32);

        impl $loc {
            pub(crate) const LEN: usize = $len;

            pub(crate) const fn raw(self) -> i32 {
                self.0.cast_signed()
            }

            pub(crate) fn from_raw(raw: i32) -> Option<$loc> {
                u32::try_from(raw)
                    .ok()
                    .filter(|&r| usize::try_from(r).is_ok_and(|r| r < Self::LEN))
                    .map($loc)
            }
        }

        impl_eq_loc!($loc, Table, $value, $table, $restore, |l| {
            usize::try_from(l.0).unwrap_or(usize::MAX)
        });
    };
}

const INT_PARS: u32 = IntPar::COUNT as u32;
const DIMEN_PARS: u32 = DimenPar::COUNT as u32;
const GLUE_PARS: u32 = GluePar::COUNT as u32;
const TOK_PARS: u32 = TokPar::COUNT as u32;
const REGISTERS: usize = Register::COUNT as usize;

fn par_number(n: u32) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

fn register(n: u32) -> Register {
    Register(u16::try_from(n).unwrap_or(u16::MAX))
}

eq_loc!(IntLoc, INT_PARS as usize + REGISTERS, i32, ints, Int);

impl IntLoc {
    pub(crate) const fn par(p: IntPar) -> IntLoc {
        IntLoc(p as u32)
    }

    pub(crate) const fn count(n: Register) -> IntLoc {
        IntLoc(INT_PARS + n.0 as u32)
    }

    pub(crate) fn get(self) -> IntSlot {
        match self.0.checked_sub(INT_PARS) {
            Some(n) => IntSlot::Count(register(n)),
            None => IntSlot::Par(par_number(self.0)),
        }
    }
}

pub(crate) enum IntSlot {
    Par(u16),
    Count(Register),
}

eq_loc!(
    DimenLoc,
    DIMEN_PARS as usize + REGISTERS,
    Scaled,
    dimens,
    Dimen
);

impl DimenLoc {
    pub(crate) const fn par(p: DimenPar) -> DimenLoc {
        DimenLoc(p as u32)
    }

    pub(crate) const fn dimen(n: Register) -> DimenLoc {
        DimenLoc(DIMEN_PARS + n.0 as u32)
    }

    pub(crate) fn get(self) -> DimenSlot {
        match self.0.checked_sub(DIMEN_PARS) {
            Some(n) => DimenSlot::Dimen(register(n)),
            None => DimenSlot::Par(par_number(self.0)),
        }
    }
}

pub(crate) enum DimenSlot {
    Par(u16),
    Dimen(Register),
}

impl EqValue for GlueSpecId {
    #[inline]
    fn destroy(self, mem: &mut MemState) -> Result<(), Abort> {
        mem.delete_glue_ref(self);
        Ok(())
    }
}

eq_loc!(
    GlueLoc,
    GLUE_PARS as usize + 2 * REGISTERS,
    GlueSpecId,
    glue,
    Glue
);

impl GlueLoc {
    pub(crate) const fn par(p: GluePar) -> GlueLoc {
        GlueLoc(p as u32)
    }

    pub(crate) const fn skip(n: Register) -> GlueLoc {
        GlueLoc(GLUE_PARS + n.0 as u32)
    }

    pub(crate) const fn mu_skip(n: Register) -> GlueLoc {
        GlueLoc(GLUE_PARS + Register::COUNT + n.0 as u32)
    }

    pub(crate) fn get(self) -> GlueSlot {
        match self.0.checked_sub(GLUE_PARS) {
            None => GlueSlot::Par(par_number(self.0)),
            Some(n) if n < Register::COUNT => GlueSlot::Skip(register(n)),
            Some(n) => GlueSlot::MuSkip(register(n - Register::COUNT)),
        }
    }
}

pub(crate) enum GlueSlot {
    Par(u16),
    Skip(Register),
    MuSkip(Register),
}

impl EqValue for TokenList {
    #[inline]
    fn destroy(self, mem: &mut MemState) -> Result<(), Abort> {
        mem.tokens.delete_ref(self);
        Ok(())
    }
}

eq_loc!(
    ToksLoc,
    TOK_PARS as usize + REGISTERS,
    TokenList,
    toks,
    Toks
);

impl ToksLoc {
    pub(crate) const fn par(p: TokPar) -> ToksLoc {
        ToksLoc(p as u32 - TokPar::OutputRoutine as u32)
    }

    pub(crate) const fn register(n: Register) -> ToksLoc {
        ToksLoc(TOK_PARS + n.0 as u32)
    }

    pub(crate) fn get(self) -> ToksSlot {
        match self.0.checked_sub(TOK_PARS) {
            Some(n) => ToksSlot::Register(register(n)),
            None => ToksSlot::Par(par_number(self.0) + TokPar::OutputRoutine as u16),
        }
    }
}

pub(crate) enum ToksSlot {
    Par(u16),
    Register(Register),
}

code_enum! {
    pub(crate) enum ShapeLoc: u8 {
        ParShape = 0 => "parshape",
        InterLinePenalties = 1 => "interlinepenalties",
        ClubPenalties = 2 => "clubpenalties",
        WidowPenalties = 3 => "widowpenalties",
        DisplayWidowPenalties = 4 => "displaywidowpenalties",
    }
}

impl ShapeLoc {
    pub(crate) const LEN: usize = ShapeLoc::DisplayWidowPenalties as usize + 1;
}

impl_eq_loc!(ShapeLoc, Table, ShapeRef, shapes, Shape, |l| l as usize);

#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Hash, Pod, Zeroable)]
#[repr(transparent)]
pub(crate) struct ShapeRef(MemPtr);

impl ShapeRef {
    pub(crate) const NONE: ShapeRef = ShapeRef(None);

    pub(crate) fn par_shape(p: NodePtr<ParShapeNode>) -> ShapeRef {
        ShapeRef(Some(p.idx()))
    }

    pub(crate) fn penalties(p: NodePtr<PenaltiesNode>) -> ShapeRef {
        ShapeRef(Some(p.idx()))
    }

    pub(crate) fn ptr(self) -> MemPtr {
        self.0
    }

    pub(crate) fn from_ptr(p: MemPtr) -> ShapeRef {
        ShapeRef(p)
    }
}

impl EqValue for ShapeRef {
    #[inline]
    fn destroy(self, mem: &mut MemState) -> Result<(), Abort> {
        mem.free_shape_ref(self.0);
        Ok(())
    }
}

impl EqValue for Option<NodePtr<BoxNode>> {
    #[inline]
    fn destroy(self, mem: &mut MemState) -> Result<(), Abort> {
        mem.flush_node_list(self.map(NodePtr::idx))
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) struct BoxLoc(Register);

impl BoxLoc {
    pub(crate) const LEN: usize = REGISTERS;

    pub(crate) const fn register(n: Register) -> BoxLoc {
        BoxLoc(n)
    }

    pub(crate) fn raw(self) -> i32 {
        i32::from(self.0.0)
    }
}

impl_eq_loc!(BoxLoc, Table, Option<NodePtr<BoxNode>>, boxes, Box, |l| {
    usize::from(l.0.0)
});

eq_loc!(FontLoc, 1 + 3 * 256, FontId, fonts, Font);

impl FontLoc {
    pub(crate) const CUR: FontLoc = FontLoc(0);
    pub(crate) const TEXT: FontLoc = FontLoc(1);
    pub(crate) const SCRIPT: FontLoc = FontLoc(1 + 256);
    pub(crate) const SCRIPT_SCRIPT: FontLoc = FontLoc(1 + 512);

    /// The math font `n` past `\textfont0`: a family plus `TEXT_SIZE`, `SCRIPT_SIZE` or
    /// `SCRIPT_SCRIPT_SIZE`. Out of range for any other `n`.
    #[inline]
    pub(crate) fn math(n: i32) -> FontLoc {
        FontLoc(u32::try_from(n + 1).unwrap_or(u32::MAX))
    }

    pub(crate) fn family(self, fam: u8) -> FontLoc {
        FontLoc(self.0 + u32::from(fam))
    }

    pub(crate) fn math_offset(self) -> i32 {
        self.raw() - 1
    }
}
