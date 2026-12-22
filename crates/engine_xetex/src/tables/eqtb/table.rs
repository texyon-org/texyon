//! The value and level tables `eqtb` is made of, and the traits tying locations to them.

use std::collections::BTreeMap;
use std::marker::PhantomData;

use bytemuck::Zeroable;

use crate::base::cmd::Cmd;
use crate::base::command::Command;
use crate::base::consts::LEVEL_ONE;
use crate::base::units::{FontId, Scaled};
use crate::memory::mem::MemState;
use crate::preview::journal::{Delta, JournalWord, Journaled, JournaledVec, WordDelta};
use crate::print::errors::Abort;
use crate::tables::save::Restore;

use super::EqtbState;

pub(crate) trait EqValue: JournalWord + PartialEq {
    #[inline]
    fn destroy(self, _mem: &mut MemState) -> Result<(), Abort> {
        Ok(())
    }
}

impl EqValue for i32 {}
impl EqValue for FontId {}
impl EqValue for Cmd {}

impl EqValue for Command {
    #[inline]
    fn destroy(self, mem: &mut MemState) -> Result<(), Abort> {
        mem.destroy_meaning(self)
    }
}

impl EqValue for Scaled {}

pub(crate) trait EqLoc: Copy {
    type Value: EqValue;
    type Store: EqStore<Self, Self::Value>;
    /// The level of an entry nothing assigned yet.
    const FRESH_LEVEL: u16 = LEVEL_ONE;
    fn index(self) -> usize;
    fn table(eqtb: &EqtbState) -> &Self::Store;
    fn table_mut(eqtb: &mut EqtbState) -> &mut Self::Store;
    fn restore(old: Old<Self>) -> Restore;
}

/// Implements [`EqLoc`] for `$loc`, kept in `eqtb.$table` and saved as `Restore::$restore`.
macro_rules! impl_eq_loc {
    ($loc:ty, $store:ident, $value:ty, $table:ident, $restore:ident, |$l:ident| $index:expr $(, $fresh:expr)?) => {
        impl $crate::tables::eqtb::EqLoc for $loc {
            type Value = $value;
            type Store = $crate::tables::eqtb::$store<Self, $value>;
            $(const FRESH_LEVEL: u16 = $fresh;)?
            #[inline(always)]
            fn index(self) -> usize {
                let $l = self;
                $index
            }
            #[inline(always)]
            fn table(eqtb: &$crate::tables::eqtb::EqtbState) -> &Self::Store {
                &eqtb.$table
            }
            #[inline(always)]
            fn table_mut(eqtb: &mut $crate::tables::eqtb::EqtbState) -> &mut Self::Store {
                &mut eqtb.$table
            }
            fn restore(old: $crate::tables::eqtb::Old<Self>) -> $crate::tables::save::Restore {
                $crate::tables::save::Restore::$restore(old)
            }
        }
    };
}

pub(crate) use impl_eq_loc;

pub(crate) trait EqStore<L, T> {
    fn get(&self, loc: L) -> T;
    fn level(&self, loc: L) -> u16;
    fn set(&mut self, loc: L, value: T, level: u16);
}

impl<I: EqLoc<Value = T>, T: EqValue> EqStore<I, T> for Table<I, T> {
    #[inline(always)]
    fn get(&self, loc: I) -> T {
        Table::get(self, loc)
    }
    #[inline(always)]
    fn level(&self, loc: I) -> u16 {
        Table::level(self, loc)
    }
    #[inline(always)]
    fn set(&mut self, loc: I, value: T, level: u16) {
        Table::set(self, loc, value, level);
    }
}

/// A table for a huge, mostly default location space: it stores only the
/// locations that differ from `V::default()` at level one.
#[derive(Clone)]
pub(crate) struct SparseTable<K, V> {
    entries: BTreeMap<K, (V, u16)>,
}

impl<K, V> Default for SparseTable<K, V> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }
}

impl<K: Ord + Copy, V: Copy + Default + PartialEq> SparseTable<K, V> {
    pub(crate) fn entries(&self) -> impl Iterator<Item = (K, V, u16)> + '_ {
        self.entries.iter().map(|(&k, &(v, level))| (k, v, level))
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }
}

impl<K: Ord + Copy, V: Copy + Default + PartialEq> EqStore<K, V> for SparseTable<K, V> {
    #[inline]
    fn get(&self, loc: K) -> V {
        self.entries.get(&loc).map_or_else(V::default, |e| e.0)
    }
    #[inline]
    fn level(&self, loc: K) -> u16 {
        self.entries.get(&loc).map_or(LEVEL_ONE, |e| e.1)
    }
    fn set(&mut self, loc: K, value: V, level: u16) {
        if value == V::default() && level == LEVEL_ONE {
            self.entries.remove(&loc);
        } else {
            self.entries.insert(loc, (value, level));
        }
    }
}

#[derive(Copy, Clone)]
pub(crate) struct Old<L: EqLoc> {
    pub(crate) loc: L,
    pub(crate) value: L::Value,
    pub(crate) level: u16,
}

/// One table: a value and a level per location, journaled for checkpoints.
pub(crate) struct Table<I, T: Copy> {
    values: JournaledVec<T>,
    /// Each level XOR [`EqLoc::FRESH_LEVEL`], so that untouched entries are zero.
    levels: JournaledVec<u16>,
    _index: PhantomData<fn(I)>,
}

impl<I, T: Copy> Default for Table<I, T> {
    fn default() -> Self {
        Self {
            values: JournaledVec::default(),
            levels: JournaledVec::default(),
            _index: PhantomData,
        }
    }
}

impl<I: EqLoc<Value = T>, T: EqValue> Table<I, T> {
    pub(crate) fn new(len: usize, value: T) -> Self {
        Self {
            values: vec![value; len].into(),
            levels: bytemuck::zeroed_vec(len).into(),
            ..Self::default()
        }
    }

    /// A table whose fresh value is all zero bits, which leaves untouched pages unmapped.
    pub(crate) fn zeroed(len: usize) -> Self
    where
        T: Zeroable,
    {
        Self {
            values: bytemuck::zeroed_vec(len).into(),
            levels: bytemuck::zeroed_vec(len).into(),
            ..Self::default()
        }
    }

    pub(crate) fn fill(&mut self, value: T, level: u16) {
        for k in 0..self.values.len() {
            self.values.set(k, value);
            self.levels.set(k, level ^ I::FRESH_LEVEL);
        }
    }

    #[inline(always)]
    pub(crate) fn get(&self, i: I) -> T {
        self.values[i.index()]
    }

    #[inline]
    pub(crate) fn level(&self, i: I) -> u16 {
        self.levels[i.index()] ^ I::FRESH_LEVEL
    }

    #[inline]
    pub(crate) fn set(&mut self, i: I, value: T, level: u16) {
        let k = i.index();
        self.values.set(k, value);
        self.levels.set(k, level ^ I::FRESH_LEVEL);
    }

    #[inline]
    pub(crate) fn set_value(&mut self, i: I, value: T) {
        let k = i.index();
        self.values.set(k, value);
    }

    /// The values, for writes no checkpoint undoes, such as loading a format.
    pub(crate) fn values_unjournaled_mut(&mut self) -> &mut [T] {
        self.values.unjournaled_mut()
    }

    /// The levels, for writes no checkpoint undoes, such as loading a format.
    pub(crate) fn levels_unjournaled_mut(&mut self) -> &mut [u16] {
        self.levels.unjournaled_mut()
    }

    pub(crate) fn values(&self) -> &[T] {
        &self.values
    }

    pub(crate) fn levels(&self) -> &[u16] {
        &self.levels
    }
}

impl<I, T: JournalWord> Journaled for Table<I, T> {
    type Delta = TableDelta<T>;

    fn arm(&mut self) {
        self.values.arm();
        self.levels.arm();
    }

    fn disarm(&mut self) {
        self.values.disarm();
        self.levels.disarm();
    }

    fn seal(&mut self) -> TableDelta<T> {
        TableDelta {
            values: self.values.seal(),
            levels: self.levels.seal(),
        }
    }

    fn snapshot(&self) -> TableDelta<T> {
        TableDelta {
            values: self.values.snapshot(),
            levels: self.levels.snapshot(),
        }
    }

    fn apply(&mut self, delta: &TableDelta<T>) {
        self.values.apply(&delta.values);
        self.levels.apply(&delta.levels);
    }
}

/// Undoes one epoch of a [`Table`].
#[derive(Clone)]
pub(crate) struct TableDelta<T: Copy> {
    values: WordDelta<T>,
    levels: WordDelta<u16>,
}

impl<T: Copy> Default for TableDelta<T> {
    fn default() -> Self {
        Self {
            values: WordDelta::default(),
            levels: WordDelta::default(),
        }
    }
}

impl<T: Copy> Delta for TableDelta<T> {
    fn compose_with_older(&mut self, older: TableDelta<T>) {
        self.values.compose_with_older(older.values);
        self.levels.compose_with_older(older.levels);
    }

    fn compact(&mut self) {
        self.values.compact();
        self.levels.compact();
    }

    fn allocated_bytes(&self) -> usize {
        self.values.allocated_bytes() + self.levels.allocated_bytes()
    }
}
