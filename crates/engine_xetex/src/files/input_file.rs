//! Open input files: where their bytes come from and how they decode.

use std::ptr::NonNull;
use std::sync::Arc;

use texyon_bridge_core::{EOF, InputId};

use crate::ffi::teckit_icu::with_c_str;
use crate::files::engine_io::EngineIo;
use crate::preview::replay::adapter::{MemoryInputId, ReplaySources};

/// A fixed-width encoding the engine decodes itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Encoding {
    Utf8,
    Utf16Be,
    Utf16Le,
    /// Each byte is one character.
    Raw,
}

/// How an input's bytes become characters.
pub(crate) enum Decoder {
    Plain(Encoding),
    Icu(IcuConverter),
}

impl Decoder {
    fn plain(&self) -> Option<Encoding> {
        match self {
            Decoder::Plain(encoding) => Some(*encoding),
            Decoder::Icu(_) => None,
        }
    }
}

// ICU checks the incoming UErrorCode, so it must be zeroed before each call.
unsafe extern "C" {
    #[link_name = concat!("ucnv_open", env!("ICU_VERSION_SUFFIX"))]
    fn ucnv_open(converter_name: *const libc::c_char, err: *mut i32) -> *mut libc::c_void;
    #[link_name = concat!("ucnv_close", env!("ICU_VERSION_SUFFIX"))]
    fn ucnv_close(converter: *mut libc::c_void);
    #[link_name = concat!("ucnv_toAlgorithmic", env!("ICU_VERSION_SUFFIX"))]
    fn ucnv_toAlgorithmic(
        algorithmic_type: libc::c_int,
        cnv: *mut libc::c_void,
        target: *mut libc::c_char,
        target_capacity: i32,
        source: *const libc::c_char,
        source_length: i32,
        err: *mut i32,
    ) -> i32;
}

#[cfg(target_endian = "little")]
const UCNV_UTF32_NATIVE_ENDIAN: libc::c_int = 8;
#[cfg(target_endian = "big")]
const UCNV_UTF32_NATIVE_ENDIAN: libc::c_int = 7;

/// An open ICU converter, closed on drop.
pub(crate) struct IcuConverter(NonNull<libc::c_void>);

impl IcuConverter {
    /// Opens the converter called `name`, or returns ICU's error code.
    pub(crate) fn open(name: &[u8]) -> Result<Self, libc::c_int> {
        let mut err: i32 = 0;
        let cnv = with_c_str(name, |name| {
            // SAFETY: `name` is NUL-terminated and `err` is a valid out-parameter.
            unsafe { ucnv_open(name, &mut err) }
        });
        NonNull::new(cnv).map(IcuConverter).ok_or(err)
    }

    /// Converts `source` into native-endian UTF-32 in `target`, returning the
    /// bytes written and ICU's error code.
    pub(crate) fn decode(&mut self, target: &mut [u8], source: &[u8]) -> (i32, libc::c_int) {
        let mut err: i32 = 0;
        let capacity = i32::try_from(target.len()).unwrap_or(i32::MAX);
        let length = i32::try_from(source.len()).unwrap_or(i32::MAX);
        // SAFETY: the converter is open, both buffers are valid for the lengths
        // passed and `err` is a valid out-parameter.
        let len = unsafe {
            ucnv_toAlgorithmic(
                UCNV_UTF32_NATIVE_ENDIAN,
                self.0.as_ptr(),
                target.as_mut_ptr().cast(),
                capacity,
                source.as_ptr().cast(),
                length,
                &mut err,
            )
        };
        (len, err)
    }
}

impl Drop for IcuConverter {
    fn drop(&mut self) {
        // SAFETY: the converter was opened by `open` and is closed only here.
        unsafe { ucnv_close(self.0.as_ptr()) };
    }
}

/// An open input file: its whole contents and how they decode.
pub(crate) struct InputFile {
    pub(crate) decoder: Decoder,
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
            decoder: Decoder::Plain(Encoding::Raw),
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

    /// The fence checkpoint of a snapshot input decoded by the engine itself.
    pub(crate) fn checkpoint(&self) -> Option<InputFileCheckpoint> {
        Some(InputFileCheckpoint {
            id: self.replay?,
            encoding: self.decoder.plain()?,
            pending_lf: self.pending_lf,
            saved: self.saved,
        })
    }

    /// Reopens a checkpointed input at the position the sources were restored to.
    pub(crate) fn restore(replay: &mut ReplaySources, checkpoint: &InputFileCheckpoint) -> Self {
        let (bytes, pos) = replay.contents(checkpoint.id);
        InputFile {
            decoder: Decoder::Plain(checkpoint.encoding),
            pending_lf: checkpoint.pending_lf,
            saved: checkpoint.saved,
            ..Self::over(bytes, pos, Some(checkpoint.id), false)
        }
    }
}
