//! The typed tables of `eqtb`: each holds one kind of value, with the level it was defined at.

mod char_codes;
mod loc;
mod table;

use crate::base::cmd::Cmd;
use crate::base::command::Command;
use crate::base::consts::{LEVEL_ONE, LEVEL_ZERO, NULL_FONT, NUMBER_USVS};
use crate::base::params::{DimenPar, GluePar, IntPar, TokPar};
use crate::base::token::TokenList;
use crate::base::units::{FontId, PrimNum, Scaled, StrNumber};
use crate::memory::glue_store::GlueSpecId;
use crate::memory::mem::{MemState, ZERO_GLUE};
use crate::memory::mem_types::zeroed_vec;
use crate::memory::node::{BoxNode, NodePtr, ParShapeNode, PenaltiesNode};
use crate::preview::journal::{JournaledVec, WordDelta, journaled_fields};
use crate::print::errors::Abort;
use crate::scanning::pgfmath::KnownCs;
use crate::state::EngineState;
use crate::tables::cs::{CsId, NameSlot};
use crate::tables::hash::{HashEntry, PrimEntry};
use crate::tables::save::{Restore, SaveEntry, SaveStackState};

pub(crate) use char_codes::*;
pub(crate) use loc::*;
pub(crate) use table::*;

macro_rules! tables {
    ($($name:ident: $t:ty),* $(,)?) => {
        journaled_fields! {
            /// Undoes one epoch of `eqtb` and the hash.
            pub(crate) struct EqtbDelta for EqtbState {
                $($name: TableDelta<$t>,)*
                hash: WordDelta<HashEntry>,
                prim: WordDelta<PrimEntry>,
            }
        }

        impl EqtbState {
            pub(crate) fn release_tables(&mut self) {
                $(self.$name = Table::default();)*
                self.inter_char.clear();
            }

            pub(crate) fn hash_tables(&self, h: &mut impl std::hash::Hasher) {
                use std::hash::Hash;
                $(
                    self.$name.values().hash(h);
                    self.$name.levels().hash(h);
                )*
                for (pair, list, level) in self.inter_char.entries() {
                    (pair, list, level).hash(h);
                }
            }
        }
    };
}

tables!(
    meanings: Command,
    ints: i32,
    dimens: Scaled,
    glue: GlueSpecId,
    toks: TokenList,
    shapes: ShapeRef,
    boxes: Option<NodePtr<BoxNode>>,
    fonts: FontId,
    cat_codes: Cmd,
    lc_codes: i32,
    uc_codes: i32,
    sf_codes: SfCode,
    math_codes: i32,
    del_codes: i32,
);

impl EqtbState {
    pub(crate) fn define<L: EqLoc>(
        &mut self,
        save_stack: &mut SaveStackState,
        mem: &mut MemState,
        global: bool,
        loc: L,
        v: L::Value,
    ) -> Result<(), Abort> {
        let table = L::table(self);
        let (old, level) = (table.get(loc), table.level(loc));
        if global {
            old.destroy(mem)?;
            L::table_mut(self).set(loc, v, LEVEL_ONE);
            return Ok(());
        }
        if old == v {
            return v.destroy(mem);
        }
        if level == save_stack.cur_level {
            old.destroy(mem)?;
        } else if save_stack.cur_level > LEVEL_ONE {
            save_stack.save(L::restore(Old {
                loc,
                value: old,
                level,
            }))?;
        }
        L::table_mut(self).set(loc, v, save_stack.cur_level);
        Ok(())
    }
}

pub(crate) fn define<L: EqLoc>(
    st: &mut EngineState,
    global: bool,
    loc: L,
    v: L::Value,
) -> Result<(), Abort> {
    st.eqtb
        .define(&mut st.save_stack, &mut st.mem, global, loc, v)
}

/// Puts back what a group changed, unless the location was defined globally since.
pub(crate) fn restore<L: EqLoc>(st: &mut EngineState, old: Old<L>) -> Result<(), Abort> {
    let table = L::table(&st.eqtb);
    if table.level(old.loc) == LEVEL_ONE {
        old.value.destroy(&mut st.mem)
    } else {
        table.get(old.loc).destroy(&mut st.mem)?;
        L::table_mut(&mut st.eqtb).set(old.loc, old.value, old.level);
        Ok(())
    }
}

impl SaveStackState {
    pub(crate) fn save(&mut self, r: Restore) -> Result<(), Abort> {
        if self.save_stack_full() {
            return Err(self.overflow());
        }
        self.push(SaveEntry::Restore(r));
        Ok(())
    }
}

pub(crate) struct EqtbState {
    /// The lowest bucket handed out to a colliding name so far.
    pub hash_used: NameSlot,
    pub hash_high: u32,
    pub no_new_control_sequence: bool,
    pub prim_used: PrimNum,
    pub cs_count: i32,
    pub meanings: Table<CsId, Command>,
    pub ints: Table<IntLoc, i32>,
    pub dimens: Table<DimenLoc, Scaled>,
    pub glue: Table<GlueLoc, GlueSpecId>,
    pub toks: Table<ToksLoc, TokenList>,
    pub shapes: Table<ShapeLoc, ShapeRef>,
    pub fonts: Table<FontLoc, FontId>,
    pub cat_codes: Table<CatLoc, Cmd>,
    pub lc_codes: Table<LcLoc, i32>,
    pub uc_codes: Table<UcLoc, i32>,
    pub sf_codes: Table<SfLoc, SfCode>,
    pub math_codes: Table<MathLoc, i32>,
    pub del_codes: Table<DelLoc, i32>,
    pub inter_char: SparseTable<InterCharPair, TokenList>,
    pub boxes: Table<BoxLoc, Option<NodePtr<BoxNode>>>,
    pub prim: JournaledVec<PrimEntry>,
    /// The `next` and `text` of each control sequence from the first hash bucket on.
    pub hash: JournaledVec<HashEntry>,
    pub hash_extra: u32,
    pub cs_top: CsId,
    pub pgfmath: KnownCs,
}

impl Default for EqtbState {
    fn default() -> Self {
        EqtbState {
            hash_used: NameSlot::BUCKETS_END,
            hash_high: 0,
            no_new_control_sequence: false,
            prim_used: PrimNum::LAST,
            cs_count: 0,
            meanings: Default::default(),
            inter_char: Default::default(),
            ints: Default::default(),
            dimens: Default::default(),
            glue: Default::default(),
            toks: Default::default(),
            shapes: Default::default(),
            boxes: Default::default(),
            fonts: Default::default(),
            cat_codes: Default::default(),
            lc_codes: Default::default(),
            uc_codes: Default::default(),
            sf_codes: Default::default(),
            math_codes: Default::default(),
            del_codes: Default::default(),
            prim: vec![PrimEntry::default(); 2101].into(),
            hash: JournaledVec::default(),
            hash_extra: 0,
            cs_top: CsId::UNDEFINED,
            pgfmath: KnownCs::default(),
        }
    }
}

impl EqtbState {
    pub(crate) fn alloc_tables(&mut self) {
        self.cs_top = CsId::top(self.hash_extra);
        let cs = self.cs_top.index() + 1;
        self.meanings = Table::at_level(cs, Command::UndefinedCs, LEVEL_ZERO);
        self.hash = zeroed_vec(self.cs_top.hash_index().map_or(0, |i| i + 1)).into();
        self.ints = Table::new(IntLoc::LEN, 0);
        self.inter_char.clear();
        self.dimens = Table::new(DimenLoc::LEN, Scaled::ZERO);
        self.glue = Table::new(GlueLoc::LEN, ZERO_GLUE);
        self.toks = Table::new(ToksLoc::LEN, TokenList::NULL);
        self.shapes = Table::new(ShapeLoc::LEN, ShapeRef::NONE);
        self.boxes = Table::new(BoxLoc::LEN, None);
        self.fonts = Table::new(FontLoc::LEN, NULL_FONT);
        let usvs = NUMBER_USVS as usize;
        self.cat_codes = Table::new(usvs, Cmd::ESCAPE);
        self.lc_codes = Table::new(usvs, 0);
        self.uc_codes = Table::new(usvs, 0);
        self.sf_codes = Table::new(usvs, SfCode::default());
        self.math_codes = Table::new(usvs, 0);
        self.del_codes = Table::new(usvs, -1);
    }
}

impl EqtbState {
    #[inline(always)]
    pub(crate) fn meaning(&self, cs: CsId) -> Command {
        self.meanings.get(cs)
    }

    #[inline]
    pub(crate) fn cs_level(&self, cs: CsId) -> u16 {
        self.meanings.level(cs)
    }

    #[inline]
    pub(crate) fn set_meaning(&mut self, cs: CsId, m: Command, level: u16) {
        self.meanings.set(cs, m, level);
    }

    #[inline]
    pub(crate) fn hash_next(&self, p: CsId) -> Option<CsId> {
        p.hash_index()
            .and_then(|i| self.hash.get(i))
            .and_then(|h| h.next)
    }

    #[inline]
    pub(crate) fn set_hash_next(&mut self, p: CsId, next: CsId) {
        let Some(index) = p.hash_index() else {
            return;
        };
        self.hash.at_mut(index).next = Some(next);
    }

    /// The name of control sequence `p`, `text(p)`, none below the first hash bucket.
    #[inline]
    pub fn text(&self, p: CsId) -> StrNumber {
        p.hash_index()
            .and_then(|i| self.hash.get(i))
            .map_or(StrNumber::NONE, |h| h.text)
    }

    #[inline]
    pub fn set_text(&mut self, p: CsId, s: StrNumber) {
        let Some(index) = p.hash_index() else {
            return;
        };
        self.hash.at_mut(index).text = s;
    }

    #[inline]
    pub fn prim_next(&self, p: PrimNum) -> Option<PrimNum> {
        self.prim[p.index()].next
    }

    #[inline]
    pub fn set_prim_next(&mut self, p: PrimNum, next: Option<PrimNum>) {
        self.prim.at_mut(p.index()).next = next;
    }

    #[inline]
    pub fn prim_text(&self, p: PrimNum) -> Option<StrNumber> {
        self.prim[p.index()].text
    }

    #[inline]
    pub fn set_prim_text(&mut self, p: PrimNum, s: Option<StrNumber>) {
        self.prim.at_mut(p.index()).text = s;
    }

    #[inline]
    pub(crate) fn font_id_text(&self, f: FontId) -> StrNumber {
        self.text(CsId::font_id(f))
    }

    #[inline]
    pub(crate) fn cur_font(&self) -> FontId {
        self.fonts.get(FontLoc::CUR)
    }

    #[inline]
    pub(crate) fn tok_par(&self, n: TokPar) -> TokenList {
        self.toks.get(n.loc())
    }
    #[inline]
    pub(crate) fn par_shape(&self) -> Option<NodePtr<ParShapeNode>> {
        NodePtr::from_ptr(self.shapes.get(ShapeLoc::ParShape).ptr())
    }
    #[inline]
    pub(crate) fn penalties(&self, loc: ShapeLoc) -> Option<NodePtr<PenaltiesNode>> {
        NodePtr::from_ptr(self.shapes.get(loc).ptr())
    }
    #[inline]
    pub(crate) fn box_reg(&self, n: impl Into<Register>) -> Option<NodePtr<BoxNode>> {
        self.boxes.get(BoxLoc::register(n.into()))
    }
    #[inline]
    pub(crate) fn set_box_reg(&mut self, n: impl Into<Register>, b: Option<NodePtr<BoxNode>>) {
        self.boxes.set_value(BoxLoc::register(n.into()), b);
    }
    #[inline]
    pub(crate) fn skip(&self, n: impl Into<Register>) -> GlueSpecId {
        self.glue.get(GlueLoc::skip(n.into()))
    }
    #[inline]
    pub(crate) fn dimen(&self, n: impl Into<Register>) -> Scaled {
        self.dimens.get(DimenLoc::dimen(n.into()))
    }
    #[inline]
    pub(crate) fn toks(&self, n: impl Into<Register>) -> TokenList {
        self.toks.get(ToksLoc::register(n.into()))
    }
    #[inline]
    pub(crate) fn count(&self, n: impl Into<Register>) -> i32 {
        self.ints.get(IntLoc::count(n.into()))
    }
    #[inline]
    pub(crate) fn math_font(&self, n: i32) -> FontId {
        self.fonts.get(FontLoc::math(n))
    }
    #[inline(always)]
    pub(crate) fn cat_code(&self, c: i32) -> Cmd {
        self.cat_codes.get(CatLoc::of(c))
    }
    #[inline]
    pub(crate) fn lc_code(&self, c: i32) -> i32 {
        self.lc_codes.get(LcLoc::of(c))
    }
    #[inline]
    pub(crate) fn uc_code(&self, c: i32) -> i32 {
        self.uc_codes.get(UcLoc::of(c))
    }
    #[inline]
    pub(crate) fn sf_code(&self, c: i32) -> SfCode {
        self.sf_codes.get(SfLoc::of(c))
    }
    #[inline]
    pub(crate) fn math_code(&self, c: i32) -> i32 {
        self.math_codes.get(MathLoc::of(c))
    }
    #[inline]
    pub(crate) fn del_code(&self, c: i32) -> i32 {
        self.del_codes.get(DelLoc::of(c))
    }

    #[inline]
    pub fn int_par(&self, n: IntPar) -> i32 {
        self.ints.get(n.loc())
    }
    #[inline]
    pub fn set_int_par(&mut self, n: IntPar, v: i32) {
        self.ints.set_value(n.loc(), v);
    }
    #[inline]
    pub fn dimen_par(&self, n: DimenPar) -> Scaled {
        self.dimens.get(n.loc())
    }
    #[inline]
    pub fn set_dimen_par(&mut self, n: DimenPar, v: Scaled) {
        self.dimens.set_value(n.loc(), v);
    }
    /// The spec of glue parameter `n`, never null.
    #[inline]
    pub fn glue_par(&self, n: GluePar) -> GlueSpecId {
        self.glue.get(n.loc())
    }

    #[inline]
    pub fn set_glue_par(&mut self, n: GluePar, spec: GlueSpecId) {
        self.glue.set_value(n.loc(), spec);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::consts::LEVEL_ZERO;
    use crate::tables::save::unsave;

    fn state() -> EngineState<'static> {
        let mut st = EngineState::default();
        st.eqtb.ints = Table::new(IntLoc::LEN, 0);
        st.save_stack.alloc(16);
        st.save_stack.save_size = 16;
        st.save_stack.cur_level = LEVEL_ONE;
        st.input.open_levels = vec![Default::default()];
        st
    }

    fn define(st: &mut EngineState, global: bool, loc: IntLoc, v: i32) {
        let (eqtb, ss, mem) = (&mut st.eqtb, &mut st.save_stack, &mut st.mem);
        eqtb.define(ss, mem, global, loc, v).unwrap();
    }

    #[test]
    fn a_group_restores_a_local_value_but_keeps_a_global_one() {
        let mut st = state();
        let (a, b) = (
            IntLoc::count(Register::of(1)),
            IntLoc::count(Register::of(2)),
        );
        define(&mut st, false, a, 5);
        define(&mut st, false, b, 6);
        st.save_stack.new_save_level(Default::default(), 0).unwrap();
        define(&mut st, false, a, 7);
        define(&mut st, true, b, 8);
        define(&mut st, false, b, 9);
        assert_eq!((st.eqtb.ints.get(a), st.eqtb.ints.level(a)), (7, 2));
        unsave(&mut st).unwrap();
        assert_eq!((st.eqtb.ints.get(a), st.eqtb.ints.level(a)), (5, LEVEL_ONE));
        assert_eq!((st.eqtb.ints.get(b), st.eqtb.ints.level(b)), (8, LEVEL_ONE));
        assert_ne!(st.eqtb.ints.level(a), LEVEL_ZERO);
    }

    #[test]
    fn locations_name_their_parameter_or_register() {
        let last = Register::new(32767).unwrap();
        assert!(
            matches!(IntLoc::count(Register::of(3)).get(), IntSlot::Count(r) if r == Register::of(3))
        );
        assert!(matches!(IntLoc::par(IntPar::Mag).get(), IntSlot::Par(17)));
        assert_eq!(
            IntLoc::from_raw(IntLoc::count(last).raw()),
            Some(IntLoc::count(last))
        );
        assert_eq!(IntLoc::from_raw(IntLoc::count(last).raw() + 1), None);
        assert_eq!(Register::new(32768), None);
        assert!(
            matches!(DimenLoc::dimen(Register::of(0)).get(), DimenSlot::Dimen(r) if r == Register::of(0))
        );
        assert!(matches!(GlueLoc::mu_skip(last).get(), GlueSlot::MuSkip(r) if r == last));
        assert!(matches!(GlueLoc::skip(last).get(), GlueSlot::Skip(r) if r == last));
    }
}
