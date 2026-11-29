//! The engine's way out: the host, the files open through it and the terminal.
//!
//! Handles are raw `usize` values with 0 meaning invalid. Replay sources
//! answer first, everything else goes to the host.

use std::borrow::Cow;
use std::ffi::CStr;
use std::io::SeekFrom;

use texyon_bridge_core::{BridgeHost, CoreBridgeState, FoundAs, InputId, OutputId};
pub(crate) use texyon_bridge_core::{Diagnostic, FileFormat};
use texyon_io_base::InputHandle;

use crate::preview::replay::adapter::{ReplaySources, is_mem};
use crate::preview::session::FenceController;

/// Longest absolute input path kept, including C's terminating NUL.
const ABSPATH_CAPACITY: usize = 1024;

/// Not checkpointed: a restore keeps the host and its open handles.
pub(crate) struct EngineIo<'h> {
    bridge: CoreBridgeState<'h>,
    /// The terminal, or 0 before it is opened.
    pub(crate) terminal: usize,
    /// The preview's sources while one of its operations runs.
    pub(crate) replay: Option<ReplaySources>,
    /// The preview's fence capture while one of its operations runs.
    pub(crate) fences: Option<Box<FenceController>>,
}

fn input_id(handle: usize) -> InputId {
    InputId::from_raw(handle).expect("valid input handle")
}

fn output_id(handle: usize) -> OutputId {
    OutputId::from_raw(handle).expect("valid output handle")
}

/// `bytes` as bridge-core saw them through a C string: empty when they hold a NUL.
fn c_view(bytes: &[u8]) -> Cow<'_, str> {
    if bytes.contains(&0) {
        Cow::Borrowed("")
    } else {
        String::from_utf8_lossy(bytes)
    }
}

impl<'h> EngineIo<'h> {
    pub(crate) fn new(host: BridgeHost<'h>) -> Self {
        EngineIo {
            bridge: CoreBridgeState::new(host),
            terminal: 0,
            replay: None,
            fences: None,
        }
    }

    /// Runs `f`, a call into C code that does its I/O through bridge-core's C
    /// global state, with that state set to this engine's.
    pub(crate) fn with_c_io<R>(&mut self, f: impl FnOnce() -> R) -> R {
        let _global = self.bridge.enter_global_engine();
        f()
    }

    /// The bridge state, for Rust code outside the engine that does its own I/O.
    pub(crate) fn bridge(&mut self) -> &mut CoreBridgeState<'h> {
        &mut self.bridge
    }

    /// Opens input file `path`, or returns 0.
    pub(crate) fn input_open(&mut self, path: &[u8], format: FileFormat, is_gz: bool) -> usize {
        let path = String::from_utf8_lossy(path);
        if let Some(replay) = &mut self.replay {
            if let Some(handle) = replay.open_named(&path, format) {
                return handle;
            }
            replay.clear_last_path();
        }
        InputId::to_raw(self.bridge.input_open(&path, format, is_gz))
    }

    pub(crate) fn input_open_primary(&mut self) -> usize {
        if let Some(replay) = &mut self.replay {
            return replay.open_primary();
        }
        InputId::to_raw(self.bridge.input_open_primary())
    }

    pub(crate) fn last_input_found(&self) -> FoundAs {
        if self.replay.as_ref().is_some_and(ReplaySources::opened_last) {
            return FoundAs::Asked;
        }
        self.bridge.latest_input_found().clone()
    }

    pub(crate) fn last_input_abspath(&self) -> Vec<u8> {
        if let Some(path) = self
            .replay
            .as_ref()
            .and_then(|replay| replay.last_abspath(ABSPATH_CAPACITY - 1))
        {
            return path;
        }
        match self.bridge.latest_input_abspath() {
            Some(path) if path.len() < ABSPATH_CAPACITY => {
                let end = path.find('\0').unwrap_or(path.len());
                path.as_bytes()[..end].to_vec()
            }
            _ => Vec::new(),
        }
    }

    /// Opens the format file, which only the host serves, for the caller to read.
    pub(crate) fn open_format(&mut self, name: &str) -> Option<InputHandle> {
        let id = self.bridge.input_open(name, FileFormat::Format, false)?;
        Some(self.bridge.take_input(id))
    }

    /// Closes an input taken with [`Self::open_format`]. Returns `true` on a
    /// serious internal close error.
    pub(crate) fn close_format(&mut self, handle: InputHandle) -> bool {
        self.bridge.host().close_input(handle)
    }

    pub(crate) fn input_get_size(&mut self, handle: usize) -> usize {
        if let Some(size) = self
            .replay
            .as_mut()
            .and_then(|replay| replay.get_size(handle))
        {
            return size;
        }
        self.bridge.input_get_size(input_id(handle))
    }

    pub(crate) fn input_get_mtime(&mut self, handle: usize) -> libc::time_t {
        if is_mem(handle) {
            return 0;
        }
        self.bridge.input_get_mtime(input_id(handle)) as libc::time_t
    }

    /// Reads all of `id` and closes it. The flag is `true` on a serious internal close error.
    pub(crate) fn disk_read_whole(&mut self, id: InputId) -> (Vec<u8>, bool) {
        let bytes = self.bridge.input_read_to_end(id);
        (bytes, self.bridge.input_close(id))
    }

    #[must_use]
    pub(crate) fn input_read(&mut self, handle: usize, buf: &mut [u8]) -> bool {
        if let Some(value) = self
            .replay
            .as_mut()
            .and_then(|replay| replay.read(handle, buf))
        {
            return value >= 0;
        }
        self.bridge.input_read(input_id(handle), buf).is_ok()
    }

    pub(crate) fn input_seek(&mut self, handle: usize, offset: u64) -> usize {
        if let Some(position) = self
            .replay
            .as_mut()
            .and_then(|replay| replay.seek(handle, offset as libc::ssize_t, libc::SEEK_SET))
        {
            return position;
        }
        self.bridge
            .input_seek(input_id(handle), SeekFrom::Start(offset)) as usize
    }

    /// Returns `true` on a serious internal close error.
    #[must_use]
    pub(crate) fn input_close(&mut self, handle: usize) -> bool {
        if let Some(error) = self.replay.as_mut().and_then(|replay| replay.close(handle)) {
            return error;
        }
        InputId::from_raw(handle).is_some_and(|id| self.bridge.input_close(id))
    }

    /// Opens output file `path`, or returns 0.
    pub(crate) fn output_open(&mut self, path: &[u8], is_gz: bool) -> usize {
        let path = String::from_utf8_lossy(path);
        self.record_written(&path);
        OutputId::to_raw(self.bridge.output_open(&path, is_gz))
    }

    /// Writes `bytes` as the whole of output file `path`. Returns `false` on failure.
    pub(crate) fn publish_output(&mut self, path: &[u8], bytes: &[u8]) -> bool {
        let path = String::from_utf8_lossy(path);
        self.record_written(&path);
        let Some(id) = self.bridge.output_open(&path, false) else {
            return false;
        };
        let write_failed = self.bridge.output_write(id, bytes);
        let close_failed = self.bridge.output_close(id);
        !write_failed && !close_failed
    }

    pub(crate) fn directory_exists(&mut self, dir: &[u8]) -> bool {
        let dir = String::from_utf8_lossy(dir);
        self.replay
            .as_ref()
            .is_some_and(|replay| replay.holds_directory(&dir))
            || self.bridge.directory_exists(&dir)
    }

    fn record_written(&mut self, path: &str) {
        if let Some(replay) = &mut self.replay {
            replay.record_written(path);
        }
    }

    /// Opens the terminal, closing the one open before.
    pub(crate) fn reopen_terminal(&mut self) {
        self.output_close(self.terminal);
        self.terminal = OutputId::to_raw(self.bridge.output_open_stdout());
    }

    pub(crate) fn terminal_putc(&mut self, byte: u8) {
        self.output_putc(self.terminal, byte);
    }

    pub(crate) fn terminal_flush(&mut self) {
        self.output_flush(self.terminal);
    }

    pub(crate) fn output_putc(&mut self, handle: usize, byte: u8) {
        self.bridge.output_write(output_id(handle), &[byte]);
    }

    #[must_use]
    pub(crate) fn output_write(&mut self, handle: usize, data: &[u8]) -> bool {
        !self.bridge.output_write(output_id(handle), data)
    }

    pub(crate) fn output_flush(&mut self, handle: usize) {
        self.bridge.output_flush(output_id(handle));
    }

    /// Closes `handle`, returning `true` on an error.
    pub(crate) fn output_close(&mut self, handle: usize) -> bool {
        OutputId::from_raw(handle).is_some_and(|id| self.bridge.output_close(id))
    }

    pub(crate) fn diag_finish(&mut self, diag: Diagnostic) {
        self.bridge.finish_diagnostic(diag);
    }

    /// Issues `text` as a warning, empty when it holds a NUL.
    pub(crate) fn issue_warning(&mut self, text: &str) {
        self.bridge.issue_warning(&c_view(text.as_bytes()));
    }

    /// Issues `text` as an error, empty when it holds a NUL.
    pub(crate) fn issue_error(&mut self, text: &str) {
        self.bridge.issue_error(&c_view(text.as_bytes()));
    }

    pub(crate) fn shell_escape(&mut self, cmd: &[u16]) {
        match String::from_utf16(cmd) {
            Ok(cmd) => {
                self.bridge.shell_escape(&cmd);
            }
            Err(err) => self
                .bridge
                .issue_error(&format!("command was not valid UTF-16: {err}")),
        }
    }

    pub(crate) fn get_file_md5(&mut self, path: &[u8]) -> Option<[u8; 16]> {
        let mut digest = [0; 16];
        let failed = self.bridge.get_file_md5(&c_view(path), &mut digest);
        (!failed).then_some(digest)
    }
}

/// Appends `text`. A text with a NUL appends nothing.
pub(crate) fn diag_append(diag: &mut Diagnostic, text: &str) {
    if !text.contains('\0') {
        diag.append(text);
    }
}

pub(crate) fn strerror(errnum: i32) -> Vec<u8> {
    // SAFETY: strerror returns a NUL-terminated message, copied before any other call.
    unsafe { CStr::from_ptr(libc::strerror(errnum)) }
        .to_bytes()
        .to_vec()
}

/// Surfaces `message` as the run's abort message. A message with a NUL is dropped.
pub(crate) fn set_error_message(message: impl AsRef<[u8]>) {
    texyon_bridge_core::set_abort_message(message.as_ref());
}
