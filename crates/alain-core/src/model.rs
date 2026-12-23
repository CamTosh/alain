//! Index and query data model.
//!
//! Everything in this module is serializable because it is both the on-disk
//! index format and the wire format of the local context protocol. The index
//! holds an exact snapshot: files, declarations, identifier sites and the
//! coverage ledger. Query responses never hide what was not parsed.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

/// Bump when the serialized index layout changes.
pub const INDEX_VERSION: u32 = 1;

/// Wire protocol version for query responses.
pub const PROTOCOL_VERSION: &str = "alain.context/1";

/// Coarse purpose of a file, derived from its path. This is a heuristic for
/// ranking and filtering, not a build-graph claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileRole {
    Source,
    Test,
    Docs,
    Config,
    Migration,
    Generated,
    Other,
}

impl FileRole {
    pub fn as_str(self) -> &'static str {
        match self {
            FileRole::Source => "source",
            FileRole::Test => "test",
            FileRole::Docs => "docs",
            FileRole::Config => "config",
            FileRole::Migration => "migration",
            FileRole::Generated => "generated",
            FileRole::Other => "other",
        }
    }

    pub fn is_test(self) -> bool {
        self == FileRole::Test
    }

    pub fn from_path(path: &str) -> Self {
        let lower = normalize_path(path);
        let file = lower.rsplit('/').next().unwrap_or(lower.as_str());
        if is_generated_path(&lower, file) {
            FileRole::Generated
        } else if is_test_path(&lower, file) {
            FileRole::Test
        } else if is_docs_path(&lower, file) {
            FileRole::Docs
        } else if is_migration_path(&lower, file) {
            FileRole::Migration
        } else if is_config_path(&lower, file) {
            FileRole::Config
        } else {
            FileRole::Source
        }
    }
}

/// Return a lower-case, forward-slash path for role checks.
pub fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn segments(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|segment| !segment.is_empty())
}

fn is_generated_path(path: &str, file: &str) -> bool {
    const DIRS: &[&str] = &[
        "target",
        "node_modules",
        "dist",
        "build",
        "out",
        "coverage",
        "coverage-reports",
        "__pycache__",
        ".venv",
        "venv",
        ".next",
        ".nuxt",
        ".svelte-kit",
        ".cache",
        ".turbo",
        ".parcel-cache",
        "generated",
        "gen",
        ".alain",
    ];
    if segments(path).any(|segment| DIRS.contains(&segment)) {
        return true;
    }
    if file.ends_with(".lock")
        || file == "package-lock.json"
        || file == "yarn.lock"
        || file == "pnpm-lock.yaml"
        || file == "bun.lock"
        || file == "bun.lockb"
        || file == "go.sum"
        || file == "poetry.lock"
        || file == "uv.lock"
        || file == "composer.lock"
        || file == "gemfile.lock"
        || file == "flake.lock"
    {
        return true;
    }
    file.ends_with(".min.js")
        || file.ends_with(".min.css")
        || file.ends_with(".min.mjs")
        || file.ends_with(".map")
        || file.ends_with(".snap")
        || file.ends_with(".generated.ts")
        || file.ends_with(".generated.js")
        || file.ends_with(".generated.go")
        || file.ends_with(".generated.rs")
        || file.ends_with(".g.cs")
        || file.ends_with(".designer.cs")
}

fn is_test_path(path: &str, file: &str) -> bool {
    const DIRS: &[&str] = &[
        "test",
        "tests",
        "__tests__",
        "spec",
        "specs",
        "testing",
        "e2e",
        "integration",
    ];
    if segments(path).any(|segment| DIRS.contains(&segment)) {
        return true;
    }
    file.contains(".test.")
        || file.contains(".spec.")
        || file.contains("_test.")
        || file.contains("_spec.")
        || file.starts_with("test_")
        || file.ends_with(".tests.cs")
        || file.ends_with(".test.cs")
        || file.ends_with("test.java")
        || file.ends_with("tests.java")
}

fn is_docs_path(path: &str, file: &str) -> bool {
    const DIRS: &[&str] = &["docs", "doc", "documentation", "website", "book"];
    if segments(path).any(|segment| DIRS.contains(&segment)) {
        return true;
    }
    file.ends_with(".md")
        || file.ends_with(".mdx")
        || file.ends_with(".rst")
        || file.ends_with(".adoc")
        || file.ends_with(".txt")
        || file.starts_with("readme")
        || file.starts_with("changelog")
        || file.starts_with("contributing")
}

fn is_migration_path(path: &str, file: &str) -> bool {
    const DIRS: &[&str] = &["migration", "migrations", "migrate", "db/migrate"];
    if segments(path).any(|segment| DIRS.contains(&segment)) {
        return true;
    }
    file.contains("migration") || (file.ends_with(".sql") && path.contains("/db/"))
}

fn is_config_path(_path: &str, file: &str) -> bool {
    file.ends_with(".json")
        || file.ends_with(".jsonc")
        || file.ends_with(".yaml")
        || file.ends_with(".yml")
        || file.ends_with(".toml")
        || file.ends_with(".ini")
        || file.ends_with(".cfg")
        || file.ends_with(".conf")
        || file.ends_with(".properties")
        || file == ".editorconfig"
        || file == ".gitconfig"
}

/// Whether a path should be skipped before parsing.
pub fn is_generated(path: &str) -> bool {
    let lower = normalize_path(path);
    let file = lower.rsplit('/').next().unwrap_or(lower.as_str());
    is_generated_path(&lower, file)
}

/// Language extraction state for one indexed file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParseState {
    /// Parsed with an adapter and no reported degradation.
    Parsed,
    /// Parsed, but the parser reported syntax errors or degraded coverage.
    Degraded,
}

impl ParseState {
    pub fn as_str(self) -> &'static str {
        match self {
            ParseState::Parsed => "parsed",
            ParseState::Degraded => "degraded",
        }
    }
}

/// How an identifier occurrence was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    Code,
    Comment,
    String,
    Doc,
}

impl RefKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RefKind::Code => "code",
            RefKind::Comment => "comment",
            RefKind::String => "string",
            RefKind::Doc => "doc",
        }
    }
}

/// Why a file is not part of the parsed file set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipKind {
    Generated,
    Unsupported,
    Binary,
    TooLarge,
    Symlink,
    Excluded,
    ReadError,
    NotUtf8,
    Missing,
}

impl SkipKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SkipKind::Generated => "generated",
            SkipKind::Unsupported => "unsupported",
            SkipKind::Binary => "binary",
            SkipKind::TooLarge => "too_large",
            SkipKind::Symlink => "symlink",
            SkipKind::Excluded => "excluded",
            SkipKind::ReadError => "read_error",
            SkipKind::NotUtf8 => "not_utf8",
            SkipKind::Missing => "missing",
        }
    }
}

/// One bounded example of a file that did not become part of the parsed set.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedFile {
    pub path: String,
    pub kind: SkipKind,
    pub reason: String,
}

/// One successfully parsed file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexedFile {
    pub path: String,
    pub path_lower: String,
    /// `cdiff` language name (`typescript`, `python`, ...).
    pub language: String,
    pub role: FileRole,
    pub parse: ParseState,
    pub size: u64,
    pub lines: u32,
    /// blake3 hex digest of the file bytes.
    pub hash: String,
    pub imports: Vec<String>,
    pub warnings: Vec<String>,
    pub source: String,
    /// Filesystem modification time at index time, in unix nanoseconds.
    /// Kept for future incremental refreshes.
    pub mtime_ns: u64,
}

impl IndexedFile {
    pub fn source_line(&self, line: u32) -> &str {
        if line == 0 {
            return "";
        }
        self.source
            .lines()
            .nth(line.saturating_sub(1) as usize)
            .unwrap_or("")
    }
}

/// One declaration extracted from a file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexedSymbol {
    pub id: u32,
    /// Stable id produced by the cdiff extractor (for example `sym_4d2f...`).
    pub uid: String,
    pub file_id: u32,
    pub name: String,
    pub name_lower: String,
    pub qualified_name: String,
    pub qualified_lower: String,
    pub kind: String,
    pub start_line: u32,
    pub start_column: u32,
    pub end_line: u32,
    pub end_column: u32,
    pub signature: String,
    pub is_public: bool,
}

impl IndexedSymbol {
    pub fn contains_line(&self, line: u32) -> bool {
        line >= self.start_line && line <= self.end_line
    }

    pub fn span_lines(&self) -> u32 {
        self.end_line
            .saturating_sub(self.start_line)
            .saturating_add(1)
    }
}

/// One identifier occurrence. `name_id` indexes [`Index::names`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RefSite {
    pub name_id: u32,
    pub file_id: u32,
    pub line: u32,
    pub column: u32,
    pub kind: RefKind,
}

/// The persisted index. Source text is kept so a warm process can answer a
/// context query without touching the filesystem.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Index {
    pub version: u32,
    pub root: String,
    pub head: String,
    /// Unix milliseconds when the index was built.
    pub built_unix_ms: u64,
    /// Cold build time in milliseconds, for the benchmark/status surface.
    pub build_ms: u64,
    pub files: Vec<IndexedFile>,
    pub symbols: Vec<IndexedSymbol>,
    pub refs: Vec<RefSite>,
    pub names: Vec<String>,
    pub skipped: Vec<SkippedFile>,
    pub skipped_total: usize,
    pub warnings: Vec<String>,
    #[serde(skip)]
    runtime: IndexRuntime,
}

/// Derived lookup structures. Never serialized; rebuilt after loading.
#[derive(Clone, Debug, Default)]
struct IndexRuntime {
    file_by_path: HashMap<String, u32>,
    symbols_by_file: HashMap<u32, Vec<u32>>,
    refs_by_name: HashMap<u32, Vec<u32>>,
    refs_by_file: HashMap<u32, Vec<u32>>,
    symbols_by_name: HashMap<u32, Vec<u32>>,
    symbols_by_exact: HashMap<String, Vec<u32>>,
    name_by_id: Vec<String>,
    id_by_name: HashMap<String, u32>,
}

impl Index {
    /// Assemble an index and its derived maps.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        root: String,
        head: String,
        built_unix_ms: u64,
        build_ms: u64,
        files: Vec<IndexedFile>,
        symbols: Vec<IndexedSymbol>,
        refs: Vec<RefSite>,
        names: Vec<String>,
        skipped: Vec<SkippedFile>,
        warnings: Vec<String>,
    ) -> Self {
        let mut index = Self {
            version: INDEX_VERSION,
            root,
            head,
            built_unix_ms,
            build_ms,
            files,
            symbols,
            refs,
            names,
            skipped_total: skipped.len(),
            skipped,
            warnings,
            runtime: IndexRuntime::default(),
        };
        index.finish();
        index
    }

    /// Build derived maps. Must be called after building or loading an index.
    pub fn finish(&mut self) {
        let file_by_path: HashMap<String, u32> = self
            .files
            .iter()
            .enumerate()
            .map(|(index, file)| (file.path.clone(), index as u32))
            .collect();
        let mut symbols_by_file: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut symbols_by_name: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut symbols_by_exact: HashMap<String, Vec<u32>> = HashMap::new();
        let name_by_id = self.names.clone();
        let id_by_name: HashMap<String, u32> = self
            .names
            .iter()
            .enumerate()
            .map(|(index, name)| (name.clone(), index as u32))
            .collect();
        for (index, symbol) in self.symbols.iter().enumerate() {
            symbols_by_file
                .entry(symbol.file_id)
                .or_default()
                .push(index as u32);
            if let Some(name_id) = id_by_name.get(&symbol.name) {
                symbols_by_name
                    .entry(*name_id)
                    .or_default()
                    .push(index as u32);
            }
            symbols_by_exact
                .entry(symbol.name_lower.clone())
                .or_default()
                .push(index as u32);
            if symbol.qualified_lower != symbol.name_lower {
                symbols_by_exact
                    .entry(symbol.qualified_lower.clone())
                    .or_default()
                    .push(index as u32);
            }
        }
        let mut refs_by_name: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut refs_by_file: HashMap<u32, Vec<u32>> = HashMap::new();
        for (index, site) in self.refs.iter().enumerate() {
            refs_by_name
                .entry(site.name_id)
                .or_default()
                .push(index as u32);
            refs_by_file
                .entry(site.file_id)
                .or_default()
                .push(index as u32);
        }
        self.runtime = IndexRuntime {
            file_by_path,
            symbols_by_file,
            refs_by_name,
            refs_by_file,
            symbols_by_name,
            symbols_by_exact,
            name_by_id,
            id_by_name,
        };
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    pub fn file_id(&self, path: &str) -> Option<u32> {
        self.runtime.file_by_path.get(path).copied().or_else(|| {
            let normalized = path.trim_start_matches("./");
            self.runtime.file_by_path.get(normalized).copied()
        })
    }

    pub fn file(&self, id: u32) -> Option<&IndexedFile> {
        self.files.get(id as usize)
    }

    pub fn symbol(&self, id: u32) -> Option<&IndexedSymbol> {
        self.symbols.get(id as usize)
    }

    pub fn name_id(&self, name: &str) -> Option<u32> {
        self.runtime.id_by_name.get(name).copied()
    }

    pub fn name(&self, id: u32) -> Option<&str> {
        self.runtime.name_by_id.get(id as usize).map(String::as_str)
    }

    pub fn refs_for_name_id(&self, name_id: u32) -> impl Iterator<Item = &RefSite> {
        self.runtime
            .refs_by_name
            .get(&name_id)
            .into_iter()
            .flatten()
            .filter_map(|index| self.refs.get(*index as usize))
    }

    pub fn refs_for_name(&self, name: &str) -> impl Iterator<Item = &RefSite> {
        let id = self.name_id(name);
        self.refs_for_name_id(id.unwrap_or(u32::MAX))
    }

    pub fn symbols_named_id(&self, name_id: u32) -> impl Iterator<Item = &IndexedSymbol> {
        self.runtime
            .symbols_by_name
            .get(&name_id)
            .into_iter()
            .flatten()
            .filter_map(|index| self.symbols.get(*index as usize))
    }

    pub fn symbols_named(&self, name: &str) -> impl Iterator<Item = &IndexedSymbol> {
        let id = self.name_id(name);
        self.symbols_named_id(id.unwrap_or(u32::MAX))
    }

    /// Declaration ids whose name or qualified name equals the query exactly,
    /// case-insensitively. This is the fast path for symbol lookup.
    pub fn exact_symbols(&self, query_lower: &str) -> &[u32] {
        self.runtime
            .symbols_by_exact
            .get(query_lower)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn refs_in_file(&self, file_id: u32) -> impl Iterator<Item = &RefSite> {
        self.runtime
            .refs_by_file
            .get(&file_id)
            .into_iter()
            .flatten()
            .filter_map(|index| self.refs.get(*index as usize))
    }

    pub fn symbols_in_file(&self, file_id: u32) -> impl Iterator<Item = &IndexedSymbol> {
        self.runtime
            .symbols_by_file
            .get(&file_id)
            .into_iter()
            .flatten()
            .filter_map(|index| self.symbols.get(*index as usize))
    }

    /// The narrowest declaration containing `line`, if any.
    pub fn enclosing_symbol(&self, file_id: u32, line: u32) -> Option<&IndexedSymbol> {
        self.symbols_in_file(file_id)
            .filter(|symbol| symbol.contains_line(line))
            .min_by_key(|symbol| symbol.span_lines())
    }

    pub fn is_definition_site(&self, site: &RefSite) -> bool {
        self.symbols_in_file(site.file_id).any(|symbol| {
            symbol.name == self.name(site.name_id).unwrap_or("") && symbol.start_line == site.line
        })
    }

    pub fn summary(&self) -> IndexSummary {
        let parsed = self
            .files
            .iter()
            .filter(|file| file.parse == ParseState::Parsed)
            .count();
        let degraded = self.files.len().saturating_sub(parsed);
        let unsupported = self
            .skipped
            .iter()
            .filter(|skip| skip.kind == SkipKind::Unsupported)
            .count();
        IndexSummary {
            index_version: self.version,
            root: self.root.clone(),
            head: self.head.clone(),
            built_unix_ms: self.built_unix_ms,
            build_ms: self.build_ms,
            files_indexed: self.files.len(),
            files_parsed: parsed,
            files_degraded: degraded,
            files_unsupported: unsupported,
            files_skipped_total: self.skipped_total,
            symbols: self.symbols.len(),
            refs: self.refs.len(),
            names: self.names.len(),
        }
    }
}

/// Compact status surface (`alain status --json`, MCP `status`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IndexSummary {
    pub index_version: u32,
    pub root: String,
    pub head: String,
    pub built_unix_ms: u64,
    pub build_ms: u64,
    pub files_indexed: usize,
    pub files_parsed: usize,
    pub files_degraded: usize,
    pub files_unsupported: usize,
    pub files_skipped_total: usize,
    pub symbols: usize,
    pub refs: usize,
    pub names: usize,
}

/// A resolved git comparison.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedRevision {
    /// Old side. `HEAD` for the default comparison.
    pub from: String,
    /// New side: a revision, `WORKTREE` or `INDEX`.
    pub to: String,
    pub merge_base: bool,
    /// Human label such as `main...HEAD` or `commit 4d2f...`.
    pub label: String,
    /// `worktree`, `range`, `single`, `branch`, `pr` or `dates`.
    pub kind: String,
}

/// The revision selector accepted by the protocol and CLI.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RevisionSpec {
    /// HEAD vs the working tree. This is the default when no other selector is
    /// supplied.
    #[default]
    Worktree,
    /// Arbitrary range, optionally using the merge base.
    Range {
        from: String,
        to: String,
        #[serde(default)]
        merge_base: bool,
    },
    /// One commit against its first parent.
    Single { rev: String },
    /// A branch against its merge base with the base branch.
    Branch {
        branch: String,
        #[serde(default)]
        base: Option<String>,
    },
    /// A pull-request ref that already exists locally.
    Pr {
        number: u32,
        #[serde(default)]
        base: Option<String>,
    },
    /// A date window, resolved to its first and last selected commits.
    Dates {
        #[serde(default)]
        since: Option<String>,
        #[serde(default)]
        until: Option<String>,
    },
}

/// A commit surfaced by `explain`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CommitView {
    pub oid: String,
    pub short: String,
    pub subject: String,
    pub date: String,
}

/// How strongly a relationship is known.
///
/// `confirmed` is a direct parser/git/GitHub/CODEOWNERS record.
/// `lexical` is an identifier-name match without scope or type resolution.
/// `inferred` is a heuristic such as a PR number parsed from a commit subject.
/// `unknown` is not covered or not resolvable; read the coverage ledger.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceStrength {
    Confirmed,
    Lexical,
    Inferred,
    Unknown,
}

impl EvidenceStrength {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Lexical => "lexical",
            Self::Inferred => "inferred",
            Self::Unknown => "unknown",
        }
    }
}

/// Human meanings for the four evidence strengths.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvidenceLegend {
    pub confirmed: String,
    pub lexical: String,
    pub inferred: String,
    pub unknown: String,
}

impl Default for EvidenceLegend {
    fn default() -> Self {
        Self {
            confirmed: "Direct parser, git, GitHub or CODEOWNERS record.".to_string(),
            lexical: "Identifier name match without scope or type resolution.".to_string(),
            inferred: "Heuristic link, such as a PR number parsed from a commit subject."
                .to_string(),
            unknown: "Not covered, unresolved or unavailable; read the coverage ledger."
                .to_string(),
        }
    }
}

/// Counts of evidence strengths in a response, plus the meaning of each level.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EvidenceSummary {
    pub confirmed: usize,
    pub lexical: usize,
    pub inferred: usize,
    pub unknown: usize,
    pub legend: EvidenceLegend,
}

impl EvidenceSummary {
    pub fn from_strengths(strengths: impl IntoIterator<Item = EvidenceStrength>) -> Self {
        let mut summary = Self::default();
        for strength in strengths {
            match strength {
                EvidenceStrength::Confirmed => summary.confirmed += 1,
                EvidenceStrength::Lexical => summary.lexical += 1,
                EvidenceStrength::Inferred => summary.inferred += 1,
                EvidenceStrength::Unknown => summary.unknown += 1,
            }
        }
        summary
    }

    pub fn counts(confirmed: usize, lexical: usize, inferred: usize, unknown: usize) -> Self {
        Self {
            confirmed,
            lexical,
            inferred,
            unknown,
            ..Self::default()
        }
    }

    pub fn add(&mut self, other: &Self) {
        self.confirmed += other.confirmed;
        self.lexical += other.lexical;
        self.inferred += other.inferred;
        self.unknown += other.unknown;
    }

    pub fn strengths(&self) -> Vec<EvidenceStrength> {
        let mut strengths = Vec::new();
        strengths.extend(std::iter::repeat_n(
            EvidenceStrength::Confirmed,
            self.confirmed,
        ));
        strengths.extend(std::iter::repeat_n(EvidenceStrength::Lexical, self.lexical));
        strengths.extend(std::iter::repeat_n(
            EvidenceStrength::Inferred,
            self.inferred,
        ));
        strengths.extend(std::iter::repeat_n(EvidenceStrength::Unknown, self.unknown));
        strengths
    }
}

/// One reference occurrence, enriched with its source line.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RefView {
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub kind: RefKind,
    pub is_definition: bool,
    pub text: String,
    /// A name occurrence. Scope/type resolution is not available.
    pub evidence: EvidenceStrength,
}

/// A declaration definition enriched for humans and agents.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DefinitionView {
    pub path: String,
    pub name: String,
    pub qualified_name: String,
    pub kind: String,
    pub start_line: u32,
    pub end_line: u32,
    pub signature: String,
    pub is_public: bool,
    pub uid: String,
    /// Parser-confirmed declaration.
    pub evidence: EvidenceStrength,
}

/// A declaration in a context pack.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextSymbol {
    pub name: String,
    pub qualified_name: String,
    pub kind: String,
    pub signature: String,
    pub uid: String,
    pub is_public: bool,
}

/// One item in a context pack. Items are symbols or file-level snippets.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextItem {
    pub id: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<ContextSymbol>,
    pub start_line: u32,
    pub end_line: u32,
    pub role: FileRole,
    pub reasons: Vec<String>,
    /// Parallel to `reasons`; the strength of each rationale.
    pub reason_evidence: Vec<EvidenceStrength>,
    /// Ranking score; higher is more relevant. Deterministic for a fixed index.
    /// Relevance is independent of the evidence strengths.
    pub score: u32,
    /// Estimated tokens in `text`.
    pub tokens: usize,
    pub is_changed: bool,
    pub is_test: bool,
    /// Number of known call sites for this symbol (0 is a real result).
    pub references: usize,
    pub truncated: bool,
    pub text: String,
}

/// An item left out because of the token budget or item cap.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OmittedItem {
    pub id: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    pub reason: String,
}

/// Summary counts for a changed comparison.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangedFileSummary {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub change: String,
    pub role: Option<FileRole>,
}

/// One semantic change reported by cdiff.
///
/// `confidence` is cdiff's *match* confidence: how sure the matcher is that
/// the old and new declarations are the same entity. It is not Alain's
/// protocol evidence strength and must never be used as one.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangedSymbolSummary {
    pub name: String,
    pub kind: String,
    pub change: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// Parser qualified name on the new side, for field/member identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualified_name: Option<String>,
    /// Parser qualified name on the old side.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_qualified_name: Option<String>,
    pub confidence: f64,
    /// cdiff's semantic aspects for this change, for example `signature`,
    /// `body`, `metadata`, `branch` or `origin`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aspects: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature_after: Option<String>,
    /// cdiff's match-evidence tokens (for example `signature_changed`,
    /// `same_name`, `new_symbol`). Alain also appends `body_changed`,
    /// `metadata_changed` or `branch_changed` when cdiff reports the aspect
    /// without an equivalent evidence token. These tokens describe how the
    /// parser and matcher linked the change; they are not protocol evidence
    /// strengths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub match_evidence: Vec<String>,
    /// Bounded changed-line hunks clipped to this declaration.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<ChangedHunk>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hunks_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breaking: Option<bool>,
    /// File role reported by cdiff for the change (source/test/docs/...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<FileRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renamed_from: Option<String>,
    /// True when cdiff matched the declaration to more than one candidate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambiguous: Option<bool>,
}

/// Inclusive line range for one side of a changed-line hunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedLineRange {
    pub start_line: u32,
    pub end_line: u32,
}

/// One contiguous changed-line hunk reported by cdiff for a change.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangedHunk {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<ChangedLineRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new: Option<ChangedLineRange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// A source range for a condition location, with columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConditionRange {
    pub start_line: u32,
    pub start_column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// One side of a runtime condition change.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConditionLocation {
    pub file: String,
    pub id: String,
    pub condition_kind: String,
    pub expression: String,
    /// Hexadecimal token hash of the expression.
    pub expression_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enclosing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    pub range: ConditionRange,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branch_path: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// One runtime condition delta reported by cdiff.
///
/// `confidence` is cdiff's match confidence, not protocol evidence strength.
/// `evidence` is the protocol label: a parser fact is `confirmed`, a move is
/// `inferred`, and an ambiguous or degraded-parse identity is `unknown`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangedConditionSummary {
    pub id: String,
    pub change: String,
    pub condition_kind: String,
    pub language: String,
    pub expression: String,
    pub old: Option<ConditionLocation>,
    pub new: Option<ConditionLocation>,
    pub confidence: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub match_evidence: Vec<String>,
    pub ambiguous: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambiguous_reason: Option<String>,
    pub evidence: EvidenceStrength,
}

/// Condition-extraction coverage from cdiff.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ConditionCoverage {
    pub supported_languages: Vec<String>,
    pub nodes_old: usize,
    pub nodes_new: usize,
    /// Changed parsed files in a language with no condition extractor.
    pub files_unsupported: usize,
}

/// The changed view attached to every context response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChangedSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<ResolvedRevision>,
    /// `cdiff` for semantic git changes, `diff` for a lexical patch, `none`.
    pub source: String,
    pub file_count: usize,
    pub symbol_count: usize,
    /// Exact condition delta count before any list cap.
    #[serde(default)]
    pub condition_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<ChangedFileSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<ChangedSymbolSummary>,
    /// Bounded runtime condition deltas. Empty when none were reported, omitted
    /// by cdiff, or the language has no condition extractor.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<ChangedConditionSummary>,
    /// Present for cdiff-backed comparisons. `None` for lexical raw diffs that
    /// did not attempt semantic condition extraction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_coverage: Option<ConditionCoverage>,
    pub by_type: BTreeMap<String, usize>,
    pub lists_truncated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl Default for ChangedSummary {
    fn default() -> Self {
        Self {
            revision: None,
            source: "none".to_string(),
            file_count: 0,
            symbol_count: 0,
            condition_count: 0,
            files: Vec::new(),
            symbols: Vec::new(),
            conditions: Vec::new(),
            condition_coverage: None,
            by_type: BTreeMap::new(),
            lists_truncated: false,
            warnings: Vec::new(),
        }
    }
}

/// Honest per-response coverage ledger.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextCoverage {
    pub reference_semantics: String,
    pub files_indexed: usize,
    pub files_parsed: usize,
    pub files_degraded: usize,
    pub files_unsupported: usize,
    pub files_skipped: usize,
    pub symbols_indexed: usize,
    pub refs_indexed: usize,
    pub changed_files: usize,
    pub changed_files_in_index: usize,
    pub changed_files_unparsed: usize,
    pub no_reference_symbols: Vec<String>,
    pub unparsed_changed_files: Vec<String>,
    pub skipped_examples: Vec<SkippedFile>,
    pub notes: Vec<String>,
}

/// A compact reference/impact coverage block.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RefCoverage {
    pub reference_semantics: String,
    pub files_indexed: usize,
    pub files_degraded: usize,
    pub files_skipped: usize,
    pub refs_indexed: usize,
    pub symbols_indexed: usize,
    pub notes: Vec<String>,
}

/// Counts by reference kind.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RefCounts {
    pub total: usize,
    pub code: usize,
    pub comment: usize,
    pub string: usize,
    pub doc: usize,
    pub definitions: usize,
}

/// `alain refs` / MCP `refs` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RefsResponse {
    pub symbol: String,
    pub definitions: Vec<DefinitionView>,
    pub counts: RefCounts,
    pub sites: Vec<RefView>,
    pub sites_truncated: bool,
    pub evidence: EvidenceSummary,
    pub coverage: RefCoverage,
}

/// `alain impact` / MCP `impact` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImpactFile {
    pub path: String,
    pub role: FileRole,
    pub refs: usize,
    /// Aggregated lexical references to the symbol name.
    pub evidence: EvidenceStrength,
}

/// `alain impact` / MCP `impact` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImpactResponse {
    pub symbol: String,
    pub definitions: Vec<DefinitionView>,
    pub consumers: Vec<ImpactFile>,
    pub tests: Vec<ImpactFile>,
    pub counts: RefCounts,
    pub no_references: bool,
    pub evidence: EvidenceSummary,
    pub coverage: RefCoverage,
}

/// `alain explain` / MCP `explain` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExplainResponse {
    pub symbol: String,
    pub definitions: Vec<DefinitionView>,
    pub counts: RefCounts,
    pub consumers: Vec<ImpactFile>,
    pub tests: Vec<ImpactFile>,
    pub history: Vec<CommitView>,
    pub evidence: EvidenceSummary,
    pub summary: String,
    pub coverage: RefCoverage,
}

/// One search result.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    /// `symbol` or `file`.
    pub kind: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<ContextSymbol>,
    pub line: u32,
    pub role: FileRole,
    pub score: u32,
}

/// `alain search` / MCP `search` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchResponse {
    pub query: String,
    /// `exact` when the fast name/qualified-name path was used, otherwise
    /// `substring` for the token/path fallback.
    pub mode: String,
    pub total: usize,
    pub hits: Vec<SearchHit>,
    pub hits_truncated: bool,
    pub coverage: RefCoverage,
}

/// Counts for the items in a context pack.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContextStats {
    pub files: usize,
    pub symbols: usize,
    pub tests: usize,
    pub changed_files: usize,
    pub changed_symbols: usize,
}

/// `alain context` / MCP `context` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextResponse {
    pub protocol: String,
    pub task: String,
    pub budget: usize,
    pub tokens: usize,
    pub items: Vec<ContextItem>,
    pub stats: ContextStats,
    pub changed: ChangedSummary,
    pub evidence: EvidenceSummary,
    pub coverage: ContextCoverage,
    pub omitted: Vec<OmittedItem>,
    pub summary: String,
}

/// Options for a context request. Defaults are the values in the brief:
/// 8,000 estimated tokens, at most 24 items, snippets capped at 80 lines.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextRequest {
    pub task: String,
    #[serde(default = "default_budget")]
    pub budget: usize,
    #[serde(default = "default_max_items")]
    pub max_items: usize,
    #[serde(default = "default_true")]
    pub include_tests: bool,
    #[serde(default = "default_snippet_lines")]
    pub max_snippet_lines: usize,
    #[serde(default)]
    pub revision: Option<RevisionSpec>,
    #[serde(default)]
    pub diff: Option<String>,
}

impl Default for ContextRequest {
    fn default() -> Self {
        Self {
            task: String::new(),
            budget: default_budget(),
            max_items: default_max_items(),
            include_tests: true,
            max_snippet_lines: default_snippet_lines(),
            revision: None,
            diff: None,
        }
    }
}

fn default_budget() -> usize {
    8_000
}

fn default_max_items() -> usize {
    24
}

fn default_snippet_lines() -> usize {
    80
}

fn default_true() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_follow_the_path_not_the_extension_alone() {
        assert_eq!(FileRole::from_path("src/retry.ts"), FileRole::Source);
        assert_eq!(FileRole::from_path("tests/retry.test.ts"), FileRole::Test);
        assert_eq!(FileRole::from_path("docs/architecture.md"), FileRole::Docs);
        assert_eq!(FileRole::from_path("config/app.yaml"), FileRole::Config);
        assert_eq!(
            FileRole::from_path("db/migrations/001_init.sql"),
            FileRole::Migration
        );
        assert_eq!(
            FileRole::from_path("web/dist/bundle.js"),
            FileRole::Generated
        );
        assert_eq!(FileRole::from_path("Cargo.lock"), FileRole::Generated);
    }

    #[test]
    fn generated_files_are_detected_before_parsing() {
        assert!(is_generated("pnpm-lock.yaml"));
        assert!(is_generated("node_modules/pkg/index.js"));
        assert!(!is_generated("src/index.ts"));
    }

    #[test]
    fn enclosing_symbol_picks_the_narrowest_declaration() {
        let mut index = Index {
            version: INDEX_VERSION,
            root: "/tmp".into(),
            head: "abc".into(),
            built_unix_ms: 0,
            build_ms: 0,
            files: vec![IndexedFile {
                path: "src/a.ts".into(),
                path_lower: "src/a.ts".into(),
                language: "typescript".into(),
                role: FileRole::Source,
                parse: ParseState::Parsed,
                size: 1,
                lines: 3,
                hash: "".into(),
                imports: vec![],
                warnings: vec![],
                source: "function outer() {\n  function inner() {}\n}".into(),
                mtime_ns: 0,
            }],
            symbols: vec![
                IndexedSymbol {
                    id: 0,
                    uid: "outer".into(),
                    file_id: 0,
                    name: "outer".into(),
                    name_lower: "outer".into(),
                    qualified_name: "outer".into(),
                    qualified_lower: "outer".into(),
                    kind: "function".into(),
                    start_line: 1,
                    start_column: 1,
                    end_line: 3,
                    end_column: 1,
                    signature: "function outer()".into(),
                    is_public: true,
                },
                IndexedSymbol {
                    id: 1,
                    uid: "inner".into(),
                    file_id: 0,
                    name: "inner".into(),
                    name_lower: "inner".into(),
                    qualified_name: "outer.inner".into(),
                    qualified_lower: "outer.inner".into(),
                    kind: "function".into(),
                    start_line: 2,
                    start_column: 3,
                    end_line: 2,
                    end_column: 20,
                    signature: "function inner()".into(),
                    is_public: false,
                },
            ],
            refs: vec![],
            names: vec![],
            skipped: vec![],
            skipped_total: 0,
            warnings: vec![],
            runtime: IndexRuntime::default(),
        };
        index.finish();
        assert_eq!(index.enclosing_symbol(0, 2).unwrap().name, "inner");
        assert_eq!(index.enclosing_symbol(0, 1).unwrap().name, "outer");
        assert!(index.enclosing_symbol(0, 4).is_none());
    }
}
