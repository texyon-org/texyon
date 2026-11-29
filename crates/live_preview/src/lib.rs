//! Document-level orchestration connecting the engine and renderer for realtime preview.

mod assembler;
mod diagnostics;
mod dispatch;
mod engine_driver;
mod pipeline;
mod processor;
mod publication;
mod raster_patch;
mod session;
mod sink;
mod source;
mod transcript;

#[cfg(feature = "native")]
mod native;
#[cfg(feature = "native")]
mod pack;
#[cfg(feature = "native")]
mod resources;

#[cfg(test)]
mod test_support;

pub use assembler::{
    AssembledDocument, DocumentAssembler, DocumentFragment, XdvAssemblyError, XdvFileType,
};
pub use diagnostics::{Diagnostic, Severity, from_engine as diagnostics_from_engine};
pub use dispatch::{Payload, handle};
pub use engine_driver::{
    EngineSupport, ResidentEngineError, ResidentEngineOutput, ResidentEngineSupport, ResidentXeTeX,
};
pub use pipeline::{PreviewPipeline, PreviewPipelineError};
pub use processor::{
    ForwardSearch, PreviewWorkerProcessor, PublishedFrame, ResidentPreviewError,
    ResidentPreviewProcessor, WorkerRun,
};
pub use publication::{
    ClientBelief, FrameHeader, FramePage, FramePatch, FrameSink, PageBelief, PreviewPublisher,
    PublicationError,
};
pub use session::{
    CompileOutput, PageInfo, PageOverlay, PreviewSession, RasterPage, RenderedPage, SessionConfig,
    SessionHost,
};
pub use sink::CollectingSink;
pub use source::{AcceptedSourceSnapshot, DocumentRoot, SourceError, SourceSet};
pub use texyon_preview_protocol::{
    FrameId, FramePhase, RequestSeq, SequenceExhausted, SourceRevision,
};

#[cfg(feature = "native")]
pub use native::{DiskSources, OpenRequest, ServeError, serve};
#[cfg(feature = "native")]
pub use pack::{BundleOpener, PackError, PackedBundle, SupportPack};
#[cfg(feature = "native")]
pub use resources::{BundleResourceProvider, FrozenBundle};
