//! Output files the engine holds itself: the transcript and the `\openout` streams.

use std::cell::RefCell;
use std::rc::Rc;

use crate::files::engine_io::EngineIo;

/// An output file being written.
///
/// Its bytes are shared with the checkpoints taken while it was open, each
/// keeping its own length, so restoring one cuts them back. Opening the name
/// again starts new bytes and leaves every checkpoint's prefix intact.
#[derive(Clone)]
pub(crate) struct OutputFile {
    name: Rc<[u8]>,
    bytes: Rc<RefCell<Vec<u8>>>,
    len: usize,
}

impl OutputFile {
    /// Opens `name` for writing: the host sees it created empty, as TeX truncates it.
    /// `None` when the host refuses it.
    pub(crate) fn create(io: &mut EngineIo<'_>, name: &[u8]) -> Option<Self> {
        io.publish_output(name, &[]).then(|| Self::new(name))
    }

    fn new(name: &[u8]) -> Self {
        OutputFile {
            name: name.into(),
            bytes: Rc::default(),
            len: 0,
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, byte: u8) {
        self.bytes.borrow_mut().push(byte);
        self.len += 1;
    }

    pub(crate) fn extend(&mut self, bytes: &[u8]) {
        self.bytes.borrow_mut().extend_from_slice(bytes);
        self.len += bytes.len();
    }

    /// Cuts the bytes back to this copy's length, after restoring a checkpoint.
    pub(crate) fn rewind(&self) {
        self.bytes.borrow_mut().truncate(self.len);
    }

    /// Hands the bytes so far to the host. Returns `false` on failure.
    pub(crate) fn publish(&self, io: &mut EngineIo<'_>) -> bool {
        io.publish_output(&self.name, &self.bytes.borrow())
    }
}

#[cfg(test)]
mod tests {
    use super::OutputFile;

    #[test]
    fn a_rewind_restores_the_prefix_of_the_checkpointed_copy() {
        let mut live = OutputFile::new(b"notes.out");
        for &byte in b"abc" {
            live.push(byte);
        }
        let checkpoint = live.clone();
        live.push(b'd');
        let mut reopened = OutputFile::new(b"notes.out");
        reopened.push(b'x');

        checkpoint.rewind();
        assert_eq!(*checkpoint.bytes.borrow(), *b"abc");
        assert_eq!(*reopened.bytes.borrow(), *b"x");
    }
}
