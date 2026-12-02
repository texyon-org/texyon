//! Scratch buffers for the text of native-font words.

use std::mem;
use std::ops::{Deref, Range};

use crate::base::utf8::utf16_units;
use crate::ffi::teckit_icu::FontMappingHandle;
use crate::print::errors::{Abort, Capacity};

/// Scratch buffers for native text, kept for their allocations and dead between uses.
#[derive(Default)]
pub(crate) struct NativeBuffers {
    text: NativeText,
    /// The output of a font mapping.
    pub mapped: Vec<u16>,
}

impl NativeBuffers {
    /// The empty text buffer, lent out for one word so it can be read while
    /// the engine state is borrowed mutably.
    pub(super) fn take_text(&mut self) -> NativeText {
        let mut text = mem::take(&mut self.text);
        text.0.clear();
        text
    }

    pub(super) fn restore_text(&mut self, text: NativeText) {
        self.text = text;
    }
}

/// The UTF-16 text of the native word the main loop is collecting.
#[derive(Default)]
pub(super) struct NativeText(Vec<u16>);

impl NativeText {
    /// Upstream grows the text until memory runs out.
    const MAX: usize = 1 << 20;

    fn ensure_room(&self, extra: usize) -> Result<(), Abort> {
        if self.0.len() + extra < Self::MAX {
            Ok(())
        } else {
            Err(Abort::overflow(Capacity::NativeTextSize, Self::MAX))
        }
    }

    pub(super) fn push_char(&mut self, c: u32) -> Result<(), Abort> {
        let (units, n) = utf16_units(c);
        self.ensure_room(n)?;
        self.0.extend_from_slice(&units[..n]);
        Ok(())
    }

    /// Replaces the text with its mapping, done in `scratch`.
    pub(super) fn map(
        &mut self,
        mapping: &FontMappingHandle,
        scratch: &mut Vec<u16>,
    ) -> Result<(), Abort> {
        mapping.map_units(&self.0, scratch);
        mem::swap(&mut self.0, scratch);
        self.ensure_room(0)
    }

    /// Appends `word` and then the text at `range`, returning where they start.
    pub(super) fn push_joined(
        &mut self,
        word: &[u16],
        range: Range<usize>,
    ) -> Result<usize, Abort> {
        let start = self.0.len();
        self.ensure_room(word.len() + range.len())?;
        self.0.extend_from_slice(word);
        self.0.extend_from_within(range);
        Ok(start)
    }

    pub(super) fn truncate(&mut self, len: usize) {
        self.0.truncate(len);
    }
}

impl Deref for NativeText {
    type Target = [u16];

    fn deref(&self) -> &[u16] {
        &self.0
    }
}
