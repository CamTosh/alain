//! Tree-sitter language adapters and document extractors for `cdiff`.
//!
//! Every supported code [`Language`] is handled by exactly one
//! [`LanguageAdapter`]. JSON, YAML, TOML, Markdown and SQL are handled by the
//! heuristic extractors in `src/documents/`; they are listed in
//! [`Language::DOCUMENTS`], dispatch through the same [`parse`] entry point,
//! and are deliberately outside the tree-sitter adapter registry.
//!
//! The adapter registry is exposed through [`adapter`], [`adapters`] and
//! [`capabilities`] so callers and tests can inspect which code languages and
//! declaration classes are covered.
//!
//! Adapters live in `src/adapters/`. TypeScript, Python and Go have dedicated
//! extractors; the remaining code languages share a language-agnostic C-like
//! traversal engine (`src/clike/`) and supply only their declaration rules.

mod adapters;
mod clike;
mod common;
mod documents;
mod imports;
pub mod references;

use cdiff_core::model::{FileUnit, Language};

/// Whether an adapter extracts a declaration class.
///
/// `Full` is "every common form of the construct is extracted"; `Partial` is
/// "the construct is extracted, but documented forms are missing"; `None` is
/// "the language has the construct but this adapter does not extract it"; and
/// `NotApplicable` is "the language does not have this construct in the usual
/// sense".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Support {
    Full,
    Partial,
    None,
    NotApplicable,
}

/// Declaration classes an adapter extracts, with honest per-language support.
///
/// The fields mirror the semantic model: callables, type declarations, data
/// members, value declarations, scopes, and the structured metadata that is
/// folded into signatures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub functions: Support,
    pub methods: Support,
    pub classes: Support,
    pub interfaces: Support,
    pub enums: Support,
    pub type_aliases: Support,
    pub constructors: Support,
    pub fields: Support,
    pub constants: Support,
    pub modules: Support,
    pub macros: Support,
    pub decorators: Support,
    pub generics: Support,
    pub containers: Support,
}

impl Capabilities {
    /// Every field, in the order of the declaration columns of the capability
    /// matrix. Used by the capability-table test.
    pub fn fields(&self) -> [(&'static str, Support); 14] {
        [
            ("functions", self.functions),
            ("methods", self.methods),
            ("classes", self.classes),
            ("interfaces", self.interfaces),
            ("enums", self.enums),
            ("type_aliases", self.type_aliases),
            ("constructors", self.constructors),
            ("fields", self.fields),
            ("constants", self.constants),
            ("modules", self.modules),
            ("macros", self.macros),
            ("decorators", self.decorators),
            ("generics", self.generics),
            ("containers", self.containers),
        ]
    }
}

/// One extraction adapter for one [`Language`].
///
/// `Sync` is required because [`adapters`] is a process-wide registry; adapters
/// themselves are stateless (per-file state lives in the parser/walker).
pub trait LanguageAdapter: Sync {
    /// The language this adapter parses.
    fn language(&self) -> Language;

    /// The tree-sitter grammar used by [`LanguageAdapter::parse`].
    fn grammar(&self) -> tree_sitter::Language;

    /// Parse one file into the semantic model.
    fn parse(&self, path: &str, source: &str) -> FileUnit;

    /// The declaration classes this adapter extracts.
    fn capabilities(&self) -> Capabilities;
}

/// Every registered adapter, in `Language::ALL` order.
pub fn adapters() -> &'static [&'static dyn LanguageAdapter] {
    adapters::ADAPTERS
}

/// The adapter registered for `language`.
///
/// # Panics
///
/// Panics when no adapter is registered. The registry test keeps this
/// unreachable for every `Language::ALL` variant.
pub fn adapter(language: Language) -> &'static dyn LanguageAdapter {
    adapters::ADAPTERS
        .iter()
        .copied()
        .find(|adapter| adapter.language() == language)
        .unwrap_or_else(|| panic!("no extraction adapter registered for {language:?}"))
}

/// The declared extraction capabilities of `language`.
pub fn capabilities(language: Language) -> Capabilities {
    adapter(language).capabilities()
}

/// Parse `source` as `language` and build its [`FileUnit`].
///
/// This is the only extraction entry point used by `sd-engine`.
pub fn parse(language: Language, path: &str, source: &str) -> FileUnit {
    let unit = if language.is_document() {
        documents::parse_document(language, path, source)
    } else {
        adapter(language).parse(path, source)
    };
    let imports = imports::extract(language, source);
    unit.with_imports(imports)
}
