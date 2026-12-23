//! The shared video editing library of RustyCut.
//!
//! It has no user interface and compiles to WebAssembly.

pub mod command;
pub mod model;

pub use command::{Command, EditError};
pub use model::*;
