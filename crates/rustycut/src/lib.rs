//! The shared video editing library of RustyCut.
//!
//! Without the `native` feature it contains the project model, all edits, the preview maths and
//! the collaboration client, and compiles to WebAssembly. With it, it also reads media, renders,
//! analyses footage and talks to AI agents. It has no user interface and works headless.

pub mod arrange;
pub mod cameras;
pub mod command;
pub mod draw;
pub mod evaluate;
pub mod facecam;
pub mod facecam_sync;
pub mod look;
pub mod lut;
pub mod model;
pub mod replica;
pub mod scopes;
pub mod skills;
pub mod svg;
pub mod templates;
pub mod versions;

#[cfg(feature = "native")]
pub mod analysis;
#[cfg(feature = "native")]
pub mod assistant;
#[cfg(feature = "native")]
mod changes;
#[cfg(feature = "native")]
pub mod clip_tools;
#[cfg(feature = "compare")]
pub mod compare;
#[cfg(feature = "native")]
mod document;
#[cfg(feature = "native")]
mod facecam_finder;
#[cfg(feature = "native")]
mod facecam_tools;
#[cfg(feature = "native")]
pub mod folder;
#[cfg(feature = "native")]
pub mod git;
#[cfg(feature = "native")]
mod gpu;
#[cfg(feature = "native")]
mod hdr;
#[cfg(feature = "native")]
pub mod hide;
#[cfg(feature = "native")]
mod highlights;
#[cfg(feature = "native")]
pub mod job;
#[cfg(feature = "native")]
pub mod llm;
#[cfg(feature = "native")]
pub mod mcp;
#[cfg(feature = "native")]
pub mod media;
#[cfg(feature = "native")]
mod merge;
#[cfg(feature = "native")]
mod net;
#[cfg(feature = "native")]
pub mod publish;
#[cfg(feature = "native")]
mod reframe;
#[cfg(feature = "native")]
pub mod render;
#[cfg(feature = "native")]
pub mod setup;
#[cfg(feature = "native")]
pub mod smart;
#[cfg(feature = "native")]
mod speaker;
#[cfg(feature = "native")]
mod stretch;
#[cfg(feature = "native")]
mod sync;
#[cfg(feature = "native")]
mod track;
#[cfg(feature = "native")]
pub mod transcribe;
#[cfg(feature = "native")]
pub mod workspace;

pub use command::{Command, EditError};
pub use model::*;
pub use replica::Replica;
