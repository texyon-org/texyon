//! Control-sequence name lookups.

use hashbrown::HashTable;

use crate::base::consts::{BIGGEST_CHAR, PRIM_SIZE, TOO_BIG_CHAR};
use crate::base::units::{FontId, PrimNum, StrNumber};
use crate::base::utf8::utf16_units;
use crate::preview::journal::JournaledVec;
use crate::print::errors::{Abort, Capacity};
use crate::tables::cs::{CsId, CsKind, NameSlot};
use crate::tables::eqtb::EqtbState;
use crate::tables::string_pool::StringsState;

/// The named control sequences by name. Entries hash the UTF-16 units the pool
/// holds, so each name is stored once, in the pool.
#[derive(Default)]
pub(crate) struct NameIndex(HashTable<CsId>);

impl NameIndex {
    fn find(&self, hash: u64, mut is: impl FnMut(CsId) -> bool) -> Option<CsId> {
        self.0.find(hash, |&p| is(p)).copied()
    }

    fn insert(&mut self, hash: u64, p: CsId, text: impl Fn(CsId) -> u64) {
        self.0.insert_unique(hash, p, |&q| text(q));
    }

    /// Makes room for `n` names in an empty index.
    fn reserve(&mut self, n: u32) {
        self.0 = HashTable::with_capacity(n as usize);
    }

    /// Drops the names in slots from `used` on, which a rewind took back.
    pub(crate) fn forget_from(&mut self, used: u32) {
        self.0.retain(|p| match p.kind() {
            CsKind::Named(slot) => slot.raw() < used,
            _ => true,
        });
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.len()
    }
}

/// FxHash over UTF-16 units, with a final mix so the high bits hashbrown uses spread too.
fn name_hash(units: impl Iterator<Item = u16>) -> u64 {
    const K: u64 = 0xf135_7aea_2e62_a9c5;
    let h = units.fold(0u64, |h, u| (h ^ u64::from(u)).wrapping_mul(K));
    h.rotate_left(26)
}

/// The UTF-16 units of a name in the buffer, astral characters as surrogate pairs.
fn buffer_units(name: &[i32]) -> impl Iterator<Item = u16> {
    name.iter().flat_map(|&c| {
        let (units, n) = utf16_units(c.cast_unsigned());
        units.into_iter().take(n)
    })
}

fn slot_text(cs_text: &JournaledVec<StrNumber>, p: CsId) -> StrNumber {
    p.text_index()
        .and_then(|i| cs_text.get(i).copied())
        .unwrap_or(StrNumber::NONE)
}

fn rehash(strings: &StringsState, cs_text: &JournaledVec<StrNumber>, p: CsId) -> u64 {
    name_hash(
        strings.str_pool[strings.str_range(slot_text(cs_text, p))]
            .iter()
            .copied(),
    )
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default)]
pub(crate) struct PrimEntry {
    pub next: Option<PrimNum>,
    pub text: Option<StrNumber>,
}

pub(crate) const HASH_SIZE: i32 = 15000;
const PRIM_PRIME: i32 = 1777;

impl StringsState {
    #[inline]
    pub(crate) fn cur_length(&self) -> i32 {
        self.pool_ptr - self.cur_string_start()
    }
}

impl EqtbState {
    /// Named slots in use past the first `HASH_SIZE`.
    pub(crate) fn extras_used(&self) -> u32 {
        self.names_used.saturating_sub(HASH_SIZE.cast_unsigned())
    }

    /// The name of control sequence `p`, `text(p)`, none below the first named slot.
    #[inline]
    pub fn text(&self, p: CsId) -> StrNumber {
        slot_text(&self.cs_text, p)
    }

    /// Gives `p` a name. A named slot keeps the name it was looked up by.
    #[inline]
    pub fn set_text(&mut self, p: CsId, s: StrNumber) {
        let Some(index) = p.text_index() else {
            return;
        };
        self.cs_text.set(index, s);
    }

    /// Indexes every named slot in use, after a format load.
    pub(crate) fn index_names(&mut self, strings: &StringsState) {
        self.names.clear();
        self.names.reserve(self.names_used);
        for slot in NameSlot::used(self.names_used) {
            let p = slot.cs();
            let text = self.text(p);
            if text > StrNumber::NONE {
                let hash = rehash(strings, &self.cs_text, p);
                let cs_text = &self.cs_text;
                self.names.insert(hash, p, |q| rehash(strings, cs_text, q));
            }
        }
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

    pub fn id_lookup(&mut self, strings: &mut StringsState, name: &[i32]) -> Result<CsId, Abort> {
        let l = i32::try_from(name.len()).map_err(|_| strings.pool_overflow())?;
        let utf16_len = name
            .iter()
            .fold(l, |n, &c| if c >= TOO_BIG_CHAR { n + 1 } else { n });
        let hash = name_hash(buffer_units(name));
        let found = self.names.find(hash, |p| {
            let text = self.text(p);
            strings.length(text) == utf16_len && strings.str_eq_buf(name, text)
        });
        if let Some(p) = found {
            return Ok(p);
        }
        if self.no_new_control_sequence {
            return Ok(CsId::UNDEFINED);
        }

        let capacity = HASH_SIZE.cast_unsigned() + self.hash_extra;
        if self.names_used == capacity {
            return Err(Abort::Overflow {
                capacity: Capacity::HashSize,
                n: capacity.cast_signed(),
            });
        }
        let p = NameSlot::from_raw(self.names_used).cs();

        if strings.pool_ptr + utf16_len > strings.pool_size {
            return Err(strings.pool_overflow());
        }

        let d = strings.cur_length();
        while strings.pool_ptr > strings.cur_string_start() {
            strings.pool_ptr -= 1;
            strings.str_pool[(strings.pool_ptr + l).index()] =
                strings.str_pool[strings.pool_ptr.index()];
        }
        for u in buffer_units(name) {
            strings.append_char(u);
        }
        let s_idx = strings.make_string()?;
        strings.pool_ptr += d;

        self.names_used += 1;
        self.set_text(p, s_idx);
        let cs_text = &self.cs_text;
        self.names.insert(hash, p, |q| rehash(strings, cs_text, q));
        self.pgfmath.note(name, p);
        Ok(p)
    }

    pub fn prim_lookup(
        &mut self,
        strings: &mut StringsState,
        s: StrNumber,
    ) -> Result<Option<PrimNum>, Abort> {
        let mut p;
        let l;
        if s.raw() <= BIGGEST_CHAR {
            let Ok(c) = u32::try_from(s.raw()) else {
                return Ok(None);
            };
            p = PrimNum::FIRST.plus(c % PRIM_PRIME.cast_unsigned());
            l = 0;
        } else {
            let j = strings.str_start(s);
            l = if s == strings.str_ptr {
                strings.cur_length()
            } else {
                strings.length(s)
            };
            let mut h = i32::from(strings.str_pool[j.index()]);
            for k in (j + 1).until(j + l) {
                h = h + h + i32::from(strings.str_pool[k.index()]);
                while h >= PRIM_PRIME {
                    h -= PRIM_PRIME;
                }
            }
            p = PrimNum::FIRST.plus(h.cast_unsigned());
        }

        loop {
            let text = self.prim_text(p);
            match text {
                Some(name) if name.is_pool_string() => {
                    if strings.length(name) == l && strings.str_eq_str(name, s) {
                        return Ok(Some(p));
                    }
                }
                Some(name) if name == s => return Ok(Some(p)),
                _ => {}
            }

            let Some(next) = self.prim_next(p) else {
                if self.no_new_control_sequence {
                    return Ok(None);
                }
                if text.is_some() {
                    loop {
                        let Some(prev) = self.prim_used.prev() else {
                            return Err(Abort::Overflow {
                                capacity: Capacity::PrimitiveSize,
                                n: PRIM_SIZE,
                            });
                        };
                        self.prim_used = prev;
                        if self.prim_text(self.prim_used).is_none() {
                            break;
                        }
                    }
                    self.set_prim_next(p, Some(self.prim_used));
                    p = self.prim_used;
                }
                self.set_prim_text(p, Some(s));
                return Ok(Some(p));
            };

            p = next;
        }
    }

    pub(crate) fn prim_lookup_cs(
        &mut self,
        strings: &mut StringsState,
        cs: Option<CsId>,
    ) -> Result<Option<PrimNum>, Abort> {
        let Some(cs) = cs else {
            return Ok(None);
        };
        let s = match cs.kind() {
            CsKind::Active(_) => return Ok(None),
            CsKind::Single(c) => StrNumber::single_char(i32::from(c)),
            // WEB looks up the string after the single characters, as `null_cs - single_base`.
            CsKind::Null => StrNumber::from_raw(TOO_BIG_CHAR),
            _ => self.text(cs),
        };
        self.prim_lookup(strings, s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::units::PoolPos;
    use crate::tables::cs::NameSlot;

    fn tables() -> (EqtbState, StringsState) {
        let eqtb = EqtbState {
            prim_used: PrimNum::LAST,
            ..EqtbState::default()
        };
        let strings = StringsState {
            str_ptr: StrNumber::from_raw(TOO_BIG_CHAR),
            max_strings: StrNumber::from_raw(TOO_BIG_CHAR + 8),
            pool_size: PoolPos::from_raw(32),
            str_start: vec![PoolPos::ZERO; 9],
            str_pool: vec![0; 33],
            ..StringsState::default()
        };
        (eqtb, strings)
    }

    fn make(strings: &mut StringsState, text: &str) -> StrNumber {
        strings.append_units(&text.encode_utf16().collect::<Vec<_>>());
        strings.make_string().expect("room for the string")
    }

    fn named_tables() -> (EqtbState, StringsState) {
        let mut eqtb = EqtbState {
            hash_extra: 2,
            ..EqtbState::default()
        };
        eqtb.alloc_tables();
        let strings = StringsState {
            str_ptr: StrNumber::from_raw(TOO_BIG_CHAR),
            max_strings: StrNumber::from_raw(TOO_BIG_CHAR + 16),
            pool_size: PoolPos::from_raw(64),
            str_start: vec![PoolPos::ZERO; 17],
            str_pool: vec![0; 65],
            ..StringsState::default()
        };
        (eqtb, strings)
    }

    fn chars(name: &str) -> Vec<i32> {
        name.chars()
            .map(|c| i32::try_from(u32::from(c)).expect("a char"))
            .collect()
    }

    fn lookup(eqtb: &mut EqtbState, strings: &mut StringsState, name: &str) -> CsId {
        eqtb.id_lookup(strings, &chars(name)).expect("lookup")
    }

    #[test]
    fn id_lookup_hands_out_slots_in_order_and_finds_names_again() {
        let (mut eqtb, mut strings) = named_tables();
        let foo = lookup(&mut eqtb, &mut strings, "foo");
        let bar = lookup(&mut eqtb, &mut strings, "bar");
        let astral = lookup(&mut eqtb, &mut strings, "x\u{1D49C}");
        assert_eq!(foo, NameSlot::from_raw(0).cs());
        assert_eq!(bar, NameSlot::from_raw(1).cs());
        assert_eq!(astral, NameSlot::from_raw(2).cs());
        assert_eq!(lookup(&mut eqtb, &mut strings, "bar"), bar);
        assert_eq!(lookup(&mut eqtb, &mut strings, "x\u{1D49C}"), astral);
        assert_eq!(strings.length(eqtb.text(astral)), 3);
        assert_eq!(eqtb.names_used, 3);

        eqtb.no_new_control_sequence = true;
        assert_eq!(lookup(&mut eqtb, &mut strings, "baz"), CsId::UNDEFINED);
        assert_eq!(lookup(&mut eqtb, &mut strings, "foo"), foo);
        assert_eq!(eqtb.names_used, 3);
    }

    #[test]
    fn id_lookup_fills_the_extra_slots_then_overflows() {
        let (mut eqtb, mut strings) = named_tables();
        eqtb.names_used = HASH_SIZE.cast_unsigned() + 1;
        let last = lookup(&mut eqtb, &mut strings, "last");
        assert_eq!(last, CsId::top(2));
        assert!(matches!(
            eqtb.id_lookup(&mut strings, &chars("more")),
            Err(Abort::Overflow { capacity: Capacity::HashSize, n }) if n == HASH_SIZE + 2
        ));
    }

    #[test]
    fn names_a_rewind_takes_back_are_made_again() {
        let (mut eqtb, mut strings) = named_tables();
        let kept = lookup(&mut eqtb, &mut strings, "kept");
        let gone = lookup(&mut eqtb, &mut strings, "gone");
        eqtb.set_text(gone, StrNumber::NONE);
        eqtb.names.forget_from(1);
        eqtb.names_used = 1;
        let other = lookup(&mut eqtb, &mut strings, "other");
        assert_eq!(other, gone);
        assert_eq!(lookup(&mut eqtb, &mut strings, "kept"), kept);
        assert_eq!(
            lookup(&mut eqtb, &mut strings, "gone"),
            NameSlot::from_raw(2).cs()
        );
    }

    #[test]
    fn rewinding_and_remaking_a_name_keeps_one_entry() {
        let (mut eqtb, mut strings) = named_tables();
        lookup(&mut eqtb, &mut strings, "kept");
        for _ in 0..5 {
            let made = lookup(&mut eqtb, &mut strings, "again");
            eqtb.set_text(made, StrNumber::NONE);
            eqtb.names.forget_from(1);
            eqtb.names_used = 1;
            strings.str_ptr = strings.str_ptr.prev();
            strings.pool_ptr = strings.str_start(strings.str_ptr);
        }
        assert_eq!(eqtb.names.len(), 1);
    }

    #[test]
    fn index_names_finds_every_name_a_format_holds() {
        let (mut eqtb, mut strings) = named_tables();
        let one = lookup(&mut eqtb, &mut strings, "one");
        let two = lookup(&mut eqtb, &mut strings, "two");
        eqtb.names.clear();
        eqtb.index_names(&strings);
        eqtb.no_new_control_sequence = true;
        assert_eq!(lookup(&mut eqtb, &mut strings, "one"), one);
        assert_eq!(lookup(&mut eqtb, &mut strings, "two"), two);
    }

    #[test]
    fn prim_lookup_chains_colliding_names() {
        let (mut eqtb, mut strings) = tables();
        let a = StrNumber::from_raw(97);
        let b = StrNumber::from_raw(97 + PRIM_PRIME);
        let first = eqtb.prim_lookup(&mut strings, a).expect("lookup");
        let second = eqtb.prim_lookup(&mut strings, b).expect("lookup");
        assert_eq!(first, Some(PrimNum::FIRST.plus(97)));
        assert_eq!(second, PrimNum::LAST.prev());
        assert_eq!(eqtb.prim_next(first.expect("slot")), second);
        assert_eq!(eqtb.prim_text(second.expect("slot")), Some(b));
        assert_eq!(eqtb.prim_lookup(&mut strings, b).expect("lookup"), second);
        assert_eq!(eqtb.prim_lookup(&mut strings, a).expect("lookup"), first);

        eqtb.no_new_control_sequence = true;
        let c = StrNumber::from_raw(97 + 2 * PRIM_PRIME);
        assert_eq!(eqtb.prim_lookup(&mut strings, c).expect("lookup"), None);
    }

    #[test]
    fn prim_lookup_matches_pool_names_by_content() {
        let (mut eqtb, mut strings) = tables();
        // Same length and same hash bucket.
        let ac = make(&mut strings, "ac");
        let ba = make(&mut strings, "ba");
        let p = eqtb.prim_lookup(&mut strings, ac).expect("lookup");
        let again = make(&mut strings, "ac");
        assert_eq!(eqtb.prim_lookup(&mut strings, again).expect("lookup"), p);

        eqtb.no_new_control_sequence = true;
        assert_eq!(eqtb.prim_lookup(&mut strings, ba).expect("lookup"), None);
    }
}
