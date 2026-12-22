//! Alain's core model, protocol types and pure helpers.
//!
//! The engine crate owns indexing, git integration and ranking. This crate is
//! intentionally free of I/O, parsing and git dependencies so the protocol can
//! be bound from other hosts later.

pub mod history;
pub mod memory;
pub mod model;
pub mod project;
pub mod text;

pub use history::*;
pub use memory::*;
pub use model::*;
pub use project::*;
pub use text::{
    estimate_tokens, split_terms, task_terms, task_terms_weighted, task_text, truncate_lines,
    TaskTerm,
};
