//! Diff-aware context packing.
//!
//! The packer starts from semantic changes when a git revision is available
//! (via cdiff), then adds callers, tests and task-matched declarations. A raw
//! unified diff is accepted as a lexical fallback and is labelled as such.
//! Every candidate carries a reason; every response carries a coverage ledger.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use alain_core::{
    estimate_tokens, split_terms, task_terms, task_terms_weighted, task_text, ChangedFileSummary,
    ChangedSummary, ChangedSymbolSummary, ContextCoverage, ContextItem, ContextRequest,
    ContextResponse, ContextStats, ContextSymbol, EvidenceStrength, EvidenceSummary, FileRole,
    Index, IndexedSymbol, OmittedItem, ParseState, ResolvedRevision, RevisionSpec, TaskTerm,
};
use anyhow::{Context, Result};
use rayon::prelude::*;
use sd_core::schema::{
    Detail, DiffRequest, DiffResponse, FileChangeType, ImpactMode, Options, RequestSource,
};
use sd_engine::Engine;
use sd_git::GitRepo;

use crate::git;
use crate::query::{self, coverage_notes};

#[derive(Clone, Debug)]
pub struct ChangedSymbolInfo {
    pub name: String,
    pub kind: String,
    pub change: String,
    pub path: Option<String>,
}

#[derive(Clone, Debug)]
struct DiffFile {
    path: String,
    old_path: Option<String>,
    change: String,
    ranges: Vec<(u32, u32)>,
}

struct ChangeContext {
    summary: ChangedSummary,
    changed_files: BTreeSet<String>,
    changed_symbols: Vec<ChangedSymbolInfo>,
    diff_ranges: BTreeMap<String, Vec<(u32, u32)>>,
}

fn file_change_str(kind: FileChangeType) -> &'static str {
    match kind {
        FileChangeType::Add => "add",
        FileChangeType::Remove => "remove",
        FileChangeType::Rename => "rename",
        FileChangeType::Move => "move",
        FileChangeType::Modify => "modify",
    }
}

fn semantic_options() -> Options {
    Options {
        detail: Detail::Full,
        snippets: false,
        impact: ImpactMode::Off,
        limit: 0,
        offset: 0,
        ..Options::default()
    }
}

fn execute_cdiff(root: &Path, resolved: &ResolvedRevision) -> Result<DiffResponse> {
    let request = DiffRequest {
        source: RequestSource::Git {
            repo: root.to_string_lossy().to_string(),
            from: Some(resolved.from.clone()),
            to: Some(resolved.to.clone()),
            revspec: None,
            staged: false,
            base: None,
            merge_base: resolved.merge_base,
            paths: Vec::new(),
        },
        options: semantic_options(),
    };
    Engine::execute(request).map_err(|error| anyhow::anyhow!("cdiff failed: {error}"))
}

fn from_semantic(root: &Path, resolved: &ResolvedRevision) -> Result<ChangeContext> {
    let response = execute_cdiff(root, resolved)?;
    // cdiff's `file_changes` rows only carry add/delete/rename/move; the full
    // file list comes from git's --name-status, the same way cdiff's manifest
    // counts files. This keeps "changed files" honest for ordinary edits.
    let git_repo = GitRepo::open(root).context("failed to open git for changed-file listing")?;
    let changed_entries = git_repo
        .changed_file_entries(&resolved.from, &resolved.to, resolved.merge_base)
        .context("failed to list changed files")?;
    let mut summary = ChangedSummary {
        revision: Some(resolved.clone()),
        source: "cdiff".to_string(),
        file_count: changed_entries.len(),
        symbol_count: response.changes.len(),
        files: Vec::new(),
        symbols: Vec::new(),
        by_type: BTreeMap::new(),
        lists_truncated: false,
        warnings: response
            .warnings
            .iter()
            .map(|warning| warning.message.clone())
            .take(4)
            .collect(),
    };
    let mut changed_files = BTreeSet::new();
    for entry in &changed_entries {
        let old_path = entry.old_path.clone();
        let new_path = entry.new_path.clone();
        let path = new_path
            .clone()
            .or_else(|| old_path.clone())
            .unwrap_or_default();
        if path.is_empty() {
            continue;
        }
        let role_path = new_path
            .as_deref()
            .or(old_path.as_deref())
            .unwrap_or_default()
            .to_string();
        let kind = response
            .file_changes
            .iter()
            .find(|file| file.old_path == old_path && file.new_path == new_path)
            .map(|file| file_change_str(file.kind))
            .unwrap_or("modify");
        changed_files.insert(path.clone());
        summary.files.push(ChangedFileSummary {
            path,
            old_path,
            change: kind.to_string(),
            role: Some(FileRole::from_path(&role_path)),
        });
    }
    let mut changed_symbols = Vec::new();
    for change in &response.changes {
        let path = change
            .new
            .as_ref()
            .map(|location| location.file.clone())
            .or_else(|| change.old.as_ref().map(|location| location.file.clone()));
        let old_path = change.old.as_ref().map(|location| location.file.clone());
        if let Some(path) = &path {
            changed_files.insert(path.clone());
        }
        let kind = change.symbol_kind.as_str().to_string();
        let change_type = change.kind.as_str().to_string();
        *summary.by_type.entry(change_type.clone()).or_insert(0) += 1;
        changed_symbols.push(ChangedSymbolInfo {
            name: change.name.clone(),
            kind: kind.clone(),
            change: change_type.clone(),
            path: path.clone(),
        });
        summary.symbols.push(ChangedSymbolSummary {
            name: change.name.clone(),
            kind,
            change: change_type,
            path,
            old_path,
            confidence: change.confidence,
        });
    }
    Ok(ChangeContext {
        summary,
        changed_files,
        changed_symbols,
        diff_ranges: BTreeMap::new(),
    })
}

fn parse_diff_path(raw: &str) -> Option<String> {
    let raw = raw.split('\t').next().unwrap_or(raw).trim();
    let raw = raw.trim_matches('"');
    if raw == "/dev/null" {
        return None;
    }
    let raw = raw
        .strip_prefix("a/")
        .or_else(|| raw.strip_prefix("b/"))
        .unwrap_or(raw);
    if raw.is_empty() {
        None
    } else {
        Some(raw.to_string())
    }
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@")?;
    let end = rest.find("@@")?;
    let section = &rest[..end];
    for token in section.split_whitespace() {
        if let Some(plus) = token.strip_prefix('+') {
            let mut parts = plus.split(',');
            let start: u32 = parts.next()?.parse().ok()?;
            let count: u32 = parts
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(1);
            return Some((start, count));
        }
    }
    None
}

fn merge_ranges(mut ranges: Vec<(u32, u32)>) -> Vec<(u32, u32)> {
    ranges.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (start, end) in ranges {
        if start == 0 && end == 0 {
            continue;
        }
        match merged.last_mut() {
            Some((_, last_end)) if start <= last_end.saturating_add(1) => {
                *last_end = (*last_end).max(end);
            }
            _ => merged.push((start, end)),
        }
    }
    merged
}

fn lexical_diff(input: &str) -> Vec<DiffFile> {
    let mut files = Vec::new();
    let mut old_path: Option<String> = None;
    let mut new_path: Option<String> = None;
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut started = false;

    let flush = |files: &mut Vec<DiffFile>,
                 old_path: &mut Option<String>,
                 new_path: &mut Option<String>,
                 ranges: &mut Vec<(u32, u32)>| {
        let merged = merge_ranges(std::mem::take(ranges));
        let path = new_path.clone().or_else(|| old_path.clone());
        if let Some(path) = path {
            let change = if new_path.is_none() {
                "remove"
            } else if old_path.is_none() {
                "add"
            } else {
                "modify"
            };
            files.push(DiffFile {
                path,
                old_path: old_path.clone(),
                change: change.to_string(),
                ranges: merged,
            });
        }
        *old_path = None;
        *new_path = None;
    };

    for line in input.lines() {
        if line.starts_with("diff --git ") {
            if started {
                flush(&mut files, &mut old_path, &mut new_path, &mut ranges);
            }
            started = true;
            continue;
        }
        started = true;
        if let Some(rest) = line.strip_prefix("--- ") {
            old_path = parse_diff_path(rest);
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            new_path = parse_diff_path(rest);
        } else if line.starts_with("@@") {
            if let Some((start, count)) = parse_hunk_header(line) {
                if count > 0 {
                    ranges.push((start, start.saturating_add(count).saturating_sub(1)));
                }
            }
        }
    }
    if started {
        flush(&mut files, &mut old_path, &mut new_path, &mut ranges);
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    files
}

fn from_diff(index: &Index, input: &str) -> ChangeContext {
    let files = lexical_diff(input);
    let mut summary = ChangedSummary {
        revision: None,
        source: "diff".to_string(),
        file_count: files.len(),
        ..ChangedSummary::default()
    };
    let mut changed_files = BTreeSet::new();
    let mut diff_ranges = BTreeMap::new();
    let mut changed_symbols = Vec::new();
    let mut symbols: Vec<ChangedSymbolSummary> = Vec::new();
    for file in &files {
        changed_files.insert(file.path.clone());
        diff_ranges.insert(file.path.clone(), file.ranges.clone());
        summary.files.push(ChangedFileSummary {
            path: file.path.clone(),
            old_path: file.old_path.clone(),
            change: file.change.clone(),
            role: Some(FileRole::from_path(&file.path)),
        });
        let Some(file_id) = index.file_id(&file.path) else {
            continue;
        };
        let mut overlapping = BTreeSet::new();
        for symbol in index.symbols_in_file(file_id) {
            if file
                .ranges
                .iter()
                .any(|(start, end)| symbol.start_line <= *end && symbol.end_line >= *start)
            {
                overlapping.insert(symbol.id);
            }
        }
        for id in overlapping {
            if let Some(symbol) = index.symbol(id) {
                let path = Some(file.path.clone());
                let change = "modify".to_string();
                changed_symbols.push(ChangedSymbolInfo {
                    name: symbol.name.clone(),
                    kind: symbol.kind.clone(),
                    change: change.clone(),
                    path: path.clone(),
                });
                symbols.push(ChangedSymbolSummary {
                    name: symbol.name.clone(),
                    kind: symbol.kind.clone(),
                    change,
                    path,
                    old_path: None,
                    confidence: 0.5,
                });
            }
        }
        summary.symbol_count = symbols.len();
        summary.by_type.insert("modify".into(), symbols.len());
    }
    summary.symbol_count = symbols.len();
    summary.symbols = symbols;
    ChangeContext {
        summary,
        changed_files,
        changed_symbols,
        diff_ranges,
    }
}

/// `alain changed` / MCP `changed` surface. Uses cdiff for semantic changes.
pub fn changed(root: &Path, spec: &RevisionSpec) -> Result<ChangedSummary> {
    let resolved = git::resolve_revision(root, spec)?;
    let context = from_semantic(root, &resolved)?;
    let mut summary = context.summary;
    truncate_summary(&mut summary, 200, 400);
    Ok(summary)
}

fn truncate_summary(summary: &mut ChangedSummary, max_files: usize, max_symbols: usize) {
    if summary.files.len() > max_files {
        summary.files.truncate(max_files);
        summary.lists_truncated = true;
    }
    if summary.symbols.len() > max_symbols {
        summary.symbols.truncate(max_symbols);
        summary.lists_truncated = true;
    }
}

#[derive(Clone)]
struct Candidate {
    id: String,
    path: String,
    file_id: u32,
    symbol_id: Option<u32>,
    start_line: u32,
    end_line: u32,
    reasons: BTreeMap<String, EvidenceStrength>,
    score: u32,
    is_changed: bool,
    is_test: bool,
    references: usize,
    anchor: u32,
}

impl Candidate {
    fn for_symbol(
        index: &Index,
        symbol: &IndexedSymbol,
        score: u32,
        reason: String,
        evidence: EvidenceStrength,
    ) -> Option<Self> {
        let file = index.file(symbol.file_id)?;
        let mut reasons = BTreeMap::new();
        reasons.insert(reason, evidence);
        Some(Self {
            id: format!("sym:{}", symbol.id),
            path: file.path.clone(),
            file_id: symbol.file_id,
            symbol_id: Some(symbol.id),
            start_line: symbol.start_line,
            end_line: symbol.end_line,
            reasons,
            score,
            is_changed: false,
            is_test: file.role.is_test(),
            references: 0,
            anchor: symbol.start_line,
        })
    }

    fn for_file(
        index: &Index,
        file_id: u32,
        anchor: u32,
        score: u32,
        reason: String,
        evidence: EvidenceStrength,
    ) -> Option<Self> {
        let file = index.file(file_id)?;
        let mut reasons = BTreeMap::new();
        reasons.insert(reason, evidence);
        Some(Self {
            id: format!("file:{file_id}"),
            path: file.path.clone(),
            file_id,
            symbol_id: None,
            start_line: anchor.max(1),
            end_line: file.lines.max(1),
            reasons,
            score,
            is_changed: false,
            is_test: file.role.is_test(),
            references: 0,
            anchor: anchor.max(1),
        })
    }

    fn merge(&mut self, other: Candidate) {
        for (reason, strength) in other.reasons {
            self.reasons
                .entry(reason)
                .and_modify(|existing| {
                    if evidence_rank(strength) > evidence_rank(*existing) {
                        *existing = strength;
                    }
                })
                .or_insert(strength);
        }
        self.score = self.score.max(other.score);
        self.is_changed |= other.is_changed;
        self.is_test |= other.is_test;
        self.references = self.references.max(other.references);
        if other.anchor > 0 && self.anchor == 0 {
            self.anchor = other.anchor;
        }
    }
}

fn evidence_rank(strength: EvidenceStrength) -> u8 {
    match strength {
        EvidenceStrength::Confirmed => 4,
        EvidenceStrength::Lexical => 3,
        EvidenceStrength::Inferred => 2,
        EvidenceStrength::Unknown => 1,
    }
}

fn merge_candidate(map: &mut HashMap<String, Candidate>, candidate: Option<Candidate>) {
    if let Some(candidate) = candidate {
        match map.get_mut(&candidate.id) {
            Some(existing) => existing.merge(candidate),
            None => {
                map.insert(candidate.id.clone(), candidate);
            }
        }
    }
}

fn code_ref_count(index: &Index, symbol: &IndexedSymbol) -> usize {
    let Some(name_id) = index.name_id(&symbol.name) else {
        return 0;
    };
    index
        .refs_for_name_id(name_id)
        .filter(|site| {
            site.kind == alain_core::RefKind::Code
                && !(site.file_id == symbol.file_id && symbol.contains_line(site.line))
        })
        .count()
}

fn add_consumers(
    index: &Index,
    candidates: &mut HashMap<String, Candidate>,
    symbol: &IndexedSymbol,
    base_score: u32,
    include_tests: bool,
    test_boost: u32,
) {
    let Some(name_id) = index.name_id(&symbol.name) else {
        return;
    };
    let mut added = 0usize;
    for site in index.refs_for_name_id(name_id) {
        if site.kind != alain_core::RefKind::Code {
            continue;
        }
        if site.file_id == symbol.file_id && symbol.contains_line(site.line) {
            continue;
        }
        let Some(file) = index.file(site.file_id) else {
            continue;
        };
        if file.role.is_test() && !include_tests {
            continue;
        }
        if let Some(enclosing) = index.enclosing_symbol(site.file_id, site.line) {
            let score = if file.role.is_test() {
                base_score + test_boost
            } else {
                base_score
            };
            let reason = if file.role.is_test() {
                format!("test referencing {}", symbol.name)
            } else {
                format!("call site of {}", symbol.name)
            };
            let mut candidate =
                Candidate::for_symbol(index, enclosing, score, reason, EvidenceStrength::Lexical);
            if let Some(candidate) = candidate.as_mut() {
                candidate.is_changed = false;
                candidate.references = code_ref_count(index, enclosing);
                candidate.anchor = site.line;
                candidate.reasons.insert(
                    format!("{} at {}:{}", symbol.name, file.path, site.line),
                    EvidenceStrength::Lexical,
                );
            }
            merge_candidate(candidates, candidate);
        } else if file.role.is_test()
            || (base_score >= 300 && index.symbols_in_file(site.file_id).next().is_none())
        {
            let score = if file.role.is_test() {
                base_score + test_boost.saturating_sub(80)
            } else {
                base_score.saturating_sub(80)
            };
            let reason = if file.role.is_test() {
                format!("test file referencing {}", symbol.name)
            } else {
                format!("file referencing {}", symbol.name)
            };
            let mut candidate = Candidate::for_file(
                index,
                site.file_id,
                site.line,
                score,
                reason,
                EvidenceStrength::Lexical,
            );
            if let Some(candidate) = candidate.as_mut() {
                candidate.references = 1;
            }
            merge_candidate(candidates, candidate);
        }
        added += 1;
        if added >= 160 {
            break;
        }
    }
}

/// Score one declaration for the task. `None` means no term matched.
fn score_task_symbol(
    index: &Index,
    symbol: &IndexedSymbol,
    terms: &[String],
) -> Option<(u32, u32, u128, bool)> {
    let mut score = 0u32;
    let mut term_mask = 0u128;
    for (term_index, term) in terms.iter().enumerate() {
        let weight = if symbol.name_lower == *term {
            300
        } else if symbol.name_lower.starts_with(term) {
            160
        } else if symbol.name_lower.contains(term) {
            90
        } else if symbol.qualified_lower.contains(term) {
            55
        } else {
            0
        };
        if weight > 0 {
            score += weight;
            if term_index < 64 {
                term_mask |= 1u128 << term_index;
            }
        }
    }
    if score == 0 {
        return None;
    }
    let is_test = index
        .file(symbol.file_id)
        .map(|file| file.role.is_test())
        .unwrap_or(false);
    let path_lower = index
        .file(symbol.file_id)
        .map(|file| file.path_lower.as_str())
        .unwrap_or("");
    if terms.iter().any(|term| path_lower.contains(term)) {
        score += 25;
    }
    if symbol.is_public {
        score += 10;
    }
    if is_test {
        score = score.saturating_sub(180);
    }
    Some((score, symbol.id, term_mask, is_test))
}

type TaskHit = (u32, u32, u128);

const TASK_CODE_POOL: usize = 32;
const TASK_DECLARATIONS_PER_FILE: usize = 2;
const TASK_DECLARATIONS: usize = 14;
const TASK_DIVERSITY_TERM_THRESHOLD: usize = 16;

fn sort_task_hits(values: &mut [TaskHit]) {
    values.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
}

/// Shards are independent, fixed-size symbol slices. Each shard returns only its
/// local top-K; a global merge is exact because the union of local top-K
/// contains every candidate that could enter the global top-K.
fn score_task_shard(
    index: &Index,
    shard: &[IndexedSymbol],
    terms: &[String],
) -> (Vec<TaskHit>, Vec<TaskHit>) {
    let mut source = Vec::new();
    let mut tests = Vec::new();
    for symbol in shard {
        if let Some((score, id, mask, is_test)) = score_task_symbol(index, symbol, terms) {
            if is_test {
                tests.push((score, id, mask));
            } else {
                source.push((score, id, mask));
            }
        }
    }
    sort_task_hits(&mut source);
    sort_task_hits(&mut tests);
    source.truncate(14);
    // Test matches are a fallback when fewer than four source matches exist;
    // at most eighteen can ever be needed.
    tests.truncate(18);
    (source, tests)
}

fn add_task_matches(
    index: &Index,
    candidates: &mut HashMap<String, Candidate>,
    terms: &[String],
) -> Vec<u32> {
    const SHARD_SIZE: usize = 1_024;
    let use_parallel = index.symbols.len() >= SHARD_SIZE * 4;
    let shards: Vec<(Vec<TaskHit>, Vec<TaskHit>)> = if use_parallel {
        index
            .symbols
            .par_chunks(SHARD_SIZE)
            .map(|shard| score_task_shard(index, shard, terms))
            .collect()
    } else {
        vec![score_task_shard(index, &index.symbols, terms)]
    };
    let mut source: Vec<TaskHit> = Vec::new();
    let mut tests: Vec<TaskHit> = Vec::new();
    for (mut shard_source, mut shard_tests) in shards {
        source.append(&mut shard_source);
        tests.append(&mut shard_tests);
    }
    sort_task_hits(&mut source);
    sort_task_hits(&mut tests);
    let mut selected: Vec<TaskHit> = source.into_iter().take(14).collect();
    if selected.len() < 4 {
        let need = 18 - selected.len();
        selected.extend(tests.into_iter().take(need));
    }
    let mut ids = Vec::new();
    for (score, id, mask) in selected {
        let Some(symbol) = index.symbol(id) else {
            continue;
        };
        let matched_terms: Vec<&str> = terms
            .iter()
            .enumerate()
            .filter(|(term_index, _)| *term_index < 128 && mask & (1u128 << term_index) != 0)
            .map(|(_, term)| term.as_str())
            .collect();
        let reason = format!("matches task: {}", matched_terms.join(", "));
        let mut candidate = Candidate::for_symbol(
            index,
            symbol,
            score + 30,
            reason,
            EvidenceStrength::Inferred,
        );
        if let Some(candidate) = candidate.as_mut() {
            candidate.references = code_ref_count(index, symbol);
        }
        merge_candidate(candidates, candidate);
        ids.push(id);
    }
    ids
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum TaskPool {
    Code,
    Test,
    Support,
}

fn task_pool(role: FileRole) -> Option<TaskPool> {
    match role {
        FileRole::Source | FileRole::Migration => Some(TaskPool::Code),
        FileRole::Test => Some(TaskPool::Test),
        FileRole::Docs | FileRole::Config | FileRole::Other => Some(TaskPool::Support),
        FileRole::Generated => None,
    }
}

fn task_mentions_support(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const HINTS: &[&str] = &[
        "readme",
        "changelog",
        "contributing",
        "documentation",
        "docs",
        "locale",
        "locales",
        "translation",
        "translations",
        "i18n",
        ".json",
        ".yaml",
        ".yml",
        ".toml",
        ".ini",
        ".cfg",
        "package.json",
        "cargo.toml",
        "tsconfig",
        "dockerfile",
        "makefile",
        "workflow",
        ".github/",
        "config file",
        "configuration file",
    ];
    HINTS.iter().any(|hint| lower.contains(hint))
}

#[derive(Clone, Debug)]
struct TaskPathHit {
    file_id: u32,
    score: u32,
    max_weight: u32,
    matched_terms: Vec<String>,
    pool: TaskPool,
}

#[derive(Clone, Debug, Default)]
struct TaskPathData {
    bonuses: Vec<u32>,
    hits: Vec<TaskPathHit>,
}

/// Match task terms against file stems. The stem is the strongest file-name
/// signal: "command palette" should reach `CommandPalette.tsx`, without
/// rewarding every locale JSON in `locales/` for carrying a translated key.
fn task_path_data(index: &Index, terms: &[TaskTerm]) -> TaskPathData {
    if terms.is_empty() {
        return TaskPathData {
            bonuses: vec![0; index.files.len()],
            hits: Vec::new(),
        };
    }
    let max_query_weight = terms
        .iter()
        .map(|term| term.weight)
        .max()
        .unwrap_or(1)
        .max(1);

    let mut tokens: Vec<(u32, Vec<String>)> = Vec::new();
    let mut df: HashMap<String, u32> = HashMap::new();
    for (file_id, file) in index.files.iter().enumerate() {
        if task_pool(file.role).is_none() {
            continue;
        }
        let stem = Path::new(&file.path)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("");
        let stem_tokens = split_terms(stem);
        if stem_tokens.is_empty() {
            continue;
        }
        for term in terms {
            if stem_tokens.iter().any(|token| token == &term.text) {
                *df.entry(term.text.clone()).or_insert(0) += 1;
            }
        }
        tokens.push((file_id as u32, stem_tokens));
    }

    let mut bonuses = vec![0u32; index.files.len()];
    let mut hits = Vec::new();
    for (file_id, stem_tokens) in tokens {
        let Some(file) = index.file(file_id) else {
            continue;
        };
        let Some(pool) = task_pool(file.role) else {
            continue;
        };
        let mut matched_terms = Vec::new();
        let mut weighted = 0u32;
        let mut max_term_weight = 0u32;
        for term in terms {
            if stem_tokens.iter().any(|token| token == &term.text) {
                let count = df.get(&term.text).copied().unwrap_or(1).max(1);
                let weight = (180u32 / (1 + count)).max(8);
                weighted = weighted.saturating_add(weight.saturating_mul(term.weight));
                max_term_weight = max_term_weight.max(term.weight);
                if !matched_terms.contains(&term.text) {
                    matched_terms.push(term.text.clone());
                }
            }
        }
        if weighted == 0 {
            continue;
        }
        bonuses[file_id as usize] = weighted.min(400);
        hits.push(TaskPathHit {
            file_id,
            score: weighted,
            max_weight: max_term_weight,
            matched_terms,
            pool,
        });
    }

    // Only down-rank body-only path matches when a title/inline-code path match
    // actually exists. If the body is the only file-name evidence, keep it strong.
    let has_high_tier_code_path = hits
        .iter()
        .any(|hit| hit.pool == TaskPool::Code && hit.max_weight >= 2);
    for hit in &mut hits {
        let base = if max_query_weight <= 1 || !has_high_tier_code_path {
            250
        } else {
            250u32.saturating_mul(hit.max_weight.saturating_sub(1)) / (max_query_weight - 1)
        };
        hit.score = base.saturating_add(hit.score);
    }

    hits.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| {
                index
                    .file(left.file_id)
                    .map(|file| file.path.as_str())
                    .cmp(&index.file(right.file_id).map(|file| file.path.as_str()))
            })
            .then_with(|| left.file_id.cmp(&right.file_id))
    });

    TaskPathData { bonuses, hits }
}

fn declaration_term_weights(index: &Index, terms: &[TaskTerm]) -> Vec<u32> {
    let names: Vec<String> = index
        .names
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    terms
        .iter()
        .map(|term| {
            if term.weight <= 1 {
                return term.weight;
            }
            let document_frequency = names
                .iter()
                .filter(|name| name.contains(term.text.as_str()))
                .count();
            let factor = if document_frequency <= 2 { 2 } else { 1 };
            term.weight.saturating_mul(factor)
        })
        .collect()
}

fn score_task_symbol_ranked(
    index: &Index,
    symbol: &IndexedSymbol,
    terms: &[TaskTerm],
    term_weights: &[u32],
    path_bonus: u32,
) -> Option<(u32, u32, u128, TaskPool)> {
    let mut score = 0u32;
    let mut term_mask = 0u128;
    for (term_index, term) in terms.iter().enumerate() {
        let weight: u32 = if symbol.name_lower == term.text {
            300
        } else if symbol.name_lower.starts_with(&term.text) {
            160
        } else if symbol.name_lower.contains(&term.text) {
            90
        } else if symbol.qualified_lower.contains(&term.text) {
            55
        } else {
            0
        };
        if weight > 0 {
            let term_weight = term_weights.get(term_index).copied().unwrap_or(term.weight);
            score = score.saturating_add(weight.saturating_mul(term_weight));
            if term_index < 128 {
                term_mask |= 1u128 << term_index;
            }
        }
    }
    if score == 0 {
        return None;
    }
    let file = index.file(symbol.file_id)?;
    let pool = task_pool(file.role)?;
    if terms
        .iter()
        .any(|term| file.path_lower.contains(term.text.as_str()))
    {
        score = score.saturating_add(25);
    }
    if symbol.is_public {
        score = score.saturating_add(10);
    }
    if file.role.is_test() {
        score = score.saturating_sub(180);
    }
    if path_bonus > 0 {
        score = score.saturating_add(path_bonus);
    }
    Some((score, symbol.id, term_mask, pool))
}

#[derive(Default)]
struct RankedTaskShard {
    code: Vec<TaskHit>,
    support: Vec<TaskHit>,
    tests: Vec<TaskHit>,
}

fn score_task_shard_ranked(
    index: &Index,
    shard: &[IndexedSymbol],
    terms: &[TaskTerm],
    term_weights: &[u32],
    path_bonuses: &[u32],
) -> RankedTaskShard {
    let mut ranked = RankedTaskShard::default();
    for symbol in shard {
        let bonus = path_bonuses
            .get(symbol.file_id as usize)
            .copied()
            .unwrap_or(0);
        if let Some((score, id, mask, pool)) =
            score_task_symbol_ranked(index, symbol, terms, term_weights, bonus)
        {
            let hit = (score, id, mask);
            match pool {
                TaskPool::Code => ranked.code.push(hit),
                TaskPool::Support => ranked.support.push(hit),
                TaskPool::Test => ranked.tests.push(hit),
            }
        }
    }
    sort_task_hits(&mut ranked.code);
    sort_task_hits(&mut ranked.support);
    sort_task_hits(&mut ranked.tests);
    ranked.code.truncate(TASK_CODE_POOL);
    ranked.support.truncate(4);
    ranked.tests.truncate(18);
    ranked
}

fn ranked_task_hits(
    index: &Index,
    terms: &[TaskTerm],
    path_bonuses: &[u32],
) -> (Vec<TaskHit>, Vec<TaskHit>, Vec<TaskHit>) {
    let term_weights = declaration_term_weights(index, terms);
    const SHARD_SIZE: usize = 1_024;
    let use_parallel = index.symbols.len() >= SHARD_SIZE * 4;
    let shards: Vec<RankedTaskShard> = if use_parallel {
        index
            .symbols
            .par_chunks(SHARD_SIZE)
            .map(|shard| score_task_shard_ranked(index, shard, terms, &term_weights, path_bonuses))
            .collect()
    } else {
        vec![score_task_shard_ranked(
            index,
            &index.symbols,
            terms,
            &term_weights,
            path_bonuses,
        )]
    };
    let mut code = Vec::new();
    let mut support = Vec::new();
    let mut tests = Vec::new();
    for shard in shards {
        code.extend(shard.code);
        support.extend(shard.support);
        tests.extend(shard.tests);
    }
    sort_task_hits(&mut code);
    sort_task_hits(&mut support);
    sort_task_hits(&mut tests);
    code.truncate(TASK_CODE_POOL);
    support.truncate(4);
    tests.truncate(18);
    (code, support, tests)
}

struct TaskRankedMatches {
    code_ids: Vec<u32>,
    path: TaskPathData,
    include_support: bool,
}

fn select_task_code_hits(index: &Index, hits: &[TaskHit], per_file_cap: usize) -> Vec<TaskHit> {
    let mut selected = Vec::new();
    let mut per_file: HashMap<u32, usize> = HashMap::new();
    for hit in hits {
        let Some(symbol) = index.symbol(hit.1) else {
            continue;
        };
        let count = per_file.entry(symbol.file_id).or_insert(0);
        if *count >= per_file_cap {
            continue;
        }
        *count += 1;
        selected.push(*hit);
        if selected.len() >= TASK_DECLARATIONS {
            break;
        }
    }
    selected
}

fn add_task_symbol_hits(
    index: &Index,
    candidates: &mut HashMap<String, Candidate>,
    terms: &[TaskTerm],
    hits: &[TaskHit],
    mut consumer_ids: Option<&mut Vec<u32>>,
) {
    for (score, id, mask) in hits {
        let Some(symbol) = index.symbol(*id) else {
            continue;
        };
        let matched_terms: Vec<&str> = terms
            .iter()
            .enumerate()
            .filter(|(term_index, _)| *term_index < 128 && *mask & (1u128 << *term_index) != 0)
            .map(|(_, term)| term.text.as_str())
            .collect();
        let reason = format!("matches task: {}", matched_terms.join(", "));
        let mut candidate = Candidate::for_symbol(
            index,
            symbol,
            score.saturating_add(30),
            reason,
            EvidenceStrength::Inferred,
        );
        if let Some(candidate) = candidate.as_mut() {
            candidate.references = code_ref_count(index, symbol);
        }
        merge_candidate(candidates, candidate);
        if let Some(ids) = consumer_ids.as_mut() {
            ids.push(*id);
        }
    }
}

fn add_task_matches_ranked(
    index: &Index,
    candidates: &mut HashMap<String, Candidate>,
    terms: &[TaskTerm],
    include_tests: bool,
    include_support: bool,
) -> TaskRankedMatches {
    let path = task_path_data(index, terms);
    let (code, support, tests) = ranked_task_hits(index, terms, &path.bonuses);
    let per_file_cap = if terms.len() >= TASK_DIVERSITY_TERM_THRESHOLD {
        TASK_DECLARATIONS_PER_FILE
    } else {
        usize::MAX
    };
    let code = select_task_code_hits(index, &code, per_file_cap);
    let mut code_ids = Vec::new();
    add_task_symbol_hits(index, candidates, terms, &code, Some(&mut code_ids));

    // If no code candidate can be found, fall back to documentation/config
    // candidates instead of returning an empty pack. The support candidates
    // stay lower priority than code whenever code matches do exist.
    let has_code_path = path.hits.iter().any(|hit| hit.pool == TaskPool::Code);
    let include_support = include_support || (code.is_empty() && !has_code_path);
    let mut selected = code.len();
    if include_support {
        add_task_symbol_hits(index, candidates, terms, &support, None);
        selected += support.len();
    }
    if include_tests && selected < 4 {
        let remaining = 18usize.saturating_sub(selected);
        add_task_symbol_hits(
            index,
            candidates,
            terms,
            &tests.into_iter().take(remaining).collect::<Vec<_>>(),
            None,
        );
    }
    TaskRankedMatches {
        code_ids,
        path,
        include_support,
    }
}

fn file_representative_symbol(index: &Index, file_id: u32) -> Option<&IndexedSymbol> {
    index.symbols_in_file(file_id).max_by(|left, right| {
        left.is_public
            .cmp(&right.is_public)
            .then_with(|| left.span_lines().cmp(&right.span_lines()))
            .then_with(|| right.start_line.cmp(&left.start_line))
            .then_with(|| right.id.cmp(&left.id))
    })
}

fn add_task_path_candidates(
    index: &Index,
    candidates: &mut HashMap<String, Candidate>,
    path_hits: &[TaskPathHit],
    include_support: bool,
) {
    let mut code_added = 0usize;
    let mut support_added = 0usize;
    for hit in path_hits {
        match hit.pool {
            TaskPool::Code if code_added < 6 => {}
            TaskPool::Support if include_support && support_added < 4 => {}
            _ => continue,
        }
        if candidates
            .values()
            .any(|candidate| candidate.file_id == hit.file_id)
        {
            continue;
        }
        if index.file(hit.file_id).is_none() {
            continue;
        }
        let matched = hit
            .matched_terms
            .iter()
            .take(6)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let reason = format!("matches task file name: {matched}");
        let score = hit.score;
        let candidate = match file_representative_symbol(index, hit.file_id) {
            Some(symbol) => {
                let mut candidate =
                    Candidate::for_symbol(index, symbol, score, reason, EvidenceStrength::Inferred);
                if let Some(candidate) = candidate.as_mut() {
                    candidate.references = code_ref_count(index, symbol);
                }
                candidate
            }
            None => Candidate::for_file(
                index,
                hit.file_id,
                1,
                score,
                reason,
                EvidenceStrength::Inferred,
            ),
        };
        merge_candidate(candidates, candidate);
        match hit.pool {
            TaskPool::Code => code_added += 1,
            TaskPool::Support => support_added += 1,
            TaskPool::Test => {}
        }
    }
}

fn add_diff_overlaps(
    index: &Index,
    candidates: &mut HashMap<String, Candidate>,
    diff_ranges: &BTreeMap<String, Vec<(u32, u32)>>,
) {
    for (path, ranges) in diff_ranges {
        let Some(file_id) = index.file_id(path) else {
            continue;
        };
        let Some(file) = index.file(file_id) else {
            continue;
        };
        let mut found = false;
        for symbol in index.symbols_in_file(file_id) {
            if ranges
                .iter()
                .any(|(start, end)| symbol.start_line <= *end && symbol.end_line >= *start)
            {
                let mut candidate = Candidate::for_symbol(
                    index,
                    symbol,
                    900,
                    "diff hunk overlaps declaration".to_string(),
                    EvidenceStrength::Lexical,
                );
                if let Some(candidate) = candidate.as_mut() {
                    candidate.is_changed = true;
                    candidate.references = code_ref_count(index, symbol);
                }
                merge_candidate(candidates, candidate);
                found = true;
            }
        }
        if !found {
            let anchor = ranges.first().map(|(start, _)| *start).unwrap_or(1);
            let mut candidate = Candidate::for_file(
                index,
                file_id,
                anchor,
                700,
                "diff hunk without a parsed declaration".to_string(),
                EvidenceStrength::Lexical,
            );
            if let Some(candidate) = candidate.as_mut() {
                candidate.is_changed = true;
            }
            merge_candidate(candidates, candidate);
        }
        if file.role == FileRole::Test {
            // File-level role is already carried by Candidate::is_test.
        }
    }
}

fn slice_lines(source: &str, start: u32, end: u32) -> String {
    if start == 0 || end < start {
        return String::new();
    }
    source
        .lines()
        .skip(start.saturating_sub(1) as usize)
        .take(end.saturating_sub(start).saturating_add(1) as usize)
        .collect::<Vec<_>>()
        .join("\n")
}

fn context_item_cost(
    path: &str,
    start: u32,
    end: u32,
    symbol: Option<&ContextSymbol>,
    reasons: &BTreeMap<String, EvidenceStrength>,
    text: &str,
) -> usize {
    let mut header = format!("{path}:{start}-{end}");
    if let Some(symbol) = symbol {
        header.push(' ');
        header.push_str(&symbol.name);
        header.push(' ');
        header.push_str(&symbol.signature);
    }
    for reason in reasons.keys() {
        header.push(' ');
        header.push_str(reason);
    }
    estimate_tokens(&header) + estimate_tokens(text) + 4
}

fn symbol_view(symbol: &IndexedSymbol) -> ContextSymbol {
    ContextSymbol {
        name: symbol.name.clone(),
        qualified_name: symbol.qualified_name.clone(),
        kind: symbol.kind.clone(),
        signature: symbol.signature.clone(),
        uid: symbol.uid.clone(),
        is_public: symbol.is_public,
    }
}

fn format_number(value: usize) -> String {
    let text = value.to_string();
    let mut out = String::new();
    for (index, ch) in text.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Build the complete context pack.
pub fn build(index: &Index, root: &Path, request: &ContextRequest) -> Result<ContextResponse> {
    let resolved = match &request.revision {
        Some(spec) => Some(git::resolve_revision(root, spec)?),
        None => None,
    };

    let mut change = match (&resolved, &request.diff) {
        (Some(resolved), _) => from_semantic(root, resolved)?,
        (None, Some(diff)) => from_diff(index, diff),
        (None, None) => ChangeContext {
            summary: ChangedSummary::default(),
            changed_files: BTreeSet::new(),
            changed_symbols: Vec::new(),
            diff_ranges: BTreeMap::new(),
        },
    };
    if let Some(diff) = &request.diff {
        let lexical = lexical_diff(diff);
        for file in lexical {
            if file.ranges.is_empty() {
                continue;
            }
            change
                .diff_ranges
                .entry(file.path)
                .or_default()
                .extend(file.ranges);
        }
    }
    for ranges in change.diff_ranges.values_mut() {
        *ranges = merge_ranges(std::mem::take(ranges));
    }
    if change.summary.source == "none" && !change.diff_ranges.is_empty() {
        change.summary.source = "diff".into();
    }

    let mut candidates: HashMap<String, Candidate> = HashMap::new();
    let mut no_reference_symbols: Vec<String> = Vec::new();
    let include_tests = request.include_tests;
    let mut changed_file_ids = BTreeSet::new();

    // Semantic changes first: definitions and their consumers/tests.
    for info in &change.changed_symbols {
        let resolved_defs: Vec<&IndexedSymbol> = index
            .symbols
            .iter()
            .filter(|symbol| {
                symbol.name == info.name
                    && info
                        .path
                        .as_deref()
                        .map(|path| definition_path(index, symbol) == path)
                        .unwrap_or(true)
            })
            .collect();
        if resolved_defs.is_empty() {
            continue;
        }
        for symbol in resolved_defs.iter().take(4) {
            let mut candidate = Candidate::for_symbol(
                index,
                symbol,
                1_000,
                format!("changed: {} {}", info.change, info.kind),
                EvidenceStrength::Confirmed,
            );
            if let Some(candidate) = candidate.as_mut() {
                candidate.is_changed = true;
                candidate.references = code_ref_count(index, symbol);
                if candidate.references == 0 {
                    no_reference_symbols.push(symbol.name.clone());
                }
                changed_file_ids.insert(symbol.file_id);
            }
            merge_candidate(&mut candidates, candidate);
            add_consumers(index, &mut candidates, symbol, 320, include_tests, 280);
        }
    }

    if !change.diff_ranges.is_empty() {
        add_diff_overlaps(index, &mut candidates, &change.diff_ranges);
    }

    // Add changed files that produced no declaration (docs/config/removed).
    for path in &change.changed_files {
        let Some(file_id) = index.file_id(path) else {
            continue;
        };
        let has_candidate = candidates
            .values()
            .any(|candidate| candidate.file_id == file_id);
        if has_candidate {
            continue;
        }
        let anchor = change
            .diff_ranges
            .get(path)
            .and_then(|ranges| ranges.first())
            .map(|(start, _)| *start)
            .unwrap_or(1);
        let file_change = change
            .summary
            .files
            .iter()
            .find(|file| file.path == *path)
            .map(|file| file.change.as_str())
            .unwrap_or("modify");
        let reason = if index.symbols_in_file(file_id).next().is_some() {
            format!("changed file ({file_change})")
        } else {
            "changed file (no parsed declaration)".to_string()
        };
        let mut candidate = Candidate::for_file(
            index,
            file_id,
            anchor,
            700,
            reason,
            EvidenceStrength::Confirmed,
        );
        if let Some(candidate) = candidate.as_mut() {
            candidate.is_changed = true;
        }
        merge_candidate(&mut candidates, candidate);
    }

    let cleaned_task = task_text(&request.task);
    // Diff-aware packs keep the reviewed canary ranking. Task-only packs cannot
    // rely on a diff to anchor them, so task matches use file roles and file-stem
    // evidence instead of letting locale/config/document symbols fill the pack.
    let task_only = change.changed_symbols.is_empty()
        && change.changed_files.is_empty()
        && change.diff_ranges.is_empty();
    let (task_hits, path_candidates) = if task_only {
        let ranked_terms = task_terms_weighted(&cleaned_task);
        if ranked_terms.is_empty() {
            (Vec::new(), None)
        } else {
            let include_support = task_mentions_support(&cleaned_task);
            let ranked = add_task_matches_ranked(
                index,
                &mut candidates,
                &ranked_terms,
                include_tests,
                include_support,
            );
            (ranked.code_ids, Some((ranked.path, ranked.include_support)))
        }
    } else {
        let terms = task_terms(&cleaned_task);
        if terms.is_empty() {
            (Vec::new(), None)
        } else {
            (add_task_matches(index, &mut candidates, &terms), None)
        }
    };
    // Give the top task matches their surrounding tests/callers too. These are
    // lower-priority than semantic changes and compete for the same budget.
    for id in task_hits.iter().take(4) {
        if let Some(symbol) = index.symbol(*id) {
            add_consumers(index, &mut candidates, symbol, 150, include_tests, 80);
        }
    }
    if let Some((path, include_support)) = path_candidates {
        add_task_path_candidates(index, &mut candidates, &path.hits, include_support);
    }

    let mut ordered: Vec<Candidate> = candidates.into_values().collect();
    ordered.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.start_line.cmp(&right.start_line))
            .then_with(|| left.id.cmp(&right.id))
    });

    let mut items = Vec::new();
    let mut omitted = Vec::new();
    let mut used_tokens = 0usize;
    let max_snippet = request.max_snippet_lines.max(1).min(u32::MAX as usize) as u32;
    for candidate in ordered {
        if request.max_items > 0 && items.len() >= request.max_items {
            if omitted.len() < 24 {
                omitted.push(OmittedItem {
                    id: candidate.id,
                    path: candidate.path,
                    symbol: candidate
                        .symbol_id
                        .and_then(|id| index.symbol(id).map(|symbol| symbol.name.clone())),
                    reason: "max_items".into(),
                });
            }
            continue;
        }
        let Some(file) = index.file(candidate.file_id) else {
            continue;
        };
        let (symbol, symbol_view) = match candidate.symbol_id.and_then(|id| index.symbol(id)) {
            Some(symbol) => (Some(symbol), Some(symbol_view(symbol))),
            None => (None, None),
        };
        let (start, mut end) = if symbol.is_some() {
            (
                candidate.start_line,
                candidate.end_line.min(
                    candidate
                        .start_line
                        .saturating_add(max_snippet)
                        .saturating_sub(1),
                ),
            )
        } else {
            let anchor = candidate.anchor.max(1).min(file.lines.max(1));
            let start = anchor.saturating_sub(max_snippet / 3).max(1);
            (start, (start + max_snippet - 1).min(file.lines.max(1)))
        };
        if file.lines == 0 {
            continue;
        }
        end = end.min(file.lines).max(start);
        let mut item_truncated = symbol.map(|symbol| symbol.end_line > end).unwrap_or(false);
        let mut text = slice_lines(&file.source, start, end);
        let mut cost = context_item_cost(
            &file.path,
            start,
            end,
            symbol_view.as_ref(),
            &candidate.reasons,
            &text,
        );
        while cost > request.budget.saturating_sub(used_tokens) && end > start {
            end -= 1;
            item_truncated = true;
            text = slice_lines(&file.source, start, end);
            cost = context_item_cost(
                &file.path,
                start,
                end,
                symbol_view.as_ref(),
                &candidate.reasons,
                &text,
            );
        }
        if cost > request.budget.saturating_sub(used_tokens) {
            if omitted.len() < 24 {
                omitted.push(OmittedItem {
                    id: candidate.id,
                    path: candidate.path,
                    symbol: candidate
                        .symbol_id
                        .and_then(|id| index.symbol(id).map(|symbol| symbol.name.clone())),
                    reason: "budget".into(),
                });
            }
            continue;
        }
        used_tokens += cost;
        let (reasons, reason_evidence) = candidate.reasons.into_iter().unzip();
        items.push(ContextItem {
            id: candidate.id,
            path: candidate.path,
            symbol: symbol_view,
            start_line: start,
            end_line: end,
            role: file.role,
            reasons,
            reason_evidence,
            score: candidate.score,
            tokens: cost,
            is_changed: candidate.is_changed,
            is_test: candidate.is_test,
            references: candidate.references,
            truncated: item_truncated,
            text,
        });
    }

    let mut stats = ContextStats::default();
    let mut files_seen = BTreeSet::new();
    for item in &items {
        files_seen.insert(item.path.clone());
        if item.symbol.is_some() {
            stats.symbols += 1;
        }
        if item.is_test {
            stats.tests += 1;
        }
    }
    stats.files = files_seen.len();
    stats.changed_files = change.changed_files.len();
    stats.changed_symbols = change.changed_symbols.len();

    let mut summary = change.summary.clone();
    truncate_summary(&mut summary, 40, 80);
    summary.revision = resolved.clone();

    let summary_count = summary.file_count;
    let changed_files_in_index = change
        .changed_files
        .iter()
        .filter(|path| index.file_id(path).is_some())
        .count();
    let unparsed_changed_files: Vec<String> = change
        .changed_files
        .iter()
        .filter(|path| index.file_id(path).is_none())
        .take(20)
        .cloned()
        .collect();
    no_reference_symbols.sort();
    no_reference_symbols.dedup();
    let mut notes = coverage_notes();
    if summary.source == "cdiff" {
        notes.push("Semantic changes were produced by cdiff; parsing coverage is exact, type precision is not compiler-grade.".into());
    } else if summary.source == "diff" {
        notes.push("The supplied diff was interpreted lexically; use a git revision for cdiff semantic change detection.".into());
    } else {
        notes.push("No changed symbols were available; this pack is task-ranked.".into());
    }
    if summary.file_count > summary.files.len() || summary.symbol_count > summary.symbols.len() {
        notes.push(
            "Changed-file and changed-symbol lists are capped in this response; counts are exact."
                .into(),
        );
    }

    let skipped_examples = index.skipped.iter().take(12).cloned().collect();
    let coverage = ContextCoverage {
        reference_semantics: query::REFERENCE_SEMANTICS.to_string(),
        files_indexed: index.files.len(),
        files_parsed: index
            .files
            .iter()
            .filter(|file| file.parse == ParseState::Parsed)
            .count(),
        files_degraded: index
            .files
            .iter()
            .filter(|file| file.parse == ParseState::Degraded)
            .count(),
        files_unsupported: index
            .skipped
            .iter()
            .filter(|skip| skip.kind == alain_core::SkipKind::Unsupported)
            .count(),
        files_skipped: index.skipped.len(),
        symbols_indexed: index.symbols.len(),
        refs_indexed: index.refs.len(),
        changed_files: summary_count,
        changed_files_in_index,
        changed_files_unparsed: summary_count.saturating_sub(changed_files_in_index),
        no_reference_symbols,
        unparsed_changed_files,
        skipped_examples,
        notes,
    };

    let mut evidence = EvidenceSummary::from_strengths(
        items
            .iter()
            .flat_map(|item| item.reason_evidence.iter().copied()),
    );
    evidence.unknown += coverage.changed_files_unparsed;
    let human_summary = format!(
        "{} files · {} symbols · {} tests · {} / {} estimated tokens · {} changed symbols",
        stats.files,
        stats.symbols,
        stats.tests,
        format_number(used_tokens),
        format_number(request.budget),
        stats.changed_symbols
    );
    Ok(ContextResponse {
        protocol: alain_core::PROTOCOL_VERSION.to_string(),
        task: request.task.clone(),
        budget: request.budget,
        tokens: used_tokens,
        items,
        stats,
        changed: summary,
        evidence,
        coverage,
        omitted,
        summary: human_summary,
    })
}

fn definition_path<'a>(index: &'a Index, symbol: &'a IndexedSymbol) -> &'a str {
    index
        .file(symbol.file_id)
        .map(|file| file.path.as_str())
        .unwrap_or("")
}
