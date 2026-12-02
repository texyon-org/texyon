//! Rust-owned engine state.

use crate::base::random::Random;
use crate::build::extension::SourceSpecials;
use crate::build::hyphenation::HyphState;
use crate::build::main_control::{InterCharState, NativeBuffers};
use crate::files::engine_io::EngineIo;
use crate::fonts::FontState;
use crate::memory::mem::MemState;
use crate::preview::cancellation::CancellationState;
use crate::print::diagnostic::DiagnosticsState;
use crate::print::errors::ErrorState;
use crate::scanning::input::InputClusterState;
use crate::scanning::scan::ScannerState;
use crate::shipout::ShipoutState;
use crate::shipout::synctex::SynctexCtxt;
use crate::tables::eqtb::EqtbState;
use crate::tables::save::SaveStackState;
use crate::tables::string_pool::StringsState;

pub(crate) struct EngineState<'h> {
    pub config: ConfigState,
    pub cancellation: CancellationState,
    pub errors: ErrorState,
    pub random: Random,
    pub shipout: ShipoutState,
    pub scanner: ScannerState,
    pub save_stack: SaveStackState,
    pub eqtb: EqtbState,
    pub mem: MemState,
    pub input: InputClusterState,
    pub strings: StringsState,
    pub hyph: HyphState,
    pub fonts: FontState,
    pub src_specials: SourceSpecials,
    pub synctex: SynctexCtxt,
    pub interchar: InterCharState,
    /// Not checkpointed: dead between runs of the main loop.
    pub native_buffers: NativeBuffers,
    /// Not checkpointed: a restore keeps the operation's list.
    pub diagnostics: DiagnosticsState,
    pub io: EngineIo<'h>,
}

impl<'h> EngineState<'h> {
    pub(crate) fn new(io: EngineIo<'h>) -> Self {
        EngineState {
            config: ConfigState::default(),
            cancellation: CancellationState::default(),
            errors: ErrorState::default(),
            random: Random::default(),
            shipout: ShipoutState::default(),
            scanner: ScannerState::default(),
            save_stack: SaveStackState::default(),
            eqtb: EqtbState::default(),
            mem: MemState::default(),
            input: InputClusterState::default(),
            strings: StringsState::default(),
            hyph: HyphState::default(),
            fonts: FontState::default(),
            src_specials: SourceSpecials::default(),
            synctex: SynctexCtxt::default(),
            interchar: InterCharState::default(),
            native_buffers: NativeBuffers::default(),
            diagnostics: DiagnosticsState::default(),
            io,
        }
    }
}

/// A state whose host serves no files, for tests.
#[cfg(test)]
impl Default for EngineState<'static> {
    fn default() -> Self {
        use texyon_bridge_core::{BridgeHost, Held, MinimalDriver, SecuritySettings};
        use texyon_io_base::MemoryIo;
        use texyon_status_base::NoopStatusBackend;

        Self::new(EngineIo::new(BridgeHost::new(
            Held::Owned(Box::new(MinimalDriver::new(MemoryIo::new(false)))),
            Held::Owned(Box::new(NoopStatusBackend::default())),
            SecuritySettings::default(),
        )))
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EngineExecutionMode {
    #[default]
    Batch,
    Resident,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct ConfigState {
    pub file_line_error_style_p: i32,
    pub halt_on_error_p: i32,
    pub in_initex_mode: bool,
    pub synctex_enabled: i32,
    pub semantic_pagination_enabled: bool,
    pub shell_escape_enabled: bool,
    pub deterministic_mode: bool,
    pub execution_mode: EngineExecutionMode,
    pub max_print_line: i32,
    pub native_pgfmath: bool,
}
