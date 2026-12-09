//! Tagged byte handles for immutable in-memory TeX sources.

use std::collections::BTreeSet;
use std::mem;
use std::path::Path;
use std::sync::Arc;

use super::source::{ResolvedSource, SourceIdentity, SourcePath, SourceSnapshot};
use crate::files::engine_io::FileFormat;

const MEM_TAG: usize = 1usize << (usize::BITS - 1);
const INDEX_MASK: usize = !MEM_TAG;

/// The snapshot a preview operation reads, with the inputs it has opened.
pub(crate) struct ReplaySources {
    snapshot: SourceSnapshot,
    inputs: Vec<MemoryInput>,
    last_path: Option<SourcePath>,
    written: BTreeSet<SourcePath>,
    /// Cumulative source bytes observed by the byte channels. Unlike the token
    /// clock, this stays still while TeX expands already-read tokens.
    observed: usize,
    /// Counts every change to which inputs are open or where they stand.
    moves: u64,
}

/// One byte channel. Fences capture the whole table by cloning it.
#[derive(Clone)]
pub(crate) struct MemoryInput {
    pub(crate) path: SourcePath,
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) identity: SourceIdentity,
    pub(crate) position: usize,
    /// Furthest position ever reached by reading or seeking. Bytes below it
    /// are consumed facts.
    pub(crate) seen: usize,
    pub(crate) closed: bool,
}

/// A snapshot input opened through the sources.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MemoryInputId(usize);

impl MemoryInputId {
    /// The memory input behind `handle`, if it is one.
    pub(crate) fn from_handle(handle: usize) -> Option<Self> {
        is_mem(handle).then(|| Self(index(handle)))
    }

    fn handle(self) -> usize {
        MEM_TAG | (self.0 + 1)
    }
}

pub(crate) fn is_mem(handle: usize) -> bool {
    handle & MEM_TAG != 0
}

pub(crate) fn checkpoint_input_is_open(checkpoints: &[MemoryInput], id: MemoryInputId) -> bool {
    checkpoints
        .get(id.0)
        .is_some_and(|checkpoint| !checkpoint.closed)
}

impl ReplaySources {
    /// Serves `snapshot`. `written` lists the files the engine has written so
    /// far and grows with any it writes.
    pub(crate) fn new(snapshot: SourceSnapshot, written: BTreeSet<SourcePath>) -> Self {
        ReplaySources {
            snapshot,
            inputs: Vec::new(),
            last_path: None,
            written,
            observed: 0,
            moves: 0,
        }
    }

    /// The files the engine has written, once the operation is over.
    pub(crate) fn into_written(self) -> BTreeSet<SourcePath> {
        self.written
    }

    pub(crate) fn snapshot(&self) -> &SourceSnapshot {
        &self.snapshot
    }

    /// Note a file the engine opened for writing, so later reads get its output and not a disk copy.
    pub(crate) fn record_written(&mut self, path: &str) {
        if let Some(path) = self.snapshot.source_path(Path::new(path)) {
            self.written.insert(path);
        }
    }

    pub(crate) fn checkpoint_inputs(&self) -> Vec<MemoryInput> {
        self.inputs.clone()
    }

    /// Reopens the inputs a fence captured. Only into sources that have opened nothing yet.
    pub(crate) fn restore_inputs(&mut self, checkpoints: &[MemoryInput]) -> bool {
        if !self.inputs.is_empty() {
            return false;
        }
        let mut restored = Vec::with_capacity(checkpoints.len());
        for checkpoint in checkpoints {
            let Some((bytes, identity)) = self.snapshot.replay_entry(&checkpoint.path) else {
                return false;
            };
            if checkpoint.position > bytes.len() {
                return false;
            }
            restored.push(MemoryInput {
                path: checkpoint.path.clone(),
                bytes,
                identity,
                position: checkpoint.position,
                seen: checkpoint.seen,
                closed: checkpoint.closed,
            });
        }
        self.inputs = restored;
        self.moves += 1;
        self.observed = checkpoints
            .iter()
            .fold(0usize, |total, input| total.saturating_add(input.seen));
        true
    }

    pub(crate) fn observed_bytes(&self) -> usize {
        self.observed
    }

    /// Changes whenever an input opens, closes or moves, so a caller can skip
    /// rereading positions that cannot have changed.
    pub(crate) fn moves(&self) -> u64 {
        self.moves
    }

    pub(crate) fn open_primary(&mut self) -> usize {
        let primary = self.snapshot.primary_entry();
        self.open(primary)
    }

    pub(crate) fn open_named(&mut self, path: &str, format: FileFormat) -> Option<usize> {
        let requested = Path::new(path);
        let resolved = match self.snapshot.resolve_entry(requested) {
            Some(resolved) => resolved,
            None => {
                if format != FileFormat::Tex {
                    return None;
                }
                let written = self
                    .snapshot
                    .source_path(requested)
                    .is_some_and(|path| self.written.contains(&path));
                if written {
                    return None;
                }
                self.snapshot.resolve_replay_entry(requested)?
            }
        };
        Some(self.open(resolved))
    }

    pub(crate) fn holds_directory(&self, dir: &str) -> bool {
        self.snapshot.holds_directory(dir)
    }

    pub(crate) fn clear_last_path(&mut self) {
        self.last_path = None;
    }

    /// Whether the sources opened the last input, which they do only under the exact requested name.
    pub(crate) fn opened_last(&self) -> bool {
        self.last_path.is_some()
    }

    pub(crate) fn last_abspath(&self, max_len: usize) -> Option<Vec<u8>> {
        let path = self.snapshot.absolute_path(self.last_path.as_ref()?);
        let bytes = path.to_string_lossy();
        Some(bytes.as_bytes()[..bytes.len().min(max_len)].to_vec())
    }

    /// The whole file behind `id` and the position its reader stands at.
    pub(crate) fn contents(&mut self, id: MemoryInputId) -> (Arc<[u8]>, usize) {
        let input = self.open_input(id.handle());
        (input.bytes.clone(), input.position)
    }

    /// Moves `id`'s reader to `position` and records that the engine has looked at
    /// every byte below `reached`.
    pub(crate) fn sync(&mut self, id: MemoryInputId, position: usize, reached: usize) {
        self.open_input(id.handle()).position = position;
        self.observe_through(id.handle(), reached);
    }

    /// Closes `id`, returning whether it was already closed.
    pub(crate) fn close_memory(&mut self, id: MemoryInputId) -> bool {
        self.close(id.handle()).unwrap_or(true)
    }

    pub(crate) fn open_position(&self, path: &SourcePath) -> Option<usize> {
        self.inputs
            .iter()
            .rev()
            .find(|input| !input.closed && input.path == *path)
            .map(|input| input.position)
    }

    /// Answer a size query without recording a dependency, since the cursor does
    /// not move. A document that typesets such a size keeps a stale value until
    /// the next full compile.
    pub(crate) fn get_size(&mut self, handle: usize) -> Option<usize> {
        is_mem(handle).then(|| self.open_input(handle).bytes.len())
    }

    pub(crate) fn read(&mut self, handle: usize, data: &mut [u8]) -> Option<libc::ssize_t> {
        if !is_mem(handle) {
            return None;
        }
        let len = data.len();
        let input = self.open_input(handle);
        let available = input.bytes.len().saturating_sub(input.position);
        let copied = len.min(available);
        data[..copied].copy_from_slice(&input.bytes[input.position..input.position + copied]);
        input.position += copied;
        let position = input.position;
        self.observe_through(handle, position);
        Some(if copied == len {
            len as libc::ssize_t
        } else {
            -1
        })
    }

    pub(crate) fn seek(
        &mut self,
        handle: usize,
        offset: libc::ssize_t,
        whence: libc::c_int,
    ) -> Option<usize> {
        if !is_mem(handle) {
            return None;
        }
        let input = self.open_input(handle);
        let base = match whence {
            libc::SEEK_SET => 0i128,
            libc::SEEK_CUR => input.position as i128,
            libc::SEEK_END => input.bytes.len() as i128,
            _ => return Some(0),
        };
        let target = base + offset as i128;
        if !(0..=input.bytes.len() as i128).contains(&target) {
            // The engine learned the file's extent, so hold the fence to all of it.
            let end = input.bytes.len();
            self.observe_through(handle, end);
            return Some(0);
        }
        input.position = target as usize;
        self.observe_through(handle, target as usize);
        Some(target as usize)
    }

    /// Returns whether the channel was already closed.
    pub(crate) fn close(&mut self, handle: usize) -> Option<bool> {
        if !is_mem(handle) {
            return None;
        }
        self.moves += 1;
        Some(mem::replace(&mut self.inputs[index(handle)].closed, true))
    }

    fn observe_through(&mut self, handle: usize, position: usize) {
        self.moves += 1;
        let input = &mut self.inputs[index(handle)];
        let newly_observed = position.saturating_sub(input.seen);
        input.seen = input.seen.max(position);
        self.observed = self.observed.saturating_add(newly_observed);
    }

    fn open(&mut self, (path, bytes, identity): ResolvedSource) -> usize {
        self.moves += 1;
        self.inputs.push(MemoryInput {
            path: path.clone(),
            bytes,
            identity,
            position: 0,
            seen: 0,
            closed: false,
        });
        self.last_path = Some(path);
        MEM_TAG | self.inputs.len()
    }

    fn open_input(&mut self, handle: usize) -> &mut MemoryInput {
        let input = &mut self.inputs[index(handle)];
        assert!(!input.closed, "use of closed memory input");
        input
    }
}

fn index(handle: usize) -> usize {
    let raw = handle & INDEX_MASK;
    assert!(raw > 0, "zero memory input index");
    raw - 1
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn snapshot() -> SourceSnapshot {
        SourceSnapshot::new(
            PathBuf::from("/workspace"),
            PathBuf::from("main.tex"),
            vec![
                (PathBuf::from("main.tex"), Arc::from(&b"abc"[..])),
                (PathBuf::from("child.tex"), Arc::from(&b"xyz"[..])),
            ],
        )
        .unwrap()
    }

    fn sources() -> ReplaySources {
        ReplaySources::new(snapshot(), BTreeSet::new())
    }

    fn byte(sources: &mut ReplaySources, handle: usize) -> Option<u8> {
        let mut buf = [0u8; 1];
        (sources.read(handle, &mut buf) == Some(1)).then_some(buf[0])
    }

    #[test]
    fn tagged_inputs_match_seek_and_exact_read_semantics() {
        let mut sources = sources();
        let handle = sources.open_primary();
        assert!(is_mem(handle));
        assert_eq!(sources.get_size(handle), Some(3));
        assert_eq!(byte(&mut sources, handle), Some(b'a'));
        assert_eq!(sources.seek(handle, 1, libc::SEEK_SET), Some(1));
        let mut buf = [0u8; 2];
        assert_eq!(sources.read(handle, &mut buf), Some(2));
        assert_eq!(&buf, b"bc");
        assert_eq!(byte(&mut sources, handle), None);
        assert_eq!(sources.close(handle), Some(false));
    }

    #[test]
    fn primary_and_child_are_memory_backed_from_the_first_open() {
        let mut sources = sources();
        let primary = sources.open_primary();
        let child = sources.open_named("child", FileFormat::Tex).unwrap();
        assert!(is_mem(primary));
        assert!(is_mem(child));
        assert_eq!(byte(&mut sources, primary), Some(b'a'));
        assert_eq!(byte(&mut sources, child), Some(b'x'));
    }

    #[test]
    fn checkpoint_recreates_handle_order_and_cursor() {
        let checkpoints = {
            let mut sources = sources();
            let primary = sources.open_primary();
            let child = sources.open_named("child", FileFormat::Tex).unwrap();
            assert_eq!(byte(&mut sources, primary), Some(b'a'));
            assert_eq!(byte(&mut sources, child), Some(b'x'));
            assert_eq!(byte(&mut sources, child), Some(b'y'));
            sources.checkpoint_inputs()
        };

        let mut sources = sources();
        assert!(sources.restore_inputs(&checkpoints));
        assert_eq!(byte(&mut sources, MEM_TAG | 1), Some(b'b'));
        assert_eq!(byte(&mut sources, MEM_TAG | 2), Some(b'z'));
    }

    #[test]
    fn observed_byte_clock_advances_only_for_new_source_bytes() {
        let mut sources = sources();
        let primary = sources.open_primary();
        assert_eq!(sources.observed_bytes(), 0);
        assert_eq!(byte(&mut sources, primary), Some(b'a'));
        assert_eq!(sources.observed_bytes(), 1);
        assert_eq!(sources.seek(primary, 0, libc::SEEK_SET), Some(0));
        assert_eq!(byte(&mut sources, primary), Some(b'a'));
        assert_eq!(sources.observed_bytes(), 1);
        let child = sources.open_named("child", FileFormat::Tex).unwrap();
        let mut buf = [0u8; 2];
        assert_eq!(sources.read(child, &mut buf), Some(2));
        assert_eq!(sources.observed_bytes(), 3);

        let checkpoints = sources.checkpoint_inputs();
        let mut restored = self::sources();
        assert!(restored.restore_inputs(&checkpoints));
        assert_eq!(restored.observed_bytes(), 3);
    }
}
