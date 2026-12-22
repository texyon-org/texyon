//! Shaping and measuring native word and glyph nodes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Deref;
use std::rc::Rc;
use std::sync::Arc;

use texyon_xetex_layout::{FloatPoint, GlyphBBox, LastRun, LayoutEngine};

use super::{FONT_FLAGS_COLORED, FONT_FLAGS_VERTICAL, d2fix, fix2d};
use crate::base::units::{FontId, Scaled, StrNumber};
use crate::ffi::teckit_icu::{Bidi, UBIDI_MIXED, UBIDI_RTL};
use crate::fonts::{FontState, OTGR_FONT_FLAG, Side};
use crate::memory::glyph_arena::{FixedPoint, GlyphBlob};
use crate::memory::mem::MemState;
use crate::memory::node::{GlyphNode, NativeWordNode, NodePtr};
use crate::print::errors::Abort;

const XDV_FLAG_VERTICAL: u16 = 0x0100;
const XDV_FLAG_COLORED: u16 = 0x0200;
const XDV_FLAG_EXTEND: u16 = 0x1000;
const XDV_FLAG_SLANT: u16 = 0x2000;
const XDV_FLAG_EMBOLDEN: u16 = 0x4000;

/// The longest text whose shaping is kept, in UTF-16 units. Words are shorter,
/// and a justified line is shaped once.
const MAX_CACHED_TEXT: usize = 64;

/// How many shaped texts a font keeps before it starts over.
const MAX_CACHED_WORDS: usize = 8192;

/// A native font's layout engine, with what it already measured.
pub(crate) struct FontEngineHandle {
    engine: LayoutEngine<'static>,
    letter_space: Scaled,
    /// By the paragraph direction and the text.
    words: RefCell<HashMap<(u8, Vec<u16>), ShapedWord>>,
    glyph_bboxes: RefCell<HashMap<u16, GlyphBBox>>,
}

impl Deref for FontEngineHandle {
    type Target = LayoutEngine<'static>;

    fn deref(&self) -> &Self::Target {
        &self.engine
    }
}

impl FontEngineHandle {
    pub(crate) fn new(engine: LayoutEngine<'static>, letter_space: Scaled) -> Self {
        FontEngineHandle {
            engine,
            letter_space,
            words: RefCell::default(),
            glyph_bboxes: RefCell::default(),
        }
    }

    fn glyph_bbox(&self, gid: u16) -> GlyphBBox {
        *self
            .glyph_bboxes
            .borrow_mut()
            .entry(gid)
            .or_insert_with(|| self.engine.glyph_bounds(u32::from(gid)))
    }

    /// Shapes `text`, or finds it among the words shaped before.
    fn shape_word(&self, text: Vec<u16>) -> ShapedWord {
        let key = (self.default_dir(), text);
        if let Some(word) = self.words.borrow().get(&key) {
            self.set_last_run(word.last_run);
            return word.clone();
        }
        let word = self.shape(&key.1, key.0);
        if key.1.len() <= MAX_CACHED_TEXT {
            let mut words = self.words.borrow_mut();
            if words.len() == MAX_CACHED_WORDS {
                words.clear();
            }
            words.insert(key, word.clone());
        }
        word
    }

    fn shape(&self, text: &[u16], default_dir: u8) -> ShapedWord {
        let bidi = Bidi::new(text, default_dir);
        let mut shaped = ShapedGlyphs::default();
        let dir = bidi.direction();
        let width = if dir == UBIDI_MIXED {
            let n_runs = bidi.count_runs();
            let mut total = 0;
            for run in 0..n_runs {
                total += layout_visual_run(&bidi, self, text, run);
            }
            let (mut x, mut y) = (0.0f64, 0.0f64);
            if total > 0 {
                for run in 0..n_runs {
                    let n_glyphs = layout_visual_run(&bidi, self, text, run);
                    let end = shaped.append_run(self, n_glyphs, x, y);
                    x += f64::from(end.x);
                    y += f64::from(end.y);
                }
            }
            x
        } else {
            let n_glyphs = self.layout_chars(text, dir == UBIDI_RTL) as i32;
            let end = shaped.append_run(self, n_glyphs, 0.0, 0.0);
            if n_glyphs > 0 { f64::from(end.x) } else { 0.0 }
        };
        let mut width = d2fix(width);
        let stored_count = shaped.gids.len() as u16;
        drop(bidi);

        let letter_space = self.letter_space;
        if letter_space != Scaled::ZERO {
            let mut ls_delta = Scaled::ZERO;
            for (loc, &advance) in shaped.locations.iter_mut().zip(&shaped.advances) {
                if advance == Scaled::ZERO && ls_delta != Scaled::ZERO {
                    ls_delta -= letter_space;
                }
                loc.x += ls_delta;
                ls_delta += letter_space;
            }
            if ls_delta != Scaled::ZERO {
                ls_delta -= letter_space;
                width += ls_delta;
            }
        }

        let glyph_count = usize::from(stored_count);
        shaped.locations.truncate(glyph_count);
        shaped.gids.truncate(glyph_count);
        let glyphs = GlyphBlob {
            locations: shaped.locations,
            gids: shaped.gids,
        };
        ShapedWord {
            ink: (glyph_count > 0).then(|| self.ink_extent(&glyphs)),
            glyphs: Arc::new(glyphs),
            width,
            last_run: self.last_run(),
        }
    }

    fn ink_extent(&self, glyphs: &GlyphBlob) -> (Scaled, Scaled) {
        let mut y_min = 65536.0f32;
        let mut y_max = -65536.0f32;
        for (loc, &gid) in glyphs.locations.iter().zip(&glyphs.gids) {
            let y = fix2d(-loc.y) as f32;
            let bbox = self.glyph_bbox(gid);
            let ht = bbox.y_max;
            let dp = -bbox.y_min;
            if y + ht > y_max {
                y_max = y + ht;
            }
            if y - dp < y_min {
                y_min = y - dp;
            }
        }
        (d2fix(f64::from(y_max)), -d2fix(f64::from(y_min)))
    }
}

/// The glyphs of a text in one font, and their extent.
#[derive(Clone)]
struct ShapedWord {
    glyphs: Arc<GlyphBlob>,
    width: Scaled,
    /// The height and depth of the glyphs, if there are any.
    ink: Option<(Scaled, Scaled)>,
    last_run: LastRun,
}

#[derive(Default)]
struct ShapedGlyphs {
    locations: Vec<FixedPoint>,
    gids: Vec<u16>,
    advances: Vec<Scaled>,
}

impl ShapedGlyphs {
    /// Append the `n_glyphs` glyphs of the engine's last layout, offset by
    /// `(x, y)`. Returns the pen position after them.
    fn append_run(
        &mut self,
        engine: &FontEngineHandle,
        n_glyphs: i32,
        x: f64,
        y: f64,
    ) -> FloatPoint {
        let n = n_glyphs as usize;
        let (glyphs, advances, positions) = engine.last_layout();

        self.gids.extend(glyphs.iter().map(|&g| g as u16));
        self.locations
            .extend(positions[..n].iter().map(|pos| FixedPoint {
                x: d2fix(f64::from(pos.x) + x),
                y: d2fix(f64::from(pos.y) + y),
            }));
        self.advances
            .extend(advances.iter().map(|&a| d2fix(f64::from(a))));
        positions[n]
    }
}

fn layout_visual_run(bidi: &Bidi, engine: &FontEngineHandle, text: &[u16], run_index: i32) -> i32 {
    let (logical_start, length, dir) = bidi.visual_run(run_index);
    let run = &text[logical_start as usize..(logical_start + length) as usize];
    engine.layout_chars(run, dir == UBIDI_RTL) as i32
}

impl MemState {
    pub fn get_native_glyph(&self, w: NodePtr<NativeWordNode>, index: u32) -> u16 {
        if index as usize >= self[w].glyph_count as usize {
            0
        } else {
            self.glyph_blobs.get(self[w].glyph_info).gids[index as usize]
        }
    }

    /// The first or last glyph of native word `w`, whose protrusion code applies.
    pub(crate) fn native_word_edge_glyph(
        &self,
        w: NodePtr<NativeWordNode>,
        side: Side,
    ) -> Option<u16> {
        let glyph_count = usize::from(self[w].glyph_count);
        if glyph_count == 0 {
            return None;
        }
        let gids = &self.glyph_blobs.get(self[w].glyph_info).gids;
        let gids = gids.get(..glyph_count)?;
        match side {
            Side::Left => gids.first(),
            Side::Right => gids.last(),
        }
        .copied()
    }
}

fn snap_zone(value: &mut Scaled, snap_value: Scaled, fuzz: Scaled) {
    let difference = *value - snap_value;
    if difference <= fuzz && difference >= -fuzz {
        *value = snap_value;
    }
}

impl FontState {
    pub(crate) fn layout_engine(&self, f: FontId) -> Option<&FontEngineHandle> {
        if self.font_area[f] == OTGR_FONT_FLAG {
            self.font_layout_engine[f].as_deref()
        } else {
            None
        }
    }

    pub(crate) fn shared_layout_engine(&self, f: FontId) -> Option<Rc<FontEngineHandle>> {
        if self.font_area[f] == OTGR_FONT_FLAG {
            self.font_layout_engine[f].clone()
        } else {
            None
        }
    }

    pub(super) fn require_ot_engine(
        &self,
        f: FontId,
        msg: &'static str,
    ) -> Result<&FontEngineHandle, Abort> {
        self.layout_engine(f).ok_or(Abort::Internal(msg))
    }

    pub fn measure_native_node(
        &self,
        mem: &mut MemState,
        w: NodePtr<NativeWordNode>,
        use_glyph_metrics: bool,
    ) -> Result<(), Abort> {
        let text = mem.entries(w).to_vec();
        let f = mem[w].font;
        let engine = self.require_ot_engine(f, "bad native font flag in `measure_native_node`")?;

        let word = engine.shape_word(text);
        let (height, depth) = word
            .ink
            .filter(|_| use_glyph_metrics)
            .unwrap_or_else(|| (self.native_height(f), self.native_depth(f)));

        let old_handle = mem[w].glyph_info;
        if old_handle != 0 {
            mem.glyph_blobs.release(old_handle);
        }
        let glyph_count = word.glyphs.gids.len() as u16;
        let handle = if glyph_count == 0 {
            0
        } else {
            mem.glyph_blobs.insert(word.glyphs)
        };
        let node = &mut mem[w];
        node.width = word.width;
        node.glyph_count = glyph_count;
        node.height = height;
        node.depth = depth;
        node.glyph_info = handle;
        Ok(())
    }

    pub fn get_native_italic_correction(
        &self,
        mem: &MemState,
        w: NodePtr<NativeWordNode>,
    ) -> Scaled {
        let f = mem[w].font;
        let n = mem[w].glyph_count as usize;
        if n > 0 {
            let last_glyph = mem.glyph_blobs.get(mem[w].glyph_info).gids[n - 1];
            if let Some(engine) = self.layout_engine(f) {
                return d2fix(f64::from(engine.glyph_ital_corr(u32::from(last_glyph))))
                    + self.font_letter_space[f];
            }
        }
        Scaled::ZERO
    }

    pub fn get_native_glyph_italic_correction(
        &self,
        mem: &MemState,
        w: NodePtr<GlyphNode>,
    ) -> Scaled {
        let glyph = mem[w];
        match self.layout_engine(glyph.font) {
            Some(engine) => d2fix(f64::from(engine.glyph_ital_corr(u32::from(glyph.glyph)))),
            None => Scaled::ZERO,
        }
    }

    pub fn measure_native_glyph(
        &self,
        mem: &mut MemState,
        w: NodePtr<GlyphNode>,
        use_glyph_metrics: bool,
    ) -> Result<(), Abort> {
        let gid = u32::from(mem[w].glyph);
        let f = mem[w].font;
        let engine = self.require_ot_engine(f, "bad native font flag in `measure_native_glyph`")?;
        let width = d2fix(f64::from(engine.font().glyph_width(gid)));
        let (height, depth) = if use_glyph_metrics {
            let (ht, dp) = engine.glyph_height_depth(gid);
            (d2fix(f64::from(ht)), d2fix(f64::from(dp)))
        } else {
            (self.native_height(f), self.native_depth(f))
        };
        let glyph = &mut mem[w];
        glyph.width = width;
        glyph.height = height;
        glyph.depth = depth;
        Ok(())
    }

    pub fn get_native_char_height_depth(
        &self,
        font: FontId,
        ch: i32,
    ) -> Result<(Scaled, Scaled), Abort> {
        let engine = self.require_ot_engine(
            font,
            "bad native font flag in `get_native_char_height_depth`",
        )?;
        let gid = engine.map_char_to_glyph(ch as u32);
        let (ht, dp) = engine.glyph_height_depth(gid);
        let mut height = d2fix(f64::from(ht));
        let mut depth = d2fix(f64::from(dp));

        // Snap to the baseline, x-height (param 5) and cap height (param 8) when
        // within 4% of the quad (param 6).
        let param = |k: i32| self.param(font, k);
        let fuzz = param(6) / 25;
        snap_zone(&mut depth, Scaled::ZERO, fuzz);
        snap_zone(&mut height, Scaled::ZERO, fuzz);
        snap_zone(&mut height, param(5), fuzz);
        snap_zone(&mut height, param(8), fuzz);
        Ok((height, depth))
    }

    pub fn native_char_height(&self, f: FontId, c: i32) -> Result<Scaled, Abort> {
        Ok(self.get_native_char_height_depth(f, c)?.0)
    }

    pub fn native_char_depth(&self, f: FontId, c: i32) -> Result<Scaled, Abort> {
        Ok(self.get_native_char_height_depth(f, c)?.1)
    }

    pub fn get_native_char_sidebearings(
        &self,
        font: FontId,
        ch: i32,
    ) -> Result<(Scaled, Scaled), Abort> {
        let engine = self.require_ot_engine(
            font,
            "bad native font flag in `get_native_char_side_bearings`",
        )?;
        let gid = engine.map_char_to_glyph(ch as u32);
        let (l, r) = engine.glyph_sidebearings(gid);
        Ok((d2fix(f64::from(l)), d2fix(f64::from(r))))
    }

    /// Glyph bound `edge` of glyph `gid`: 1 left, 2 top, 3 right, 4 bottom.
    pub fn get_glyph_bounds(&self, font: FontId, edge: i32, gid: i32) -> Result<Scaled, Abort> {
        let engine = self.require_ot_engine(font, "bad native font flag in `get_glyph_bounds`")?;
        let (a, b) = if edge & 1 != 0 {
            engine.glyph_sidebearings(gid as u32)
        } else {
            engine.glyph_height_depth(gid as u32)
        };
        Ok(d2fix(f64::from(if edge <= 2 { a } else { b })))
    }

    pub fn native_char_italic_correction(&self, f: FontId, c: i32) -> Result<Scaled, Abort> {
        let (_, rsb) = self.get_native_char_sidebearings(f, c)?;
        let letter_space = self.font_letter_space[f];
        Ok(if rsb < Scaled::ZERO {
            letter_space - rsb
        } else {
            letter_space
        })
    }

    pub fn native_char_width(&self, f: FontId, c: i32) -> Result<Scaled, Abort> {
        let engine = self.require_ot_engine(f, "bad native font flag in `get_native_char_wd`")?;
        let gid = engine.map_char_to_glyph(c as u32);
        Ok(d2fix(f64::from(engine.glyph_width(gid))))
    }

    pub fn map_char_to_glyph(&self, font: FontId, ch: i32) -> Result<i32, Abort> {
        if ch > 0x10ffff || (0xd800..=0xdfff).contains(&ch) {
            return Ok(0);
        }
        let engine = self.require_ot_engine(font, "bad native font flag in `map_char_to_glyph`")?;
        Ok(engine.map_char_to_glyph(ch as u32) as i32)
    }

    pub fn map_glyph_to_index(&self, font: FontId, name: &[u8]) -> Result<i32, Abort> {
        let engine =
            self.require_ot_engine(font, "bad native font flag in `map_glyph_to_index`")?;
        Ok(engine.map_glyph_to_index(name) as i32)
    }

    pub fn get_font_char_range(&self, font: FontId, first: i32) -> Result<i32, Abort> {
        let engine =
            self.require_ot_engine(font, "bad native font flag in `get_font_char_range'`")?;
        Ok(engine.font_char_range(first != 0) as i32)
    }

    pub(crate) fn release_linebreak_state(&mut self) {
        self.brk_iter = None;
        self.brk_locale_str_num = StrNumber::NONE;
    }

    pub fn make_font_def(&self, f: FontId) -> Result<Vec<u8>, Abort> {
        let engine = self.require_ot_engine(f, "bad native font flag in `make_font_def`")?;
        let (name, index) = (engine.font().filename(), engine.font().index());

        let rgba = engine.rgb();
        let font_flags = self.font_flags[f];
        let mut flags: u16 = 0;
        if font_flags & FONT_FLAGS_VERTICAL != 0 {
            flags |= XDV_FLAG_VERTICAL;
        }
        let extend = engine.extend();
        let slant = engine.slant();
        let embolden = engine.embolden();
        let size = d2fix(f64::from(engine.font().point_size()));

        let colored = font_flags & FONT_FLAGS_COLORED != 0;
        if colored {
            flags |= XDV_FLAG_COLORED;
        }
        if extend != 1.0 {
            flags |= XDV_FLAG_EXTEND;
        }
        if slant != 0.0 {
            flags |= XDV_FLAG_SLANT;
        }
        if embolden != 0.0 {
            flags |= XDV_FLAG_EMBOLDEN;
        }

        let name_len = name.len() as u8;
        let mut def = Vec::with_capacity(4 + 2 + 1 + name_len as usize + 4 + 16);
        def.extend_from_slice(&(size.raw() as u32).to_be_bytes());
        def.extend_from_slice(&flags.to_be_bytes());
        def.push(name_len);
        def.extend_from_slice(&name[..name_len as usize]);
        def.extend_from_slice(&index.to_be_bytes());
        if colored {
            def.extend_from_slice(&rgba.to_be_bytes());
        }
        for (flag, v) in [
            (XDV_FLAG_EXTEND, extend),
            (XDV_FLAG_SLANT, slant),
            (XDV_FLAG_EMBOLDEN, embolden),
        ] {
            if flags & flag != 0 {
                def.extend_from_slice(&(d2fix(f64::from(v)).raw() as u32).to_be_bytes());
            }
        }

        Ok(def)
    }

    /// Re-shape native word `w` at its natural width, then spread the difference
    /// to its justified width over the interword spaces (or all glyphs if none).
    pub fn store_justified_native_glyphs(
        &self,
        mem: &mut MemState,
        w: NodePtr<NativeWordNode>,
    ) -> Result<(), Abort> {
        let f = mem[w].font;
        let saved_width = mem[w].width;
        self.measure_native_node(mem, w, false)?;

        let width = mem[w].width;
        if width == saved_width {
            return Ok(());
        }
        let just_amount = fix2d(saved_width - width);
        let glyph_count = mem[w].glyph_count as usize;
        let handle = mem[w].glyph_info;
        let glyphs = mem.glyph_blobs.get_mut(handle);

        let space_glyph = self.map_char_to_glyph(f, i32::from(b' '))?;
        let is_space = |gid: u16| i32::from(gid) == space_glyph;
        let space_count = glyphs.gids[..glyph_count]
            .iter()
            .filter(|&&g| is_space(g))
            .count() as i32;

        if space_count > 0 {
            let mut adjustment = 0.0f64;
            let mut space_index = 0i32;
            for i in 0..glyph_count {
                glyphs.locations[i].x = d2fix(fix2d(glyphs.locations[i].x) + adjustment);
                if is_space(glyphs.gids[i]) {
                    space_index += 1;
                    adjustment = just_amount * f64::from(space_index) / f64::from(space_count);
                }
            }
        } else {
            let locations = glyphs.locations[..glyph_count].iter_mut();
            for (i, loc) in locations.enumerate().skip(1) {
                loc.x = d2fix(fix2d(loc.x) + just_amount * i as f64 / (glyph_count - 1) as f64);
            }
        }

        mem[w].width = saved_width;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::path::Path;

    use texyon_bridge_core::{BridgeHost, CoreBridgeState, Held, MinimalDriver, SecuritySettings};
    use texyon_io_base::filesystem::FilesystemIo;
    use texyon_status_base::NoopStatusBackend;
    use texyon_xetex_layout::{EngineOptions, Font};

    use super::*;

    fn latin_modern() -> FontEngineHandle {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/assets");
        let mut hooks =
            MinimalDriver::new(FilesystemIo::new(&assets, false, false, HashSet::new()));
        let mut status = NoopStatusBackend::default();
        let mut io = CoreBridgeState::new(BridgeHost::new(
            Held::Borrowed(&mut hooks),
            Held::Borrowed(&mut status),
            SecuritySettings::default(),
        ));
        let font = Font::from_file("lmroman12-regular.otf", 0, 10 << 16, &mut io).unwrap();
        let options = EngineOptions {
            script: 0,
            language: None,
            features: Vec::new(),
            shapers: &[],
            rgb_value: 0,
            extend: 1.0,
            slant: 0.0,
            embolden: 0.0,
        };
        FontEngineHandle::new(LayoutEngine::new(font, options), Scaled::from_raw(1000))
    }

    #[test]
    fn a_kept_word_leaves_what_shaping_it_would() {
        let kept = latin_modern();
        let fresh = latin_modern();
        // The neutral text takes its direction from the word before it.
        let words = [
            "office",
            "\u{5d0}\u{5d1}",
            "office",
            "(1",
            "\u{5d0}\u{5d1}",
            "(1",
        ];
        let mut widths = Vec::new();
        for word in words {
            let text: Vec<u16> = word.encode_utf16().collect();
            let a = kept.shape_word(text.clone());
            fresh.words.borrow_mut().clear();
            let b = fresh.shape_word(text);
            assert!(a.glyphs == b.glyphs && a.ink == b.ink, "{word}");
            assert_eq!(a.width, b.width, "{word}");
            assert_eq!(kept.default_dir(), fresh.default_dir(), "after {word}");
            assert_eq!(kept.using_opentype(), fresh.using_opentype());
            widths.push(a.width);
        }
        assert_eq!(widths[0], widths[2]);
        assert!(kept.words.borrow().len() < words.len());
    }
}
