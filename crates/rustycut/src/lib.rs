//! The shared video editing library of RustyCut.
//!
//! It has no user interface and compiles to WebAssembly.

pub mod command;
pub mod evaluate;
pub mod model;
pub mod replica;
pub mod svg;

pub use command::{Command, EditError};
pub use model::*;
pub use replica::Replica;
