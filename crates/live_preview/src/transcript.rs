//! The TeX transcript as the host last received it.

use texyon_preview_protocol::session::ListPatch;

/// Compared in chunks first, since equal slices compare at memcmp speed.
const CHUNK: usize = 4096;

/// The transcript the host holds, as lines split at `\n`.
#[derive(Debug, Default)]
pub(crate) struct SentTranscript {
    /// `None` before the first patch.
    sent: Option<Sent>,
}

#[derive(Debug)]
struct Sent {
    bytes: Vec<u8>,
    /// Where each line of `bytes` starts. The first is always zero.
    line_starts: Vec<usize>,
}

impl SentTranscript {
    /// `current` as a patch on the lines last sent, which it then becomes.
    pub(crate) fn patch(&mut self, current: &[u8]) -> ListPatch<String> {
        let Some(sent) = &mut self.sent else {
            self.sent = Some(Sent {
                bytes: current.to_vec(),
                line_starts: line_starts(current, 0).collect(),
            });
            return ListPatch {
                keep: 0,
                append: lines(current),
            };
        };
        if sent.bytes == current {
            return ListPatch {
                keep: sent.line_starts.len(),
                append: Vec::new(),
            };
        }

        let common = common_prefix(&sent.bytes, current);
        // A line is unchanged when its newline comes before the first difference.
        let keep = sent.line_starts.partition_point(|&start| start <= common) - 1;
        let start = sent.line_starts[keep];
        sent.line_starts.truncate(keep);
        sent.line_starts
            .extend(line_starts(&current[start..], start));
        sent.bytes.truncate(common);
        sent.bytes.extend_from_slice(&current[common..]);
        ListPatch {
            keep,
            append: lines(&current[start..]),
        }
    }

    /// The transcript last sent.
    pub(crate) fn bytes(&self) -> &[u8] {
        self.sent.as_ref().map_or(&[], |sent| &sent.bytes)
    }
}

/// Where each line of `text` starts, offset by `base`.
fn line_starts(text: &[u8], base: usize) -> impl Iterator<Item = usize> {
    std::iter::once(base).chain(
        text.iter()
            .enumerate()
            .filter(|&(_, &byte)| byte == b'\n')
            .map(move |(at, _)| base + at + 1),
    )
}

fn lines(text: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(text)
        .split('\n')
        .map(str::to_owned)
        .collect()
}

/// How many leading bytes `a` and `b` share.
fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    let len = a.len().min(b.len());
    let mut at = 0;
    while at + CHUNK <= len && a[at..at + CHUNK] == b[at..at + CHUNK] {
        at += CHUNK;
    }
    at + a[at..len]
        .iter()
        .zip(&b[at..len])
        .take_while(|(x, y)| x == y)
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Apply `patch` to `held` the way a host does.
    fn apply(held: &mut Vec<String>, patch: ListPatch<String>) {
        assert!(patch.keep <= held.len());
        held.truncate(patch.keep);
        held.extend(patch.append);
    }

    fn split(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_owned).collect()
    }

    #[test]
    fn the_first_patch_sends_every_line() {
        let mut sent = SentTranscript::default();
        assert_eq!(
            sent.patch(b"a\nb\n"),
            ListPatch {
                keep: 0,
                append: split("a\nb\n")
            }
        );
    }

    #[test]
    fn only_lines_from_the_first_difference_are_sent() {
        let mut sent = SentTranscript::default();
        sent.patch(b"one\ntwo\nthree\n");
        assert_eq!(
            sent.patch(b"one\ntwo\nTHREE\nfour\n"),
            ListPatch {
                keep: 2,
                append: split("THREE\nfour\n")
            }
        );
        assert_eq!(
            sent.patch(b"one\ntwo\nTHREE\nfour\n"),
            ListPatch {
                keep: 5,
                append: vec![]
            }
        );
        assert_eq!(
            sent.patch(b"one\nt"),
            ListPatch {
                keep: 1,
                append: split("t")
            }
        );
    }

    #[test]
    fn patches_rebuild_every_transcript_exactly() {
        let texts = [
            "",
            "a",
            "a\n",
            "a\nb",
            "a\nbc\n\n",
            "a\nbc\nd\u{e9}\n",
            "x\nbc\n",
            "",
            "\n\n\n",
            "\n\nz",
        ];
        let mut sent = SentTranscript::default();
        let mut held = Vec::new();
        for text in texts {
            apply(&mut held, sent.patch(text.as_bytes()));
            assert_eq!(held, split(text), "after {text:?}");
            assert_eq!(sent.bytes(), text.as_bytes());
        }
    }

    #[test]
    fn a_long_common_prefix_is_found_across_chunks() {
        let mut long = vec![b'x'; CHUNK * 3 + 17];
        let other = long.clone();
        long.push(b'a');
        assert_eq!(common_prefix(&long, &other), CHUNK * 3 + 17);
        long[CHUNK + 5] = b'y';
        assert_eq!(common_prefix(&long, &other), CHUNK + 5);
    }
}
