//! Diff-aware context packing.
//!
//! The packer starts from semantic changes when a git revision is available
//! (via cdiff), then adds callers, tests and task-matched declarations. A raw
//! unified diff is accepted as a lexical fallback and is labelled as such.
//! Every candidate carries a reason; every response carries a coverage ledger.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use alain_core::{
    estimate_tokens, task_terms, ChangedConditionSummary, ChangedFileSummary, ChangedHunk,
    ChangedLineRange, ChangedSummary, ChangedSymbolSummary, ConditionCoverage, ConditionLocation,
    ConditionRange, ContextCoverage, ContextItem, ContextRequest, ContextResponse, ContextStats,
    ContextSymbol, EvidenceStrength, EvidenceSummary, FileRole, Index, IndexedSymbol, OmittedItem,
    ParseState, ResolvedRevision, RevisionSpec,
};
use anyhow::{Context, Result};
use rayon::prelude::*;
use sd_core::schema::{
    ChangeType, ControlChange, Detail, DiffRequest, DiffResponse, FileChangeType, ImpactMode,
    Options, RequestSource,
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

/// Hunks are bounded per change so one commit cannot turn `changed` into a
/// full patch. The line range stays complete; only the snippet is clipped.
const CHANGED_SNIPPET_LINES: usize = 4;
const CHANGED_MAX_HUNKS: usize = 4;

fn semantic_options() -> Options {
    Options {
        detail: Detail::Full,
        snippets: true,
        snippet_lines: CHANGED_SNIPPET_LINES,
        max_hunks: CHANGED_MAX_HUNKS,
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

fn project_condition_location(location: &sd_core::schema::ControlLocation) -> ConditionLocation {
    ConditionLocation {
        file: location.file.clone(),
        id: location.id.clone(),
        condition_kind: location.kind.as_str().to_string(),
        expression: location.expression.clone(),
        expression_hash: location.expression_hash.clone(),
        enclosing: location.enclosing.clone(),
        container: location.container.clone(),
        range: ConditionRange {
            start_line: location.range.start_line,
            start_column: location.range.start_column,
            end_line: location.range.end_line,
            end_column: location.range.end_column,
        },
        branch_path: location.branch_path.clone(),
        label: location.label.clone(),
    }
}

fn project_condition(change: &ControlChange) -> ChangedConditionSummary {
    let ambiguous = change
        .attributes
        .get("ambiguous")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let ambiguous_reason = change
        .attributes
        .get("ambiguous_reason")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let parse_degraded = change
        .evidence
        .iter()
        .any(|token| token == "parse_degraded");
    let evidence = if ambiguous || parse_degraded {
        EvidenceStrength::Unknown
    } else if change.kind == ChangeType::Move {
        EvidenceStrength::Inferred
    } else {
        EvidenceStrength::Confirmed
    };
    ChangedConditionSummary {
        id: change.id.clone(),
        change: change.kind.as_str().to_string(),
        condition_kind: change.control_kind.as_str().to_string(),
        language: change.language.as_str().to_string(),
        expression: change.expression.clone(),
        old: change.old.as_ref().map(project_condition_location),
        new: change.new.as_ref().map(project_condition_location),
        confidence: change.confidence,
        match_evidence: change.evidence.clone(),
        ambiguous,
        ambiguous_reason,
        evidence,
    }
}

fn attribute_strings(change: &sd_core::schema::Change, key: &str) -> Vec<String> {
    change
        .attributes
        .get(key)
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn attribute_string(change: &sd_core::schema::Change, key: &str) -> Option<String> {
    change
        .attributes
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::to_string)
}

fn attribute_bool(change: &sd_core::schema::Change, key: &str) -> Option<bool> {
    change.attributes.get(key).and_then(|value| value.as_bool())
}

fn signature_pair(change: &sd_core::schema::Change) -> (Option<String>, Option<String>) {
    let signature = change.attributes.get("signature");
    let side = |key: &str| {
        signature
            .and_then(|value| value.get(key))
            .and_then(|value| value.as_str())
            .map(str::to_string)
    };
    (side("before"), side("after"))
}

/// cdiff reports a body-only change through `attributes.aspects`; it has
/// evidence tokens for signature, metadata and branch changes but not for
/// body changes. Append the corresponding token so callers can test one
/// convention. The token is derived, not an extra matcher claim.
fn match_evidence(change: &sd_core::schema::Change, aspects: &[String]) -> Vec<String> {
    let mut evidence = change.evidence.clone();
    for aspect in ["body", "metadata", "branch"] {
        if aspects.iter().any(|value| value == aspect) {
            let token = format!("{aspect}_changed");
            if !evidence.iter().any(|existing| existing == &token) {
                evidence.push(token);
            }
        }
    }
    evidence
}

fn project_hunk(hunk: &sd_core::schema::ChangeHunk) -> ChangedHunk {
    let range = |range: sd_core::schema::LineRange| ChangedLineRange {
        start_line: range.start_line,
        end_line: range.end_line,
    };
    ChangedHunk {
        old: hunk.old.map(range),
        new: hunk.new.map(range),
        removed: hunk.removed.clone(),
        added: hunk.added.clone(),
        truncated: hunk.truncated,
    }
}

fn project_role(role: sd_core::schema::FileRole) -> FileRole {
    match role {
        sd_core::schema::FileRole::Source => FileRole::Source,
        sd_core::schema::FileRole::Test => FileRole::Test,
        sd_core::schema::FileRole::Docs => FileRole::Docs,
        sd_core::schema::FileRole::Config => FileRole::Config,
        sd_core::schema::FileRole::Migration => FileRole::Migration,
        sd_core::schema::FileRole::Generated => FileRole::Generated,
    }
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
        condition_count: 0,
        files: Vec::new(),
        symbols: Vec::new(),
        conditions: Vec::new(),
        condition_coverage: None,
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
        let aspects = attribute_strings(change, "aspects");
        let (signature_before, signature_after) = signature_pair(change);
        summary.symbols.push(ChangedSymbolSummary {
            name: change.name.clone(),
            kind,
            change: change_type,
            path,
            old_path,
            qualified_name: change
                .new
                .as_ref()
                .map(|location| location.qualified_name.clone()),
            old_qualified_name: change
                .old
                .as_ref()
                .map(|location| location.qualified_name.clone()),
            confidence: change.confidence,
            aspects: aspects.clone(),
            signature_before,
            signature_after,
            match_evidence: match_evidence(change, &aspects),
            hunks: change.hunks.iter().map(project_hunk).collect(),
            hunks_truncated: change.hunks_truncated,
            breaking: attribute_bool(change, "breaking"),
            role: change.role.map(project_role),
            renamed_from: attribute_string(change, "renamed_from"),
            ambiguous: attribute_bool(change, "ambiguous"),
        });
    }
    summary.condition_count = response.control_changes.len();
    summary.conditions = response
        .control_changes
        .iter()
        .map(project_condition)
        .collect();
    summary.condition_coverage = Some(ConditionCoverage {
        supported_languages: response.control_coverage.supported_languages.clone(),
        nodes_old: response.control_coverage.nodes_old,
        nodes_new: response.control_coverage.nodes_new,
        files_unsupported: response.control_coverage.files_unsupported,
    });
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
                    qualified_name: Some(symbol.qualified_name.clone()),
                    old_qualified_name: None,
                    confidence: 0.5,
                    aspects: Vec::new(),
                    signature_before: None,
                    signature_after: None,
                    match_evidence: Vec::new(),
                    hunks: Vec::new(),
                    hunks_truncated: false,
                    breaking: None,
                    role: None,
                    renamed_from: None,
                    ambiguous: None,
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
    truncate_summary(&mut summary, 200, 400, 400);
    Ok(summary)
}

fn truncate_summary(
    summary: &mut ChangedSummary,
    max_files: usize,
    max_symbols: usize,
    max_conditions: usize,
) {
    if summary.files.len() > max_files {
        summary.files.truncate(max_files);
        summary.lists_truncated = true;
    }
    if summary.symbols.len() > max_symbols {
        summary.symbols.truncate(max_symbols);
        summary.lists_truncated = true;
    }
    if summary.conditions.len() > max_conditions {
        summary.conditions.truncate(max_conditions);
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
) -> Option<(u32, u32, u64, bool)> {
    let mut score = 0u32;
    let mut term_mask = 0u64;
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
                term_mask |= 1u64 << term_index;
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

type TaskHit = (u32, u32, u64);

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
            .filter(|(term_index, _)| *term_index < 64 && mask & (1u64 << term_index) != 0)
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

    let terms = task_terms(&request.task);
    let task_hits = if terms.is_empty() {
        Vec::new()
    } else {
        add_task_matches(index, &mut candidates, &terms)
    };
    // Give the top task matches their surrounding tests/callers too. These are
    // lower-priority than semantic changes and compete for the same budget.
    for id in task_hits.iter().take(4) {
        if let Some(symbol) = index.symbol(*id) {
            add_consumers(index, &mut candidates, symbol, 150, include_tests, 80);
        }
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
    truncate_summary(&mut summary, 40, 80, 80);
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
    if summary.file_count > summary.files.len()
        || summary.symbol_count > summary.symbols.len()
        || summary.condition_count > summary.conditions.len()
    {
        notes.push(
            "Changed-file, changed-symbol and condition lists are capped in this response; counts are exact."
                .into(),
        );
    }
    if let Some(condition_coverage) = &summary.condition_coverage {
        if condition_coverage.files_unsupported > 0 {
            notes.push(format!(
                "Condition extraction covered {} in this revision; {} changed parsed file(s) in other languages were not scanned for conditions.",
                condition_coverage.supported_languages.join("/"),
                condition_coverage.files_unsupported
            ));
        }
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
    for condition in &change.summary.conditions {
        match condition.evidence {
            EvidenceStrength::Confirmed => evidence.confirmed += 1,
            EvidenceStrength::Lexical => evidence.lexical += 1,
            EvidenceStrength::Inferred => evidence.inferred += 1,
            EvidenceStrength::Unknown => evidence.unknown += 1,
        }
    }
    if let Some(condition_coverage) = &change.summary.condition_coverage {
        evidence.unknown += condition_coverage.files_unsupported;
    }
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
