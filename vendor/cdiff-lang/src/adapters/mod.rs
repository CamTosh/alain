//! Per-language extraction adapters and the registry that dispatches to them.
//!
//! TypeScript, Python and Go have dedicated extractors. Rust, C, C++, PHP, Java,
//! C#, Swift, Ruby, Bash and Zig are small adapters over the shared C-like
//! engine in [`crate::clike`]; each supplies only its language rules.

pub(crate) mod bash;
pub(crate) mod c;
pub(crate) mod cpp;
pub(crate) mod csharp;
pub(crate) mod go;
pub(crate) mod java;
pub(crate) mod php;
pub(crate) mod python;
pub(crate) mod ruby;
pub(crate) mod rust;
pub(crate) mod swift;
pub(crate) mod typescript;
pub(crate) mod zig;

use crate::LanguageAdapter;

/// Every registered adapter, in `Language::ALL` order.
///
/// The coverage test in `tests/adapters.rs` fails if a language is missing,
/// duplicated, or registered with the wrong `language()`.
pub(crate) static ADAPTERS: &[&dyn LanguageAdapter] = &[
    &typescript::TypeScriptAdapter,
    &typescript::JavaScriptAdapter,
    &typescript::TsxAdapter,
    &python::PythonAdapter,
    &go::GoAdapter,
    &rust::RustAdapter,
    &php::PhpAdapter,
    &c::CAdapter,
    &cpp::CppAdapter,
    &zig::ZigAdapter,
    &java::JavaAdapter,
    &csharp::CSharpAdapter,
    &swift::SwiftAdapter,
    &ruby::RubyAdapter,
    &bash::BashAdapter,
];
