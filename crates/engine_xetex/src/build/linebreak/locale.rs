//! Line breaking for `\XeTeXlinebreaklocale`.

use std::iter;

use icu_segmenter::LineSegmenter;
use icu_segmenter::options::{LineBreakOptions, LineBreakStrictness};
use texyon_xetex_layout::GraphiteBreaks;

use crate::base::params::{GluePar, IntPar};
use crate::base::units::{FontId, StrNumber};
use crate::memory::mem::ZERO_GLUE;
use crate::print::errors::Abort;
use crate::state::EngineState;

fn append_native_word(st: &mut EngineState, f: FontId, text: &[u16]) -> Result<(), Abort> {
    let w = st.mem.new_native_word_node(&st.eqtb, f, text.len())?;
    st.input.cur_list.tail_append(&mut st.mem, w);
    if !text.is_empty() {
        st.mem.entries_mut(w).copy_from_slice(text);
    }
    st.mem.set_native_metrics(&st.eqtb, &st.fonts, w)?;
    Ok(())
}

/// Where `text` can break under the rules for `locale`, its end included.
fn locale_breaks(locale: &[u8], text: &[u16]) -> Vec<usize> {
    let mut options = LineBreakOptions::default();
    // Japanese and Korean may break before small kana, as in ICU's own locale data.
    if locale.starts_with(b"ja") || locale.starts_with(b"ko") {
        options.strictness = Some(LineBreakStrictness::Normal);
    }
    LineSegmenter::new_dictionary(options)
        .segment_utf16(text)
        .filter(|&end| end > 0)
        .collect()
}

fn graphite_breaks(mut breaks: GraphiteBreaks<'_>) -> Vec<usize> {
    iter::from_fn(|| usize::try_from(breaks.next_break()).ok())
        .filter(|&end| end > 0)
        .collect()
}

pub(crate) fn do_locale_linebreaks(
    st: &mut EngineState,
    main_f: FontId,
    text: &[u16],
) -> Result<(), Abort> {
    let locale = StrNumber::from_raw(st.eqtb.int_par(IntPar::XetexLinebreakLocale));
    if locale == StrNumber::NONE || text.len() == 1 {
        return append_native_word(st, main_f, text);
    }

    let use_skip = st.eqtb.glue_par(GluePar::XetexLinebreakSkip) != ZERO_GLUE;
    let penalty = st.eqtb.int_par(IntPar::XetexLinebreakPenalty);
    let use_penalty = penalty != 0 || !use_skip;
    let locale_name = st.strings.texstring_bytes(locale);

    let engine = st.fonts.shared_layout_engine(main_f);
    let breaks = engine
        .as_deref()
        .filter(|_| locale_name == b"G")
        .and_then(|engine| engine.graphite_breaks(text))
        .map_or_else(|| locale_breaks(&locale_name, text), graphite_breaks);

    let mut start = 0;
    for end in breaks {
        if start != 0 {
            if use_penalty {
                let node = st.mem.new_penalty(penalty)?;
                st.input.cur_list.tail_append(&mut st.mem, node);
            }
            if use_skip {
                let node = st
                    .mem
                    .new_param_glue(&st.eqtb, GluePar::XetexLinebreakSkip)?;
                st.input.cur_list.tail_append(&mut st.mem, node);
            }
        }
        append_native_word(st, main_f, &text[start..end])?;
        start = end;
    }
    Ok(())
}
