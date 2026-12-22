//! The per-character code tables, `\catcode` to `\delcode` and `\XeTeXcharclass`.

use bytemuck::{Pod, Zeroable};

use crate::base::cmd::Cmd;
use crate::base::codes::code_enum;
use crate::base::token::TokenList;

use super::table::{EqValue, impl_eq_loc};

impl EqValue for SfCode {}

/// XeTeX's character class, set by `\XeTeXcharclass`.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash, Default, Pod, Zeroable)]
#[repr(transparent)]
pub(crate) struct CharClass(u16);

impl CharClass {
    /// The class at word boundaries: glue, a box, the start of a word.
    pub(crate) const BOUNDARY: CharClass = CharClass(4095);
    /// Characters that never take inter-character tokens.
    pub(crate) const IGNORED: CharClass = CharClass(4096);

    pub(crate) fn new(n: i32) -> Option<CharClass> {
        u16::try_from(n)
            .ok()
            .filter(|&n| n <= Self::IGNORED.0)
            .map(CharClass)
    }
}

impl From<CharClass> for i32 {
    fn from(class: CharClass) -> i32 {
        i32::from(class.0)
    }
}

/// An `\sfcode` slot: the space factor code and the character class.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash, Default, Pod, Zeroable)]
#[repr(C)]
pub(crate) struct SfCode {
    /// The factor XOR INITEX's 1000, so that an untouched entry is zero.
    factor: u16,
    class: CharClass,
}

impl SfCode {
    /// The largest space factor code `\sfcode` takes.
    pub(crate) const MAX_FACTOR: u16 = 0x7FFF;
    /// INITEX's code for most characters.
    pub(crate) const NORMAL: SfCode = SfCode {
        factor: 0,
        class: CharClass(0),
    };
    const NORMAL_FACTOR: u16 = 1000;
    /// INITEX's code for uppercase letters.
    pub(crate) const UPPERCASE: SfCode = SfCode {
        factor: 999 ^ Self::NORMAL_FACTOR,
        class: CharClass(0),
    };

    pub(crate) fn factor(self) -> u16 {
        self.factor ^ Self::NORMAL_FACTOR
    }

    pub(crate) fn class(self) -> CharClass {
        self.class
    }

    /// This code with space factor `factor`, if it is in range.
    pub(crate) fn with_factor(self, factor: i32) -> Option<SfCode> {
        let factor = u16::try_from(factor)
            .ok()
            .filter(|&f| f <= Self::MAX_FACTOR)?;
        Some(SfCode {
            factor: factor ^ Self::NORMAL_FACTOR,
            ..self
        })
    }

    pub(crate) fn with_class(self, class: CharClass) -> SfCode {
        SfCode { class, ..self }
    }

    /// The WEB packing: the class times 65536 plus the factor.
    pub(crate) fn packed(self) -> i32 {
        i32::from(self.class) * 65536 + i32::from(self.factor())
    }

    pub(crate) fn from_packed(packed: i32) -> Option<SfCode> {
        let class = CharClass::new(packed / 65536)?;
        SfCode::NORMAL.with_class(class).with_factor(packed % 65536)
    }
}

/// Two classes with `\XeTeXinterchartoks` between them, neither of them ignored.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub(crate) struct InterCharPair {
    first: CharClass,
    second: CharClass,
}

impl InterCharPair {
    /// The classes that pair up, the ones below [`CharClass::IGNORED`].
    const CLASSES: usize = CharClass::IGNORED.0 as usize;

    pub(crate) fn new(first: CharClass, second: CharClass) -> Option<InterCharPair> {
        (first != CharClass::IGNORED && second != CharClass::IGNORED)
            .then_some(InterCharPair { first, second })
    }

    pub(crate) fn classes(self) -> [CharClass; 2] {
        [self.first, self.second]
    }
}

impl_eq_loc!(
    InterCharPair,
    SparseTable,
    TokenList,
    inter_char,
    InterChar,
    |p| usize::from(p.first.0) * InterCharPair::CLASSES + usize::from(p.second.0)
);

macro_rules! code_loc {
    ($(#[$doc:meta])* $loc:ident, $value:ty, $table:ident, $restore:ident) => {
        $(#[$doc])*
        #[derive(Copy, Clone, PartialEq, Eq, Debug)]
        pub(crate) struct $loc(u32);

        impl $loc {
            /// The entry of character `c`, out of range for anything but a USV.
            #[inline(always)]
            pub(crate) fn of(c: i32) -> $loc {
                $loc(u32::try_from(c).unwrap_or(u32::MAX))
            }

            pub(crate) fn raw(self) -> i32 {
                i32::try_from(self.0).unwrap_or(-1)
            }
        }

        impl_eq_loc!($loc, Table, $value, $table, $restore, |l| {
            usize::try_from(l.0).unwrap_or(usize::MAX)
        });
    };
}

code_loc!(CatLoc, Cmd, cat_codes, Cat);
code_loc!(LcLoc, i32, lc_codes, Lc);
code_loc!(UcLoc, i32, uc_codes, Uc);
code_loc!(
    /// An `\sfcode` entry, which also holds the `\XeTeXcharclass`.
    SfLoc,
    SfCode,
    sf_codes,
    Sf
);
code_loc!(
    /// A `\mathcode` entry, in XeTeX's encoding.
    MathLoc,
    CodeChange,
    math_codes,
    Math
);
code_loc!(DelLoc, CodeChange, del_codes, Del);

/// A `\mathcode` or `\delcode` XOR INITEX's code for the character, so that an
/// untouched entry is zero.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash, Default, Pod, Zeroable)]
#[repr(transparent)]
pub(crate) struct CodeChange(i32);

impl EqValue for CodeChange {}

impl CodeChange {
    pub(crate) const fn raw(self) -> i32 {
        self.0
    }

    pub(crate) const fn from_raw(raw: i32) -> CodeChange {
        CodeChange(raw)
    }
}

impl MathLoc {
    #[inline]
    pub(crate) fn change(self, code: i32) -> CodeChange {
        CodeChange(code ^ self.raw())
    }

    #[inline]
    pub(crate) fn code(self, change: CodeChange) -> i32 {
        change.0 ^ self.raw()
    }
}

impl DelLoc {
    const INITIAL: i32 = -1;

    pub(crate) fn change(self, code: i32) -> CodeChange {
        CodeChange(code ^ Self::INITIAL)
    }

    pub(crate) fn code(self, change: CodeChange) -> i32 {
        change.0 ^ Self::INITIAL
    }
}

code_enum! {
    pub(crate) enum CodeTable: u8 {
        Cat = 0 => "catcode",
        Lc = 1 => "lccode",
        Uc = 2 => "uccode",
        Sf = 3 => "sfcode",
        Math = 4 => "mathcode",
        Del = 5 => "delcode",
    }
}

code_enum! {
    pub(crate) enum XetexCode: u8 {
        CharClass = 0 => "XeTeXcharclass",
        MathCodeNum = 1 => "Umathcodenum",
        MathCode = 2 => "Umathcode",
        DelCodeNum = 3 => "Udelcodenum",
        DelCode = 4 => "Udelcode",
    }
}

code_enum! {
    pub(crate) enum CaseTable: u8 {
        Lower = 0 => "lowercase",
        Upper = 1 => "uppercase",
    }
}
