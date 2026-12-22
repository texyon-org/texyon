//! Open input files: where their bytes come from and how they decode.

use std::sync::Arc;

use texyon_bridge_core::{EOF, InputId};

use crate::files::engine_io::EngineIo;
use crate::preview::replay::adapter::{MemoryInputId, ReplaySources};

/// How an input's bytes become characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    Utf16Be,
    Utf16Le,
    /// Each byte is one character.
    Raw,
    /// Decoded a line at a time.
    Named(&'static encoding_rs::Encoding),
}

impl Encoding {
    /// The encoding with WHATWG label `name`.
    pub(crate) fn named(name: &[u8]) -> Option<Encoding> {
        let encoding = encoding_rs::Encoding::for_label_no_replacement(name)?;
        // WHATWG reads the Latin-1 and ASCII labels as windows-1252 too.
        if encoding == encoding_rs::WINDOWS_1252 && !name.ends_with(b"1252") {
            return Some(Encoding::Raw);
        }
        Some(Encoding::Named(encoding))
    }
}

/// An open input file: its whole contents and how they decode.
pub(crate) struct InputFile {
    pub(crate) encoding: Encoding,
    /// The last line ended at a CR, so a LF right after it belongs to that line.
    pub(crate) pending_lf: bool,
    /// A UTF-16 unit read past an unpaired high surrogate, returned next.
    pub(crate) saved: Option<i32>,
    bytes: Arc<[u8]>,
    pos: usize,
    /// Furthest position reached in `bytes`.
    reached: usize,
    /// The replay entry of a snapshot file, whose reads fences depend on.
    replay: Option<MemoryInputId>,
    /// The bridge reported a failure when the file was read and closed at open.
    close_failed: bool,
}

/// What a replay fence keeps of an open snapshot input.
#[derive(Clone, Debug)]
pub(crate) struct InputFileCheckpoint {
    pub(crate) id: MemoryInputId,
    encoding: Encoding,
    pending_lf: bool,
    saved: Option<i32>,
}

impl InputFile {
    /// The file behind a bridge or replay handle, `None` for the invalid handle.
    /// A bridge file is read whole and its handle closed.
    pub(crate) fn open(io: &mut EngineIo<'_>, handle: usize) -> Option<Self> {
        if let Some(id) = MemoryInputId::from_handle(handle) {
            let (bytes, pos) = io.replay.as_mut()?.contents(id);
            return Some(Self::over(bytes, pos, Some(id), false));
        }
        let (bytes, close_failed) = io.disk_read_whole(InputId::from_raw(handle)?);
        Some(Self::over(Arc::from(bytes), 0, None, close_failed))
    }

    fn over(
        bytes: Arc<[u8]>,
        pos: usize,
        replay: Option<MemoryInputId>,
        close_failed: bool,
    ) -> Self {
        InputFile {
            encoding: Encoding::Raw,
            pending_lf: false,
            saved: None,
            bytes,
            pos,
            reached: pos,
            replay,
            close_failed,
        }
    }

    /// The next byte, or `EOF`.
    #[inline]
    pub(crate) fn getc(&mut self) -> i32 {
        match self.bytes.get(self.pos) {
            Some(&byte) => {
                self.pos += 1;
                i32::from(byte)
            }
            None => EOF,
        }
    }

    /// Steps back over the byte the last [`Self::getc`] returned.
    pub(crate) fn unget(&mut self) {
        self.pos -= 1;
    }

    /// Goes back to the start of the file, as after a seek to 0.
    pub(crate) fn rewind(&mut self) {
        self.reached = self.reached.max(self.pos);
        self.pos = 0;
    }

    /// Hands the read position to the replay sources, so fences see what the
    /// engine has read. Bridge files need nothing.
    pub(crate) fn sync(&mut self, io: &mut EngineIo<'_>) {
        if let (Some(id), Some(replay)) = (self.replay, &mut io.replay) {
            self.reached = self.reached.max(self.pos);
            replay.sync(id, self.pos, self.reached);
        }
    }

    /// Closes the file. Returns `true` on a serious internal close error.
    pub(crate) fn close(mut self, io: &mut EngineIo<'_>) -> bool {
        self.sync(io);
        match (self.replay, &mut io.replay) {
            (Some(id), Some(replay)) => replay.close_memory(id),
            (Some(_), None) => true,
            (None, _) => self.close_failed,
        }
    }

    /// The fence checkpoint of a snapshot input.
    pub(crate) fn checkpoint(&self) -> Option<InputFileCheckpoint> {
        Some(InputFileCheckpoint {
            id: self.replay?,
            encoding: self.encoding,
            pending_lf: self.pending_lf,
            saved: self.saved,
        })
    }

    /// Reopens a checkpointed input at the position the sources were restored to.
    pub(crate) fn restore(replay: &mut ReplaySources, checkpoint: &InputFileCheckpoint) -> Self {
        let (bytes, pos) = replay.contents(checkpoint.id);
        InputFile {
            encoding: checkpoint.encoding,
            pending_lf: checkpoint.pending_lf,
            saved: checkpoint.saved,
            ..Self::over(bytes, pos, Some(checkpoint.id), false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Encoding;

    #[test]
    fn latin_1_labels_are_bytes_but_windows_1252_is_not() {
        for name in ["ISO-8859-1", "latin1", "us-ascii"] {
            assert_eq!(Encoding::named(name.as_bytes()), Some(Encoding::Raw));
        }
        assert_eq!(
            Encoding::named(b"cp1252"),
            Some(Encoding::Named(encoding_rs::WINDOWS_1252))
        );
        assert_eq!(Encoding::named(b"iso-2022-kr"), None);
    }
}
