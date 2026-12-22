//! The direction of the parts of a native word.

use std::ops::Range;

use unicode_bidi::utf16::BidiInfo;
use unicode_bidi::{Direction, Level, get_base_direction};

/// A stretch of text that reads in one direction.
#[derive(Debug, PartialEq)]
pub(super) struct Run {
    pub(super) range: Range<usize>,
    pub(super) rtl: bool,
}

/// Every character below the Hebrew block is neutral or reads left to right.
const FIRST_RTL_UNIT: u16 = 0x590;

/// The runs of `text` in visual order. Text without a strong character reads
/// right to left if `default_rtl`.
pub(super) fn visual_runs(text: &[u16], default_rtl: bool) -> Vec<Run> {
    if !default_rtl && text.iter().all(|&unit| unit < FIRST_RTL_UNIT) {
        return vec![Run {
            range: 0..text.len(),
            rtl: false,
        }];
    }
    let is_neutral = get_base_direction(text) == Direction::Mixed;
    let level = (default_rtl && is_neutral).then(Level::rtl);
    let info = BidiInfo::new(text, level);
    info.paragraphs
        .iter()
        .flat_map(|para| {
            let (levels, runs) = info.visual_runs(para, para.range.clone());
            runs.into_iter().map(move |range| Run {
                rtl: levels[range.start].is_rtl(),
                range,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(text: &str, default_rtl: bool) -> Vec<(String, bool)> {
        let units: Vec<u16> = text.encode_utf16().collect();
        visual_runs(&units, default_rtl)
            .into_iter()
            .map(|run| (String::from_utf16_lossy(&units[run.range]), run.rtl))
            .collect()
    }

    fn expect(runs: &[(&str, bool)]) -> Vec<(String, bool)> {
        runs.iter().map(|&(s, rtl)| (s.to_owned(), rtl)).collect()
    }

    #[test]
    fn a_word_without_letters_takes_the_default_direction() {
        assert_eq!(runs("(!)", false), expect(&[("(!)", false)]));
        assert_eq!(runs("(!)", true), expect(&[("(!)", true)]));
        assert_eq!(
            runs("(12)", true),
            expect(&[(")", true), ("12", false), ("(", true)])
        );
    }

    #[test]
    fn letters_decide_the_direction_over_the_default() {
        assert_eq!(runs("ab!", true), expect(&[("ab!", false)]));
        assert_eq!(runs("אב!", false), expect(&[("אב!", true)]));
        assert_eq!(
            runs("אב cd", false),
            expect(&[("cd", false), ("אב ", true)])
        );
    }

    #[test]
    fn every_paragraph_of_a_word_is_kept() {
        assert_eq!(
            runs("אב\u{2029}cd", false),
            expect(&[("אב\u{2029}", true), ("cd", false)])
        );
    }
}
