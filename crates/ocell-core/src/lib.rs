//! Ocell's core model, protocol types and pure helpers.
//!
//! The engine crate owns indexing, git integration and ranking. This crate is
//! intentionally free of I/O, parsing and git dependencies so the protocol can
//! be bound from other hosts later.

pub mod model;
pub mod text;

pub use model::*;
pub use text::{estimate_tokens, split_terms, task_terms, truncate_lines};
