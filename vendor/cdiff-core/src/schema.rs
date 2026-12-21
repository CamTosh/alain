use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::model::{ContainerKind, Language, SourceRange, SymbolKind};

pub const SCHEMA_VERSION: &str = "1.4";

/// How much of the semantic detail the caller asked for.
///
/// `Manifest` is a cheap, parse-free file listing. `Summary` runs the
/// semantic matcher but omits snippets and impact sites. `Full` is the default.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Detail {
    Manifest,
    Summary,
    /// Aggregates only: no change rows, no hunks, no impact. The full change
    /// set is still matched and counted, then projected into `aggregates`.
    Digest,
    #[default]
    Full,
}

impl Detail {
    pub fn as_str(self) -> &'static str {
        match self {
            Detail::Manifest => "manifest",
            Detail::Summary => "summary",
            Detail::Digest => "digest",
            Detail::Full => "full",
        }
    }

    /// True when this response contains no per-change rows.
    pub fn is_projection(self) -> bool {
        matches!(self, Detail::Manifest | Detail::Digest)
    }
}

/// Primary grouping for `--detail digest` aggregates.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GroupBy {
    #[default]
    File,
    Role,
    Kind,
}

impl GroupBy {
    pub fn as_str(self) -> &'static str {
        match self {
            GroupBy::File => "file",
            GroupBy::Role => "role",
            GroupBy::Kind => "kind",
        }
    }
}

/// Where impact/reference checks look for remaining references.
///
/// `Indexed` (the default) searches the whole compared tree and classifies
/// each hit as code, comment, string or doc. `Repo` is the cheaper, noisier
/// plain `git grep` text scan. `Changed` searches only changed files; `Off`
/// skips the check and reports `not_checked`.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ImpactMode {
    Off,
    Changed,
    /// Whole-repository lexical index: candidates are discovered with
    /// `git grep`, then classified as code, comment, string or doc.
    #[default]
    Indexed,
    Repo,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DiffRequest {
    pub source: RequestSource,
    #[serde(default)]
    pub options: Options,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum RequestSource {
    Inline {
        language: Language,
        old: String,
        new: String,
        /// Path of the old side. `path` is accepted as a legacy alias.
        #[serde(default, alias = "path")]
        old_path: Option<String>,
        /// Path of the new side. Defaults to `old_path` when omitted.
        #[serde(default)]
        new_path: Option<String>,
    },
    Git {
        repo: String,
        #[serde(default)]
        from: Option<String>,
        #[serde(default)]
        to: Option<String>,
        #[serde(default)]
        revspec: Option<String>,
        #[serde(default)]
        staged: bool,
        #[serde(default)]
        base: Option<String>,
        #[serde(default)]
        merge_base: bool,
        #[serde(default)]
        paths: Vec<String>,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Fast,
    Deep,
    Auto,
}

impl Mode {
    pub fn effective(self, _changed_files: usize) -> EffectiveMode {
        // Deep/auto are placeholders until whole-repo indexing lands.
        EffectiveMode::Fast
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EffectiveMode {
    Fast,
    Deep,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct Options {
    pub mode: Mode,
    pub min_confidence: f64,
    pub include_local_renames: bool,
    pub include_generated: bool,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub public_only: bool,
    /// Keep only these symbol kinds (empty = all kinds).
    pub kinds: Vec<crate::model::SymbolKind>,
    /// Drop these symbol kinds after matching.
    pub exclude_kinds: Vec<crate::model::SymbolKind>,
    /// Primary grouping for digest aggregates.
    pub group_by: GroupBy,
    pub max_file_bytes: usize,
    /// Response detail level. `Manifest` does not parse and never reports
    /// semantic changes.
    pub detail: Detail,
    /// Attach changed-line snippets to each change.
    pub snippets: bool,
    /// Maximum changed lines shown per side of one hunk.
    pub snippet_lines: usize,
    /// Maximum hunks attached to one change.
    pub max_hunks: usize,
    /// Where to look for references that were not updated.
    pub impact: ImpactMode,
    /// Maximum reference sites reported per change.
    pub impact_sites: usize,
    /// Zero-based offset into `changes` and `container_changes`.
    pub offset: usize,
    /// Page size for `changes` and `container_changes`. `0` means unlimited.
    pub limit: usize,
    /// Maximum number of skipped files listed in `coverage` (the count is
    /// always exact; this only bounds the list).
    pub max_skipped_files: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Fast,
            min_confidence: 0.70,
            include_local_renames: false,
            include_generated: false,
            include: Vec::new(),
            exclude: Vec::new(),
            public_only: false,
            kinds: Vec::new(),
            exclude_kinds: Vec::new(),
            group_by: GroupBy::File,
            max_file_bytes: 2 * 1024 * 1024,
            detail: Detail::Full,
            snippets: true,
            snippet_lines: 4,
            max_hunks: 8,
            impact: ImpactMode::Indexed,
            impact_sites: 3,
            offset: 0,
            limit: 100,
            max_skipped_files: 50,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct DiffResponse {
    pub schema_version: String,
    pub engine: EngineInfo,
    pub language: String,
    pub mode: EffectiveMode,
    /// How much detail this response contains.
    pub detail: Detail,
    pub changes: Vec<Change>,
    pub container_changes: Vec<ContainerChange>,
    pub file_changes: Vec<FileChange>,
    pub dependency_changes: Vec<DependencyChange>,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub counts: ChangeCounts,
    pub risk: Risk,
    pub stats: Stats,
    pub warnings: Vec<Warning>,
    /// Exact accounting of which changed files were parsed and which were not.
    pub coverage: Coverage,
    /// Whole-set aggregates computed before paging. Always present for
    /// semantic detail levels; the compact digest projection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aggregates: Option<Aggregates>,
    /// Present when `changes` or `container_changes` were paged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pagination: Option<Pagination>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EngineInfo {
    pub name: String,
    pub version: String,
    /// Tree-sitter grammar versions, for reproducibility.
    pub grammars: BTreeMap<String, String>,
    /// Non-tree-sitter document extractors.
    pub documents: Vec<String>,
}

impl EngineInfo {
    pub fn current() -> Self {
        let mut grammars = BTreeMap::new();
        grammars.insert("typescript".to_string(), "0.23.2".to_string());
        grammars.insert("javascript".to_string(), "0.25.0".to_string());
        grammars.insert("tsx".to_string(), "0.23.2".to_string());
        grammars.insert("python".to_string(), "0.25.0".to_string());
        grammars.insert("go".to_string(), "0.25.0".to_string());
        grammars.insert("rust".to_string(), "0.24.2".to_string());
        grammars.insert("php".to_string(), "0.25.2".to_string());
        grammars.insert("c".to_string(), "0.24.2".to_string());
        grammars.insert("cpp".to_string(), "0.23.4".to_string());
        grammars.insert("zig".to_string(), "1.1.2".to_string());
        grammars.insert("java".to_string(), "0.23.5".to_string());
        grammars.insert("csharp".to_string(), "0.24.0".to_string());
        grammars.insert("swift".to_string(), "0.7.4".to_string());
        grammars.insert("ruby".to_string(), "0.23.1".to_string());
        grammars.insert("bash".to_string(), "0.25.1".to_string());
        Self {
            name: "cdiff".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            grammars,
            documents: vec![
                "json".to_string(),
                "yaml".to_string(),
                "toml".to_string(),
                "sql".to_string(),
                "markdown".to_string(),
                "prisma".to_string(),
            ],
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: ChangeType,
    pub symbol_kind: SymbolKind,
    pub name: String,
    pub old: Option<Location>,
    pub new: Option<Location>,
    pub confidence: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence_bucket: Option<ConfidenceBucket>,
    pub evidence: Vec<String>,
    pub attributes: BTreeMap<String, Value>,
    /// Changed line ranges and capped `-`/`+` snippets, clipped to this
    /// change's symbol range. Empty when nothing inside the symbol changed or
    /// when snippets were disabled.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<ChangeHunk>,
    /// True when more hunks overlapped the symbol than `max_hunks` allowed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hunks_truncated: bool,
    /// Remaining references found outside this change. Only present when a
    /// reference check was meaningful (rename, removal, signature change).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub impact: Option<Impact>,
    /// Purpose of the file(s) this change lives in (test/docs/migration/...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<FileRole>,
}

/// One contiguous changed-line hunk inside a change.
///
/// `removed` and `added` are the changed lines without `-`/`+` prefixes;
/// `truncated` says the snippet was clipped by `snippet_lines` or the byte
/// cap. Line ranges always describe the full hunk, even when the snippet is
/// clipped.
#[derive(Clone, Debug, Serialize)]
pub struct ChangeHunk {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<LineRange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<LineRange>,
    pub removed: Vec<String>,
    pub added: Vec<String>,
    pub truncated: bool,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct LineRange {
    pub start_line: u32,
    pub end_line: u32,
}

impl LineRange {
    pub fn new(start_line: u32, end_line: u32) -> Self {
        Self {
            start_line,
            end_line: end_line.max(start_line),
        }
    }

    pub fn overlaps(&self, other: &SourceRange) -> bool {
        self.start_line <= other.end_line && self.end_line >= other.start_line
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImpactKind {
    /// A rename or removal: the old name should no longer appear.
    StaleReferences,
    /// A signature change: these call sites may need updating.
    CallSites,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImpactStatus {
    ReferencesFound,
    NoReferencesFound,
    NotChecked,
}

#[derive(Clone, Debug, Serialize)]
pub struct Impact {
    pub kind: ImpactKind,
    pub status: ImpactStatus,
    /// How the search was performed: `index` (default) or `text_scan`
    /// (`--impact repo`). Both are lexical, not a type-checked reference graph.
    pub method: &'static str,
    /// The searched tree, for example `repo:worktree` or `inline:new`.
    pub scope: String,
    pub references: usize,
    /// References found outside comments and strings.
    pub code_references: usize,
    /// References found in comments or string literals.
    pub text_references: usize,
    pub sites: Vec<ImpactSite>,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImpactSite {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub excerpt: String,
    pub kind: ReferenceKind,
}

/// Whole-repo reference lookup for a symbol that is *not* part of a change.
///
/// `cdiff refs <symbol>` answers "who uses this before I edit it?" with the
/// same one-shot lexical index as `--impact indexed`. It is deliberately
/// separate from [`DiffResponse`]: no diff exists yet, so there is nothing to
/// page, and `references` is not a change property.
#[derive(Clone, Debug, Serialize)]
pub struct RefsResponse {
    pub schema_version: String,
    /// The symbol as requested, including any qualifier.
    pub symbol: String,
    /// The identifier actually searched (the leaf segment of `symbol`).
    pub pattern: String,
    pub method: &'static str,
    /// The searched tree, for example `repo:worktree`.
    pub scope: String,
    pub status: ImpactStatus,
    pub references: usize,
    pub code_references: usize,
    pub text_references: usize,
    pub sites: Vec<ImpactSite>,
    pub truncated: bool,
    /// Files actually lexed after candidate discovery.
    pub files_scanned: usize,
    /// Tracked files considered for candidate discovery.
    pub files_total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceKind {
    Code,
    Comment,
    String,
    /// A mention in a prose/document format (Markdown, JSON/YAML/TOML values,
    /// SQL comments) rather than in a code file.
    Doc,
}

/// Exact parsed/unparsed accounting for one response.
///
/// This is deliberately separate from `stats`: `stats` describes the semantic
/// work, `coverage` describes what the semantic work could see. A caller must
/// be able to prove that "no changes" does not mean "nothing was read".
#[derive(Clone, Debug, Default, Serialize)]
pub struct Coverage {
    /// Every changed file git reported (before path filters, after scope
    /// exclusions).
    pub files_seen: usize,
    /// Files with a supported language that parsed on both readable sides.
    pub files_parsed: usize,
    /// Files that were seen but produced no semantic parse. Always
    /// `files_seen - files_parsed`; kept explicit for callers.
    pub files_skipped: usize,
    /// Parsed files with syntax errors. These are parsed (reported with
    /// reduced confidence), not skipped.
    pub files_degraded: usize,
    /// Subset of `files_skipped` that is generated build output/lockfiles. A
    /// generated skip is deliberate, not an unparsed source file.
    pub generated_files: usize,
    /// Changed files listed by `--stat`. Nothing was parsed by design, so this
    /// is not `files_skipped`.
    pub manifest_only_files: usize,
    /// Bounded list of skipped files, each with a machine-readable reason.
    pub skipped: Vec<SkippedFile>,
    /// True when `skipped` was clipped by `max_skipped_files`.
    pub skipped_truncated: bool,
    /// Path filters applied to the diff.
    pub scope: Vec<String>,
    /// Changed files that the path scope excluded. Non-zero means the caller
    /// deliberately narrowed the diff; it does not mean nothing else changed.
    pub excluded_files: usize,
    /// Bounded list of the paths counted by `excluded_files`.
    pub excluded: Vec<String>,
    /// True when `excluded` was clipped.
    pub excluded_truncated: bool,
    /// True for a `--stat` response: nothing was parsed.
    pub manifest_only: bool,
    /// Where impact/reference checks looked, and how much they covered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact_scan: Option<ImpactScan>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImpactScan {
    pub scope: String,
    pub method: &'static str,
    /// Candidate files actually lexed.
    pub files_scanned: usize,
    /// Tracked files considered for candidate discovery.
    pub files_total: usize,
    pub truncated: bool,
}

impl Coverage {
    pub fn skipped(mut self, file: SkippedFile) -> Self {
        self.files_skipped += 1;
        self.skipped.push(file);
        self
    }

    /// Clip the skipped list and keep the counts exact.
    pub fn clip(mut self, max: usize) -> Self {
        if self.skipped.len() > max {
            self.skipped.truncate(max);
            self.skipped_truncated = true;
        }
        self.files_skipped = self.files_seen.saturating_sub(self.files_parsed);
        self
    }

    pub fn has_unparsed_changes(&self) -> bool {
        self.files_skipped > 0 || self.excluded_files > 0
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SkippedFile {
    pub path: String,
    pub reason: SkipReason,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    UnsupportedLanguage,
    NonUtf8,
    TooLarge,
    ReadError,
    NotRegularFile,
    /// `--stat` did not parse the file by design.
    ManifestOnly,
    /// Generated artefact skipped by default (`--include-generated` keeps it).
    Generated,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::UnsupportedLanguage => "unsupported_language",
            SkipReason::NonUtf8 => "non_utf8",
            SkipReason::TooLarge => "too_large",
            SkipReason::ReadError => "read_error",
            SkipReason::NotRegularFile => "not_regular_file",
            SkipReason::ManifestOnly => "manifest_only",
            SkipReason::Generated => "generated",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PageInfo {
    pub offset: usize,
    /// Effective page size after applying the default. `0` means unlimited.
    pub limit: usize,
    pub total: usize,
    pub returned: usize,
    pub has_more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Pagination {
    pub changes: PageInfo,
    pub container_changes: PageInfo,
    /// File rows (`file_changes`) can be paged independently of symbols.
    pub files: PageInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl PageInfo {
    pub fn page(total: usize, offset: usize, limit: usize, returned: usize) -> Self {
        let has_more = limit > 0 && offset.saturating_add(returned) < total;
        Self {
            offset,
            limit,
            total,
            returned,
            has_more,
            next_offset: has_more.then_some(offset.saturating_add(returned)),
        }
    }
}

/// A structural change to a container: a Rust `impl`/`trait` block, a
/// namespace/module or a Swift extension. Containers are reported separately
/// from declarations because moving a container moves all of its children;
/// the children are not repeated as ordinary changes.
#[derive(Clone, Debug, Serialize)]
pub struct ContainerChange {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: ChangeType,
    pub container_kind: ContainerKind,
    pub name: String,
    pub old: Option<Location>,
    pub new: Option<Location>,
    pub confidence: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence_bucket: Option<ConfidenceBucket>,
    pub evidence: Vec<String>,
    pub attributes: BTreeMap<String, Value>,
    /// Purpose of the file(s) this container lives in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<FileRole>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ChangeType {
    Add,
    Remove,
    Rename,
    Move,
    Modify,
}

impl ChangeType {
    pub fn as_str(self) -> &'static str {
        match self {
            ChangeType::Add => "add",
            ChangeType::Remove => "remove",
            ChangeType::Rename => "rename",
            ChangeType::Move => "move",
            ChangeType::Modify => "modify",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConfidenceBucket {
    High,
    Medium,
    Low,
}

impl ConfidenceBucket {
    pub fn from_score(score: f64) -> Self {
        if score >= 0.90 {
            Self::High
        } else if score >= 0.70 {
            Self::Medium
        } else {
            Self::Low
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Location {
    pub file: String,
    pub qualified_name: String,
    pub range: SourceRange,
    /// Preprocessor branch path when the declaration is conditional.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FileChange {
    #[serde(rename = "type")]
    pub kind: FileChangeType,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub confidence: f64,
    pub attributes: BTreeMap<String, Value>,
    /// Per-file line counts, present for manifest (`--stat`) entries.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insertions: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deletions: Option<usize>,
    /// What the file is for (tests, docs, migrations, config or source), so a
    /// docs-only or migration-only change is not mistaken for routine code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<FileRole>,
}

/// Coarse purpose of a changed file. This is a path heuristic, not a build
/// graph: it labels the common cases and returns `None` for unknown files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileRole {
    Source,
    Test,
    Docs,
    Migration,
    Config,
    /// Build output, lockfiles, compiled artefacts: tracked but not meant to
    /// be reviewed as source.
    Generated,
}

impl FileRole {
    pub fn as_str(self) -> &'static str {
        match self {
            FileRole::Source => "source",
            FileRole::Test => "test",
            FileRole::Docs => "docs",
            FileRole::Migration => "migration",
            FileRole::Config => "config",
            FileRole::Generated => "generated",
        }
    }
}

/// True for paths whose content is produced by a tool rather than written for
/// review. Kept deliberately conservative: lockfiles, build metadata, minified
/// bundles, source maps and generated-code directories.
pub fn is_generated(path: &str) -> bool {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(lower.as_str());
    const LOCKFILES: &[&str] = &[
        "package-lock.json",
        "npm-shrinkwrap.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "bun.lock",
        "bun.lockb",
        "cargo.lock",
        "poetry.lock",
        "pipfile.lock",
        "composer.lock",
        "gemfile.lock",
        "go.sum",
        "flake.lock",
        "packages.lock.json",
        "pubspec.lock",
        "mix.lock",
        "podfile.lock",
        "gradle.lockfile",
    ];
    if LOCKFILES.contains(&name) {
        return true;
    }
    if name.ends_with(".tsbuildinfo")
        || name.ends_with(".min.js")
        || name.ends_with(".min.css")
        || name.ends_with(".map")
        || name.ends_with(".generated.ts")
        || name.ends_with(".generated.tsx")
        || name.ends_with(".generated.js")
        || name.ends_with(".g.dart")
        || name.ends_with(".pb.go")
        || name.ends_with("_pb2.py")
        || name.ends_with("_pb2_grpc.py")
        || name.ends_with(".designer.cs")
    {
        return true;
    }
    let components: Vec<&str> = lower.split('/').collect();
    components.iter().any(|component| {
        matches!(
            *component,
            "node_modules"
                | "generated"
                | "__generated__"
                | "dist"
                | "coverage"
                | ".next"
                | ".nuxt"
        )
    })
}

/// Classify a changed path as source, test, docs, migration, config or
/// generated.
pub fn file_role(path: &str) -> Option<FileRole> {
    if path.is_empty() {
        return None;
    }
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(lower.as_str());
    let components: Vec<&str> = lower.split('/').collect();

    if components.iter().any(|component| {
        matches!(
            *component,
            "migration" | "migrations" | "migrate" | "dbmate"
        )
    }) || lower.contains("db/migrate")
    {
        return Some(FileRole::Migration);
    }
    if is_generated(path) {
        return Some(FileRole::Generated);
    }
    if lower.ends_with(".md")
        || lower.ends_with(".markdown")
        || components
            .iter()
            .any(|component| matches!(*component, "docs" | "doc"))
        || matches!(
            name,
            "readme"
                | "readme.md"
                | "changelog"
                | "changelog.md"
                | "contributing"
                | "contributing.md"
                | "license"
                | "agents.md"
        )
    {
        return Some(FileRole::Docs);
    }
    if components.iter().any(|component| {
        matches!(
            *component,
            "test" | "tests" | "__tests__" | "spec" | "specs" | "testing" | "fixtures"
        )
    }) || [".test.", ".spec.", "_test.", "_spec.", "test_", "spec_"]
        .iter()
        .any(|marker| name.contains(marker))
    {
        return Some(FileRole::Test);
    }
    if matches!(
        name.rsplit('.').next().unwrap_or(""),
        "json"
            | "jsonc"
            | "yaml"
            | "yml"
            | "toml"
            | "prisma"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "properties"
            | "lock"
    ) || name.starts_with(".env")
        || matches!(name, "dockerfile" | "makefile" | "justfile")
        || components.contains(&".github")
    {
        return Some(FileRole::Config);
    }
    if Language::from_extension(&lower).is_some() {
        return Some(FileRole::Source);
    }
    None
}

/// `up`/`down` for a paired SQL migration file, `None` otherwise.
pub fn migration_direction(path: &str) -> Option<&'static str> {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    if lower.ends_with(".up.sql") || lower.ends_with(".up.psql") {
        Some("up")
    } else if lower.ends_with(".down.sql") || lower.ends_with(".down.psql") {
        Some("down")
    } else {
        None
    }
}

/// Migration pair name without the direction and extension, for example
/// `060_watch_gsd_double` from `060_watch_gsd_double.up.sql`.
pub fn migration_name(path: &str) -> Option<String> {
    let normalized = path.replace('\\', "/");
    let name = normalized.rsplit('/').next()?;
    let lower = name.to_ascii_lowercase();
    for suffix in [".up.sql", ".down.sql", ".up.psql", ".down.psql"] {
        if lower.ends_with(suffix) {
            return Some(name[..name.len() - suffix.len()].to_string());
        }
    }
    None
}

/// Attach `direction` and the `migration` pair descriptor to a change or file
/// change when the path is a paired up/down migration.
pub fn annotate_migration(attributes: &mut BTreeMap<String, Value>, path: &str) {
    let Some(direction) = migration_direction(path) else {
        return;
    };
    attributes.insert(
        "direction".to_string(),
        Value::String(direction.to_string()),
    );
    if let Some(name) = migration_name(path) {
        attributes.insert(
            "migration".to_string(),
            json!({"name": name, "direction": direction}),
        );
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FileChangeType {
    Add,
    Remove,
    Rename,
    Move,
    /// Present in manifest (`--stat`) responses for every modified file.
    Modify,
}

#[derive(Clone, Debug, Serialize)]
pub struct DependencyChange {
    pub file: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ChangeCounts {
    pub add: usize,
    pub remove: usize,
    pub rename: usize,
    pub moved: usize,
    pub modify: usize,
    pub breaking: usize,
    /// Number of container changes; counted separately from symbol changes.
    pub containers: usize,
}

impl ChangeCounts {
    pub fn from_changes(changes: &[Change]) -> Self {
        let mut counts = Self::default();
        for change in changes {
            match change.kind {
                ChangeType::Add => counts.add += 1,
                ChangeType::Remove => counts.remove += 1,
                ChangeType::Rename => counts.rename += 1,
                ChangeType::Move => counts.moved += 1,
                ChangeType::Modify => counts.modify += 1,
            }
            if change
                .attributes
                .get("breaking")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                counts.breaking += 1;
            }
        }
        counts
    }

    pub fn with_containers(mut self, container_changes: &[ContainerChange]) -> Self {
        self.containers = container_changes.len();
        self
    }
}

/// One symbol-kind bucket in a diff aggregate.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct KindAggregate {
    pub kind: SymbolKind,
    pub changes: usize,
    pub breaking: usize,
}

/// One file-role bucket in a diff aggregate.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RoleAggregate {
    pub role: FileRole,
    pub changes: usize,
    pub breaking: usize,
}

/// One group in the primary digest projection.
#[derive(Clone, Debug, Default, Serialize)]
pub struct GroupAggregate {
    /// File path, role or symbol kind, depending on `group_by`.
    pub key: String,
    pub changes: usize,
    pub breaking: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<FileRole>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<KindAggregate>,
}

/// Whole-set aggregates computed before paging. This is what makes a compact
/// digest possible when `changes` itself is paged or suppressed.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Aggregates {
    /// Semantic changes in the whole filtered set, not just the returned page.
    pub changes: usize,
    /// Every changed file the diff saw. This is `coverage.files_seen`, not the
    /// number of files that survived a kind/public/generated filter.
    pub files_seen: usize,
    /// Distinct files with at least one change after filters.
    pub files_with_changes: usize,
    /// Deprecated schema-1.3 alias for `files_with_changes`.
    pub files: usize,
    pub breaking: usize,
    pub group_by: &'static str,
    pub by_role: Vec<RoleAggregate>,
    pub by_kind: Vec<KindAggregate>,
    /// Primary projection selected by `--group-by`.
    pub groups: Vec<GroupAggregate>,
    pub groups_truncated: bool,
}

/// Aggregate the full change set before pagination. `max_groups` bounds only
/// the primary `groups` projection; `by_kind`/`by_role` are bounded by their
/// small cardinality and always returned whole.
pub fn compute_aggregates(
    changes: &[Change],
    group_by: GroupBy,
    max_groups: usize,
    files_seen: usize,
) -> Aggregates {
    let mut by_kind: BTreeMap<SymbolKind, (usize, usize)> = BTreeMap::new();
    let mut by_role: BTreeMap<FileRole, (usize, usize)> = BTreeMap::new();
    let mut files: BTreeMap<String, FileAggregateState> = BTreeMap::new();
    let mut breaking_total = 0usize;
    for change in changes {
        let breaking = change
            .attributes
            .get("breaking")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if breaking {
            breaking_total += 1;
        }
        let kind = by_kind.entry(change.symbol_kind).or_default();
        kind.0 += 1;
        kind.1 += usize::from(breaking);
        if let Some(role) = change.role {
            let role = by_role.entry(role).or_default();
            role.0 += 1;
            role.1 += usize::from(breaking);
        }
        let file = change
            .new
            .as_ref()
            .or(change.old.as_ref())
            .map(|location| location.file.clone())
            .unwrap_or_default();
        let state = files.entry(file).or_default();
        state.changes += 1;
        state.breaking += usize::from(breaking);
        if state.role.is_none() {
            state.role = change.role;
        }
        let kind = state.kinds.entry(change.symbol_kind).or_default();
        *kind += 1;
    }

    let mut by_kind: Vec<KindAggregate> = by_kind
        .into_iter()
        .map(|(kind, (changes, breaking))| KindAggregate {
            kind,
            changes,
            breaking,
        })
        .collect();
    by_kind.sort_by(|left, right| {
        right
            .changes
            .cmp(&left.changes)
            .then_with(|| left.kind.as_str().cmp(right.kind.as_str()))
    });
    let mut by_role: Vec<RoleAggregate> = by_role
        .into_iter()
        .map(|(role, (changes, breaking))| RoleAggregate {
            role,
            changes,
            breaking,
        })
        .collect();
    by_role.sort_by(|left, right| {
        right
            .changes
            .cmp(&left.changes)
            .then_with(|| left.role.as_str().cmp(right.role.as_str()))
    });

    let distinct_files = files.len();
    let mut groups: Vec<GroupAggregate> = match group_by {
        GroupBy::Kind => by_kind
            .iter()
            .map(|kind| GroupAggregate {
                key: kind.kind.as_str().to_string(),
                changes: kind.changes,
                breaking: kind.breaking,
                role: None,
                kinds: Vec::new(),
            })
            .collect(),
        GroupBy::Role => by_role
            .iter()
            .map(|role| GroupAggregate {
                key: role.role.as_str().to_string(),
                changes: role.changes,
                breaking: role.breaking,
                role: Some(role.role),
                kinds: Vec::new(),
            })
            .collect(),
        GroupBy::File => files
            .into_iter()
            .map(|(file, state)| GroupAggregate {
                key: file,
                changes: state.changes,
                breaking: state.breaking,
                role: state.role,
                kinds: state
                    .kinds
                    .into_iter()
                    .map(|(kind, changes)| KindAggregate {
                        kind,
                        changes,
                        breaking: 0,
                    })
                    .collect(),
            })
            .collect(),
    };
    // Groups are keyed; sort by size so the noisy files come first.
    groups.sort_by(|left, right| {
        right
            .changes
            .cmp(&left.changes)
            .then_with(|| left.key.cmp(&right.key))
    });
    let groups_truncated = groups.len() > max_groups;
    if groups_truncated {
        groups.truncate(max_groups);
    }
    Aggregates {
        changes: changes.len(),
        files_seen,
        files_with_changes: distinct_files,
        files: distinct_files,
        breaking: breaking_total,
        group_by: group_by.as_str(),
        by_role,
        by_kind,
        groups,
        groups_truncated,
    }
}

#[derive(Default)]
struct FileAggregateState {
    changes: usize,
    breaking: usize,
    role: Option<FileRole>,
    kinds: BTreeMap<SymbolKind, usize>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
}

impl RiskLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            RiskLevel::Low => "low",
            RiskLevel::Medium => "medium",
            RiskLevel::High => "high",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Risk {
    pub level: RiskLevel,
    pub reasons: Vec<String>,
}

impl Risk {
    pub fn assess(
        counts: &ChangeCounts,
        changes: &[Change],
        container_changes: &[ContainerChange],
        warnings: &[Warning],
    ) -> Self {
        let mut reasons = Vec::new();
        let mut high = false;
        let mut medium = false;

        if counts.breaking > 0 {
            high = true;
            reasons.push("breaking_public_change".to_string());
        }
        if container_changes.iter().any(|change| {
            change
                .attributes
                .get("breaking")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        }) {
            high = true;
            reasons.push("breaking_public_container_change".to_string());
        }
        if warnings
            .iter()
            .any(|warning| warning.code == "parse_degraded")
        {
            high = true;
            reasons.push("parse_degraded".to_string());
        }
        if changes.iter().any(|change| {
            change
                .attributes
                .get("ambiguous")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        }) {
            medium = true;
            reasons.push("ambiguous_candidates".to_string());
        }
        if changes.iter().any(|change| change.confidence < 0.85) {
            medium = true;
            reasons.push("low_confidence_matches".to_string());
        }

        let level = if high {
            RiskLevel::High
        } else if medium {
            RiskLevel::Medium
        } else {
            RiskLevel::Low
        };
        if reasons.is_empty() {
            reasons.push(if changes.is_empty() && container_changes.is_empty() {
                "no_semantic_changes".to_string()
            } else {
                "no_high_risk_evidence".to_string()
            });
        }
        reasons.sort();
        reasons.dedup();
        Self { level, reasons }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Stats {
    pub files_changed: usize,
    pub lines_changed: usize,
    pub diff_hunks: usize,
    pub semantic_changes: usize,
    pub container_changes: usize,
    /// Number of `file_changes` rows (add/remove/rename/move/modify).
    pub file_changes: usize,
    /// Changed files that produced a semantic parse. Compare with
    /// `files_changed` and `coverage.files_skipped`.
    pub files_parsed: usize,
    /// Changed files that produced no semantic parse.
    pub files_skipped: usize,
    /// Added/removed lines across all changed files, when the transport can
    /// report them cheaply (`--stat` and git ranges).
    pub insertions: usize,
    pub deletions: usize,
    pub latency_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timings: Option<Timings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<CacheStats>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Timings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parse_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub impact_ms: Option<f64>,
    /// Time spent computing hunks/snippets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub render_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CacheStats {
    pub hit: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entries: Option<usize>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Warning {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
}

impl Warning {
    pub fn parse_degraded(file: &str) -> Self {
        Self::parse_degraded_with(file, None)
    }

    /// Include the parser's own explanation (for example a line:column) when
    /// the adapter supplied one.
    pub fn parse_degraded_with(file: &str, detail: Option<&str>) -> Self {
        let message = match detail.map(str::trim).filter(|detail| !detail.is_empty()) {
            Some(detail) => format!("{detail}; semantic matches are capped below the high-confidence bucket"),
            None => format!(
                "parser reported syntax errors or an incomplete parse in {file}; semantic matches are capped below the high-confidence bucket"
            ),
        };
        Self {
            code: "parse_degraded".to_string(),
            message,
            file: Some(file.to_string()),
            symbol: None,
        }
    }
}

impl DiffResponse {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        language: Language,
        mode: EffectiveMode,
        changes: Vec<Change>,
        container_changes: Vec<ContainerChange>,
        file_changes: Vec<FileChange>,
        dependency_changes: Vec<DependencyChange>,
        mut stats: Stats,
        warnings: Vec<Warning>,
    ) -> Self {
        stats.container_changes = container_changes.len();
        stats.semantic_changes = changes.len();
        stats.file_changes = file_changes.len();
        let coverage = Coverage::default();
        let summary = build_summary(
            changes.len(),
            container_changes.len(),
            stats.file_changes,
            stats.files_changed,
            stats.lines_changed,
            &coverage,
        );
        let counts = ChangeCounts::from_changes(&changes).with_containers(&container_changes);
        let mut risk = Risk::assess(&counts, &changes, &container_changes, &warnings);
        if stats.file_changes > 0 {
            risk.reasons
                .retain(|reason| reason != "no_semantic_changes");
            if risk.reasons.is_empty() {
                risk.reasons.push("no_high_risk_evidence".to_string());
            }
        }
        Self {
            schema_version: SCHEMA_VERSION.to_string(),
            engine: EngineInfo::current(),
            language: language.as_str().to_string(),
            mode,
            detail: Detail::Full,
            changes,
            container_changes,
            file_changes,
            dependency_changes,
            summary,
            commit: None,
            counts,
            risk,
            stats,
            warnings,
            coverage,
            aggregates: None,
            pagination: None,
        }
    }

    /// Attach whole-set aggregates computed before paging.
    pub fn with_aggregates(mut self, aggregates: Aggregates) -> Self {
        self.aggregates = Some(aggregates);
        self
    }

    /// Record exact coverage, then refresh the summary and risk reasons so a
    /// skipped file can never look like "nothing changed".
    pub fn with_coverage(mut self, coverage: Coverage) -> Self {
        self.coverage = coverage;
        self.stats.files_parsed = self.coverage.files_parsed;
        self.stats.files_skipped = self.coverage.files_skipped;
        if self.coverage.files_seen > 0 {
            self.stats.files_changed = self.coverage.files_seen;
        }
        self.summary = build_summary(
            self.stats.semantic_changes.max(self.changes.len()),
            self.stats
                .container_changes
                .max(self.container_changes.len()),
            self.stats.file_changes.max(self.file_changes.len()),
            self.stats.files_changed,
            self.stats.lines_changed,
            &self.coverage,
        );
        if self.coverage.files_skipped > self.coverage.generated_files {
            self.risk
                .reasons
                .retain(|reason| reason != "no_semantic_changes");
            self.risk.reasons.push("unparsed_changed_files".to_string());
            if self.risk.level == RiskLevel::Low {
                self.risk.level = RiskLevel::Medium;
            }
        }
        if self.coverage.generated_files > 0 {
            self.risk
                .reasons
                .push("generated_files_skipped".to_string());
        }
        if self.coverage.excluded_files > 0 {
            self.risk
                .reasons
                .push("path_scope_excluded_files".to_string());
            if self.risk.level == RiskLevel::Low {
                self.risk.level = RiskLevel::Medium;
            }
        }
        self.risk.reasons.sort();
        self.risk.reasons.dedup();
        self
    }

    /// Record a manifest-only response. Nothing was parsed, so no semantic
    /// claim may be made.
    pub fn as_manifest(mut self, coverage: Coverage) -> Self {
        self.detail = Detail::Manifest;
        self.coverage = coverage;
        self.coverage.manifest_only = true;
        self.coverage.manifest_only_files = self.coverage.files_seen;
        self.coverage.files_skipped = 0;
        self.coverage.skipped.clear();
        self.coverage.skipped_truncated = false;
        self.stats.files_parsed = 0;
        self.stats.files_skipped = 0;
        self.summary = build_summary(
            0,
            0,
            self.file_changes.len(),
            self.stats.files_changed,
            self.stats.lines_changed,
            &self.coverage,
        );
        self.risk
            .reasons
            .retain(|reason| reason != "no_semantic_changes" && reason != "no_high_risk_evidence");
        self.risk
            .reasons
            .push("manifest_only_no_semantic_analysis".to_string());
        if self.coverage.files_seen > 0 && self.risk.level == RiskLevel::Low {
            self.risk.level = RiskLevel::Medium;
        }
        self.risk.reasons.sort();
        self.risk.reasons.dedup();
        self
    }
}

pub fn build_summary(
    semantic_changes: usize,
    container_changes: usize,
    file_changes: usize,
    files_changed: usize,
    lines_changed: usize,
    coverage: &Coverage,
) -> String {
    if files_changed == 0
        && coverage.files_seen == 0
        && semantic_changes == 0
        && container_changes == 0
        && file_changes == 0
    {
        return "No changed files".to_string();
    }
    if coverage.manifest_only {
        return format!(
            "Manifest only: {} changed, {}; nothing parsed, no semantic claims",
            files_label(files_changed),
            lines_label(lines_changed),
        );
    }
    let mut parts = Vec::new();
    if semantic_changes > 0 {
        parts.push(if semantic_changes == 1 {
            "1 semantic change".to_string()
        } else {
            format!("{semantic_changes} semantic changes")
        });
    }
    if container_changes > 0 {
        parts.push(if container_changes == 1 {
            "1 container change".to_string()
        } else {
            format!("{container_changes} container changes")
        });
    }
    if file_changes > 0 {
        parts.push(if file_changes == 1 {
            "1 file change".to_string()
        } else {
            format!("{file_changes} file changes")
        });
    }
    if parts.is_empty() {
        let mut text = if coverage.files_parsed == 0 && files_changed > 0 {
            format!(
                "No semantic claim: 0 of {} parsed; coverage is insufficient",
                files_label(files_changed)
            )
        } else {
            format!(
                "No semantic changes found in {} parsed",
                files_label(coverage.files_parsed)
            )
        };
        if coverage.files_skipped > 0 && !coverage.manifest_only {
            let unparsed = coverage
                .files_skipped
                .saturating_sub(coverage.generated_files);
            if unparsed > 0 {
                text.push_str(&format!(
                    "; {} unparsed and not analyzed (see coverage)",
                    files_label(unparsed)
                ));
            }
            if coverage.generated_files > 0 {
                text.push_str(&format!(
                    "; {} generated skipped",
                    files_label(coverage.generated_files)
                ));
            }
        }
        text.push_str(&format!(" ({} changed)", lines_label(lines_changed)));
        if coverage.excluded_files > 0 {
            text.push_str(&format!(
                "; {} outside the path scope",
                files_label(coverage.excluded_files)
            ));
        }
        return text;
    }
    let mut text = format!(
        "{} across {} ({} changed)",
        parts.join(", "),
        files_label(files_changed),
        lines_label(lines_changed)
    );
    if coverage.files_skipped > 0 {
        let unparsed = coverage
            .files_skipped
            .saturating_sub(coverage.generated_files);
        if unparsed > 0 {
            text.push_str(&format!(
                "; {} unparsed (see coverage)",
                files_label(unparsed)
            ));
        }
        if coverage.generated_files > 0 {
            text.push_str(&format!(
                "; {} generated skipped",
                files_label(coverage.generated_files)
            ));
        }
    }
    if coverage.excluded_files > 0 {
        text.push_str(&format!(
            "; {} outside the path scope",
            files_label(coverage.excluded_files)
        ));
    }
    text
}

fn lines_label(lines: usize) -> String {
    if lines == 1 {
        "1 line".to_string()
    } else {
        format!("{lines} lines")
    }
}

fn files_label(files: usize) -> String {
    if files == 1 {
        "1 file".to_string()
    } else {
        format!("{files} files")
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ErrorResponse {
    pub error: ErrorBody,
}

#[derive(Clone, Debug, Serialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl ErrorResponse {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            error: ErrorBody {
                code: code.into(),
                message: message.into(),
                details: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        annotate_migration, file_role, is_generated, migration_direction, migration_name, FileRole,
    };

    #[test]
    fn file_roles_classify_the_common_paths() {
        assert_eq!(file_role("src/api.ts"), Some(FileRole::Source));
        assert_eq!(
            file_role("crates/sd-core/src/lib.rs"),
            Some(FileRole::Source)
        );
        assert_eq!(file_role("src/api.test.ts"), Some(FileRole::Test));
        assert_eq!(file_role("tests/fixtures/a.py"), Some(FileRole::Test));
        assert_eq!(
            file_role("fixtures/languages/toml/format/new.toml"),
            Some(FileRole::Test)
        );
        assert_eq!(file_role("__tests__/App.tsx"), Some(FileRole::Test));
        assert_eq!(file_role("README.md"), Some(FileRole::Docs));
        assert_eq!(file_role("fixtures/README.md"), Some(FileRole::Docs));
        assert_eq!(file_role("tests/README.md"), Some(FileRole::Docs));
        assert_eq!(file_role("prisma/schema.prisma"), Some(FileRole::Config));
        assert_eq!(file_role("docs/agents.md"), Some(FileRole::Docs));
        assert_eq!(
            file_role("db/migrate/20240101_add_users.sql"),
            Some(FileRole::Migration)
        );
        assert_eq!(
            file_role("migrations/001_init.sql"),
            Some(FileRole::Migration)
        );
        assert_eq!(file_role("Cargo.toml"), Some(FileRole::Config));
        assert_eq!(file_role("config/app.yaml"), Some(FileRole::Config));
        assert_eq!(file_role("package.json"), Some(FileRole::Config));
        assert_eq!(file_role("package-lock.json"), Some(FileRole::Generated));
        assert_eq!(file_role("Cargo.lock"), Some(FileRole::Generated));
        assert_eq!(file_role("dist/app.js"), Some(FileRole::Generated));
        assert!(is_generated("mcp/package-lock.json"));
        assert!(is_generated("tsconfig.tsbuildinfo"));
        assert!(!is_generated("src/app.ts"));
        assert_eq!(
            file_role(".github/workflows/ci.yml"),
            Some(FileRole::Config)
        );
        assert_eq!(file_role("notes.txt"), None);
        assert_eq!(file_role(""), None);
    }

    #[test]
    fn paired_migrations_are_labelled_up_or_down() {
        assert_eq!(
            migration_direction("db/migrations/060_watch_gsd_double.up.sql"),
            Some("up")
        );
        assert_eq!(
            migration_direction("db/migrations/060_watch_gsd_double.down.sql"),
            Some("down")
        );
        assert_eq!(migration_direction("db/migrations/001_init.sql"), None);
        assert_eq!(
            migration_name("db/migrations/060_watch_gsd_double.up.sql").as_deref(),
            Some("060_watch_gsd_double")
        );
        let mut attributes = std::collections::BTreeMap::new();
        annotate_migration(&mut attributes, "db/migrations/060_watch_gsd_double.up.sql");
        assert_eq!(attributes["direction"], "up");
        assert_eq!(attributes["migration"]["name"], "060_watch_gsd_double");
    }
}
