//! Incremental semantic history: per-commit declaration/field/condition deltas
//! from cdiff, plus the `when` query.
//!
//! The store is a cache keyed by commit oid. It records only deltas (not a
//! complete graph per commit), with exact counts and bounded lists. A merge
//! commit is recorded as `merge_skipped`: its changes are attributed to the
//! commits it merges instead of being diffed twice against its first parent.
//! A commit that cannot be compared is recorded as `unavailable` so a missing
//! object or a parse failure is never mistaken for "no change".

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use alain_core::{
    ChangedConditionSummary, ChangedHunk, ChangedLineRange, ChangedSymbolSummary, ConditionRange,
    EvidenceStrength, EvidenceSummary, HistoryCommit, HistoryIndex, HistoryPullRequest,
    RevisionSpec, SemanticCommitDelta, SemanticHistoryIndex, WhenCommit, WhenCoverage, WhenEvent,
    WhenResponse, WhyPullRequest,
};
use anyhow::{anyhow, bail, Context, Result};
use rayon::prelude::*;

use crate::config::{INDEX_DIR, SEMANTIC_FILE};
use crate::context;
use crate::memory;
use crate::progress::{ProgressEvent, ProgressSink};

const SEMANTIC_SYMBOL_CAP: usize = 100;
const SEMANTIC_CONDITION_CAP: usize = 100;
const MAX_SEMANTIC_PATHS: usize = 64;
const MAX_MOVE_EXPANSION_ROUNDS: usize = 8;
const MAX_EVENT_HUNKS: usize = 4;
const MAX_HUNK_LINES: usize = 4;
const BODY_LIMIT: usize = 2000;

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Load the semantic history cache. `Ok(None)` means no cache exists yet.
/// A present but unreadable or old-format cache is an error; callers must report
/// that they rebuilt it rather than treating it as current.
pub fn load_semantic(root: &Path) -> Result<Option<SemanticHistoryIndex>> {
    let path = root.join(SEMANTIC_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(&path)
        .with_context(|| format!("could not read semantic history {}", path.display()))?;
    let index: SemanticHistoryIndex = serde_json::from_slice(&bytes)
        .with_context(|| format!("failed to decode semantic history {}", path.display()))?;
    if index.version != alain_core::SEMANTIC_VERSION {
        bail!(
            "semantic history format {} is not supported by this version (expected {}); run `alain when --all` or delete {} to rebuild",
            index.version,
            alain_core::SEMANTIC_VERSION,
            path.display()
        );
    }
    Ok(Some(index))
}

pub fn save_semantic(root: &Path, index: &SemanticHistoryIndex) -> Result<()> {
    let dir = root.join(INDEX_DIR);
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let final_path = root.join(SEMANTIC_FILE);
    let temp_path = dir.join("semantics.json.tmp");
    {
        let file = fs::File::create(&temp_path)
            .with_context(|| format!("failed to create {}", temp_path.display()))?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, index).with_context(|| {
            format!(
                "failed to serialize semantic history to {}",
                temp_path.display()
            )
        })?;
        writer.flush()?;
    }
    fs::rename(&temp_path, &final_path).with_context(|| {
        format!(
            "failed to move semantic history into {}",
            final_path.display()
        )
    })?;
    Ok(())
}

fn resolve_history_path(root: &Path, input: &str) -> Result<String> {
    let input = input.trim();
    if input.is_empty() {
        bail!("path is empty");
    }
    let raw = Path::new(input);
    let candidate = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    if candidate.exists() {
        let root_canon = root
            .canonicalize()
            .with_context(|| format!("could not resolve repository {}", root.display()))?;
        let canon = candidate
            .canonicalize()
            .with_context(|| format!("path not found in repository: {input}"))?;
        let relative = canon
            .strip_prefix(&root_canon)
            .map_err(|_| anyhow!("path is outside the repository: {input}"))?;
        if relative.as_os_str().is_empty() {
            bail!("path is the repository root; point at a file");
        }
        if canon.is_dir() {
            bail!("when targets one file; `{input}` is a directory");
        }
        return Ok(relative.to_string_lossy().replace('\\', "/"));
    }
    if raw.is_absolute() {
        bail!("path not found in repository: {input}");
    }
    let cleaned = input.replace('\\', "/");
    let cleaned = cleaned.trim_start_matches("./").to_string();
    if cleaned.is_empty() {
        bail!("path is empty");
    }
    Ok(cleaned)
}

fn build_rename_map(history: &HistoryIndex) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for commit in &history.commits {
        for file in &commit.files {
            if let Some(old) = &file.old_path {
                let entry = map.entry(file.path.clone()).or_default();
                if !entry.contains(old) {
                    entry.push(old.clone());
                }
            }
        }
    }
    map
}

fn path_aliases(start: &str, rename_map: &HashMap<String, Vec<String>>) -> BTreeSet<String> {
    let mut aliases = BTreeSet::new();
    let mut stack = vec![start.to_string()];
    while let Some(path) = stack.pop() {
        if !aliases.insert(path.clone()) {
            continue;
        }
        if let Some(parents) = rename_map.get(&path) {
            for parent in parents {
                if !aliases.contains(parent) {
                    stack.push(parent.clone());
                }
            }
        }
    }
    aliases
}

fn touches_any(commit: &HistoryCommit, paths: &BTreeSet<String>) -> bool {
    commit.files.iter().any(|file| {
        paths.contains(&file.path)
            || file
                .old_path
                .as_ref()
                .is_some_and(|old| paths.contains(old))
    })
}

fn collect_move_paths(delta: &SemanticCommitDelta, paths: &mut BTreeSet<String>) {
    for change in &delta.conditions {
        if change.change == "move" {
            if let Some(location) = &change.old {
                paths.insert(location.file.clone());
            }
            if let Some(location) = &change.new {
                paths.insert(location.file.clone());
            }
        }
    }
    for change in &delta.symbols {
        if change.change == "move" {
            if let Some(path) = &change.old_path {
                paths.insert(path.clone());
            }
            if let Some(path) = &change.path {
                paths.insert(path.clone());
            }
        }
    }
}

fn process_commit(root: &Path, commit: &HistoryCommit) -> SemanticCommitDelta {
    if commit.is_merge() {
        return SemanticCommitDelta::merge_skipped(commit.oid.clone());
    }
    let summary = match context::changed(
        root,
        &RevisionSpec::Single {
            rev: commit.oid.clone(),
        },
    ) {
        Ok(summary) => summary,
        Err(error) => {
            return SemanticCommitDelta::unavailable(commit.oid.clone(), format!("{error:#}"));
        }
    };
    let mut symbols = summary.symbols;
    let mut conditions = summary.conditions;
    let symbol_count = summary.symbol_count;
    let condition_count = summary.condition_count;
    let mut lists_truncated = summary.lists_truncated;
    if symbols.len() > SEMANTIC_SYMBOL_CAP {
        symbols.truncate(SEMANTIC_SYMBOL_CAP);
        lists_truncated = true;
    }
    if conditions.len() > SEMANTIC_CONDITION_CAP {
        conditions.truncate(SEMANTIC_CONDITION_CAP);
        lists_truncated = true;
    }
    SemanticCommitDelta {
        oid: commit.oid.clone(),
        status: "ok".to_string(),
        error: None,
        symbol_count,
        condition_count,
        symbols,
        conditions,
        condition_coverage: summary.condition_coverage,
        lists_truncated,
        warnings: summary.warnings.into_iter().take(8).collect(),
    }
}

fn process_commits(
    root: &Path,
    commits: &[&HistoryCommit],
    progress: Option<&dyn ProgressSink>,
) -> Vec<SemanticCommitDelta> {
    if commits.is_empty() {
        return Vec::new();
    }
    if let Some(progress) = progress {
        progress.emit(ProgressEvent::SemanticCommitsFound {
            count: commits.len(),
        });
    }
    let done = AtomicUsize::new(0);
    commits
        .par_iter()
        .map(|commit| {
            let delta = process_commit(root, commit);
            if let Some(progress) = progress {
                let completed = done.fetch_add(1, Ordering::Relaxed) + 1;
                progress.emit(ProgressEvent::SemanticCommitsProcessed {
                    done: completed,
                    total: commits.len(),
                });
            }
            delta
        })
        .collect()
}

#[derive(Default)]
struct UnionFind {
    parent: HashMap<String, String>,
}

impl UnionFind {
    fn add(&mut self, key: &str) {
        self.parent
            .entry(key.to_string())
            .or_insert_with(|| key.to_string());
    }

    fn find(&mut self, key: &str) -> String {
        let mut current = key.to_string();
        let mut trail = Vec::new();
        while let Some(parent) = self.parent.get(&current).cloned() {
            if parent == current {
                break;
            }
            trail.push(current.clone());
            current = parent;
        }
        for node in trail {
            self.parent.insert(node, current.clone());
        }
        current
    }

    fn union(&mut self, left: &str, right: &str) {
        self.add(left);
        self.add(right);
        let left_root = self.find(left);
        let right_root = self.find(right);
        if left_root == right_root {
            return;
        }
        if left_root < right_root {
            self.parent.insert(right_root, left_root);
        } else {
            self.parent.insert(left_root, right_root);
        }
    }
}

struct ConditionRecord<'a> {
    commit: &'a HistoryCommit,
    delta: &'a SemanticCommitDelta,
    condition: &'a ChangedConditionSummary,
    anchor: String,
}

struct SymbolRecord<'a> {
    commit: &'a HistoryCommit,
    symbol: &'a ChangedSymbolSummary,
    anchor: String,
}

fn normalized_lower(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn condition_match_mode(query: &str, condition: &ChangedConditionSummary) -> u8 {
    let mut best = 0;
    for expression in [
        condition
            .old
            .as_ref()
            .map(|location| location.expression.as_str()),
        condition
            .new
            .as_ref()
            .map(|location| location.expression.as_str()),
        Some(condition.expression.as_str()),
    ]
    .into_iter()
    .flatten()
    {
        let text = normalized_lower(expression);
        if text == query {
            return 2;
        }
        if text.contains(query) {
            best = 1;
        }
    }
    best
}

fn symbol_match_mode(query: &str, symbol: &ChangedSymbolSummary) -> u8 {
    let mut best = 0;
    for candidate in [
        Some(symbol.name.as_str()),
        symbol.qualified_name.as_deref(),
        symbol.old_qualified_name.as_deref(),
        symbol.renamed_from.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let text = candidate.to_ascii_lowercase();
        if text == query {
            return 2;
        }
        if text.contains(query) {
            best = 1;
        }
    }
    best
}

fn condition_in_paths(condition: &ChangedConditionSummary, paths: &BTreeSet<String>) -> bool {
    condition
        .old
        .as_ref()
        .is_some_and(|location| paths.contains(&location.file))
        || condition
            .new
            .as_ref()
            .is_some_and(|location| paths.contains(&location.file))
}

fn symbol_in_paths(symbol: &ChangedSymbolSummary, paths: &BTreeSet<String>) -> bool {
    symbol
        .path
        .as_ref()
        .is_some_and(|path| paths.contains(path))
        || symbol
            .old_path
            .as_ref()
            .is_some_and(|path| paths.contains(path))
}

fn condition_anchor(condition: &ChangedConditionSummary) -> String {
    condition
        .new
        .as_ref()
        .map(|location| location.id.clone())
        .or_else(|| condition.old.as_ref().map(|location| location.id.clone()))
        .unwrap_or_default()
}

fn symbol_old_key(symbol: &ChangedSymbolSummary) -> String {
    let path = symbol
        .old_path
        .as_deref()
        .or(symbol.path.as_deref())
        .unwrap_or("");
    let qualified = symbol
        .old_qualified_name
        .as_deref()
        .or(symbol.renamed_from.as_deref())
        .unwrap_or(&symbol.name);
    format!("{path}|{qualified}")
}

fn symbol_new_key(symbol: &ChangedSymbolSummary) -> String {
    let path = symbol.path.as_deref().unwrap_or("");
    let qualified = symbol
        .qualified_name
        .as_deref()
        .unwrap_or(symbol.name.as_str());
    format!("{path}|{qualified}")
}

fn symbol_anchor(symbol: &ChangedSymbolSummary) -> String {
    match symbol.change.as_str() {
        "add" => symbol_new_key(symbol),
        "remove" => symbol_old_key(symbol),
        _ => {
            if symbol.path.is_some() {
                symbol_new_key(symbol)
            } else {
                symbol_old_key(symbol)
            }
        }
    }
}

fn symbol_evidence(symbol: &ChangedSymbolSummary) -> EvidenceStrength {
    if symbol.ambiguous == Some(true)
        || symbol
            .match_evidence
            .iter()
            .any(|token| token == "parse_degraded")
    {
        EvidenceStrength::Unknown
    } else if symbol.change == "move" {
        EvidenceStrength::Inferred
    } else {
        EvidenceStrength::Confirmed
    }
}

fn truncate_body(body: Option<String>) -> (Option<String>, bool) {
    match body {
        None => (None, false),
        Some(body) => {
            let mut chars = body.chars();
            let truncated: String = chars.by_ref().take(BODY_LIMIT).collect();
            let was_truncated = chars.next().is_some();
            (
                if truncated.is_empty() {
                    None
                } else {
                    Some(truncated)
                },
                was_truncated,
            )
        }
    }
}

fn when_commit(commit: &HistoryCommit) -> WhenCommit {
    let (body, body_truncated) = truncate_body(Some(commit.body.clone()));
    WhenCommit {
        oid: commit.oid.clone(),
        short: commit.short.clone(),
        author_name: commit.author_name.clone(),
        author_email: commit.author_email.clone(),
        date: commit.authored_at.clone(),
        subject: commit.subject.clone(),
        body,
        body_truncated,
        refs: commit.refs.clone(),
    }
}

fn expression_lines(expression: &str) -> (Vec<String>, bool) {
    let lines: Vec<String> = expression.lines().map(str::to_string).collect();
    let truncated = lines.len() > MAX_HUNK_LINES;
    (lines.into_iter().take(MAX_HUNK_LINES).collect(), truncated)
}

fn synthetic_expression_hunk(condition: &ChangedConditionSummary) -> ChangedHunk {
    let old = condition.old.as_ref().map(|location| {
        (
            ChangedLineRange {
                start_line: location.range.start_line,
                end_line: location.range.end_line,
            },
            expression_lines(&location.expression),
        )
    });
    let new = condition.new.as_ref().map(|location| {
        (
            ChangedLineRange {
                start_line: location.range.start_line,
                end_line: location.range.end_line,
            },
            expression_lines(&location.expression),
        )
    });
    let mut truncated = false;
    let removed = old
        .as_ref()
        .map(|(_, (lines, was_truncated))| {
            truncated |= *was_truncated;
            lines.clone()
        })
        .unwrap_or_default();
    let added = new
        .as_ref()
        .map(|(_, (lines, was_truncated))| {
            truncated |= *was_truncated;
            lines.clone()
        })
        .unwrap_or_default();
    ChangedHunk {
        old: old.map(|(range, _)| range),
        new: new.map(|(range, _)| range),
        removed,
        added,
        truncated,
    }
}

fn condition_hunks(
    delta: &SemanticCommitDelta,
    condition: &ChangedConditionSummary,
) -> (Vec<ChangedHunk>, String) {
    let old_location = condition.old.as_ref();
    let new_location = condition.new.as_ref();
    let old_line = old_location.map(|location| location.range.start_line);
    let new_line = new_location.map(|location| location.range.start_line);
    let mut candidates: Vec<&ChangedSymbolSummary> = Vec::new();
    for symbol in &delta.symbols {
        let old_match = old_location.is_some_and(|location| {
            symbol
                .old_path
                .as_deref()
                .or(symbol.path.as_deref())
                .is_some_and(|path| path == location.file)
                && symbol.old_qualified_name.as_deref() == location.enclosing.as_deref()
        });
        let new_match = new_location.is_some_and(|location| {
            symbol
                .path
                .as_deref()
                .is_some_and(|path| path == location.file)
                && symbol.qualified_name.as_deref() == location.enclosing.as_deref()
        });
        if old_match || new_match {
            candidates.push(symbol);
        }
    }
    let mut hunks: Vec<ChangedHunk> = Vec::new();
    for symbol in &candidates {
        for hunk in &symbol.hunks {
            let overlaps = hunk.old.is_some_and(|range| {
                old_line.is_some_and(|line| range.start_line <= line && range.end_line >= line)
            }) || hunk.new.is_some_and(|range| {
                new_line.is_some_and(|line| range.start_line <= line && range.end_line >= line)
            });
            if overlaps {
                hunks.push(hunk.clone());
            }
        }
        if hunks.len() >= MAX_EVENT_HUNKS {
            break;
        }
    }
    if hunks.is_empty() {
        for symbol in &candidates {
            hunks.extend(symbol.hunks.iter().take(MAX_EVENT_HUNKS).cloned());
            if hunks.len() >= MAX_EVENT_HUNKS {
                break;
            }
        }
    }
    if hunks.is_empty() {
        (
            vec![synthetic_expression_hunk(condition)],
            "expression".to_string(),
        )
    } else {
        hunks.truncate(MAX_EVENT_HUNKS);
        (hunks, "enclosing_symbol".to_string())
    }
}

#[allow(clippy::too_many_arguments)]
fn condition_event(
    record: &ConditionRecord<'_>,
    chain_id: &str,
    introduced: bool,
    commit: &WhenCommit,
    pull_request: Option<&WhyPullRequest>,
) -> WhenEvent {
    let condition = record.condition;
    let (hunks, hunk_source) = condition_hunks(record.delta, condition);
    let event = match condition.change.as_str() {
        "add" => "introduced",
        "remove" => "removed",
        _ => "changed",
    };
    WhenEvent {
        event: event.to_string(),
        change: condition.change.clone(),
        entity: "condition".to_string(),
        condition_kind: Some(condition.condition_kind.clone()),
        symbol_kind: None,
        name: None,
        qualified_name: None,
        old_qualified_name: None,
        old_enclosing: condition
            .old
            .as_ref()
            .and_then(|location| location.enclosing.clone()),
        new_enclosing: condition
            .new
            .as_ref()
            .and_then(|location| location.enclosing.clone()),
        expression: Some(condition.expression.clone()),
        old_expression: condition
            .old
            .as_ref()
            .map(|location| location.expression.clone()),
        new_expression: condition
            .new
            .as_ref()
            .map(|location| location.expression.clone()),
        old_path: condition.old.as_ref().map(|location| location.file.clone()),
        new_path: condition.new.as_ref().map(|location| location.file.clone()),
        old_branch_path: condition
            .old
            .as_ref()
            .map(|location| location.branch_path.clone())
            .unwrap_or_default(),
        new_branch_path: condition
            .new
            .as_ref()
            .map(|location| location.branch_path.clone())
            .unwrap_or_default(),
        old_range: condition.old.as_ref().map(|location| ConditionRange {
            start_line: location.range.start_line,
            start_column: location.range.start_column,
            end_line: location.range.end_line,
            end_column: location.range.end_column,
        }),
        new_range: condition.new.as_ref().map(|location| ConditionRange {
            start_line: location.range.start_line,
            start_column: location.range.start_column,
            end_line: location.range.end_line,
            end_column: location.range.end_column,
        }),
        hunks,
        hunk_source,
        chain_id: format!("condition:{chain_id}"),
        introduced,
        commit: commit.clone(),
        pull_request: pull_request.cloned(),
        evidence: condition.evidence,
        match_evidence: condition.match_evidence.clone(),
        ambiguous: condition.ambiguous,
        ambiguous_reason: condition.ambiguous_reason.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn symbol_event(
    record: &SymbolRecord<'_>,
    chain_id: &str,
    introduced: bool,
    commit: &WhenCommit,
    pull_request: Option<&WhyPullRequest>,
) -> WhenEvent {
    let symbol = record.symbol;
    let event = match symbol.change.as_str() {
        "add" => "introduced",
        "remove" => "removed",
        _ => "changed",
    };
    let hunks: Vec<ChangedHunk> = symbol.hunks.iter().take(MAX_EVENT_HUNKS).cloned().collect();
    WhenEvent {
        event: event.to_string(),
        change: symbol.change.clone(),
        entity: "symbol".to_string(),
        condition_kind: None,
        symbol_kind: Some(symbol.kind.clone()),
        name: Some(symbol.name.clone()),
        qualified_name: symbol.qualified_name.clone(),
        old_qualified_name: symbol.old_qualified_name.clone(),
        old_enclosing: None,
        new_enclosing: None,
        expression: None,
        old_expression: None,
        new_expression: None,
        old_path: symbol.old_path.clone(),
        new_path: symbol.path.clone(),
        old_branch_path: Vec::new(),
        new_branch_path: Vec::new(),
        old_range: None,
        new_range: None,
        hunk_source: if hunks.is_empty() {
            "none".to_string()
        } else {
            "symbol".to_string()
        },
        hunks,
        chain_id: format!("symbol:{chain_id}"),
        introduced,
        commit: commit.clone(),
        pull_request: pull_request.cloned(),
        evidence: symbol_evidence(symbol),
        match_evidence: symbol.match_evidence.clone(),
        ambiguous: symbol.ambiguous.unwrap_or(false),
        ambiguous_reason: symbol
            .ambiguous
            .unwrap_or(false)
            .then(|| "cdiff_ambiguous_match".to_string()),
    }
}

fn event_order_key<'a>(
    event: &'a WhenEvent,
    order: &HashMap<String, usize>,
) -> (
    usize,
    &'a str,
    &'a str,
    &'a str,
    u32,
    u32,
    &'a str,
    &'a str,
    &'a str,
    &'a str,
) {
    (
        order.get(&event.commit.oid).copied().unwrap_or(usize::MAX),
        event.entity.as_str(),
        event.old_path.as_deref().unwrap_or(""),
        event.new_path.as_deref().unwrap_or(""),
        event.old_range.map(|range| range.start_line).unwrap_or(0),
        event.new_range.map(|range| range.start_line).unwrap_or(0),
        event.change.as_str(),
        event.name.as_deref().unwrap_or(""),
        event.expression.as_deref().unwrap_or(""),
        event.chain_id.as_str(),
    )
}

/// Answer "when did this condition or declaration/field change?" from the local
/// history index and the incremental semantic store.
#[allow(clippy::too_many_arguments)]
pub fn when(
    root: &Path,
    history: &HistoryIndex,
    query: &str,
    path: Option<&str>,
    limit: usize,
    build_all: bool,
    progress: Option<&dyn ProgressSink>,
) -> Result<WhenResponse> {
    let query = query.trim();
    if query.is_empty() {
        bail!("query is empty");
    }
    if path.is_some() && build_all {
        bail!("--path and --all cannot be combined");
    }
    let started = Instant::now();
    let query_path = path
        .map(|path| resolve_history_path(root, path))
        .transpose()?;
    let shallow_history = history
        .warnings
        .iter()
        .any(|warning| warning.to_ascii_lowercase().contains("shallow"));
    let rename_map = build_rename_map(history);
    let history_order: HashMap<String, usize> = history
        .commits
        .iter()
        .enumerate()
        .map(|(index, commit)| (commit.oid.clone(), index))
        .collect();

    let mut notes: Vec<String> = Vec::new();
    let mut semantic_index_found = false;
    let mut semantic_index_rebuilt = false;
    let mut store = match load_semantic(root) {
        Ok(Some(store)) => {
            semantic_index_found = true;
            store
        }
        Ok(None) => {
            notes.push(
                "No semantic history index existed; deltas were computed for the commits this query needed."
                    .to_string(),
            );
            SemanticHistoryIndex::new(root.to_string_lossy().to_string(), unix_ms())
        }
        Err(error) => {
            semantic_index_rebuilt = true;
            notes.push(format!(
                "The semantic history index could not be loaded ({error}); it was rebuilt for this query."
            ));
            SemanticHistoryIndex::new(root.to_string_lossy().to_string(), unix_ms())
        }
    };

    let mut considered_paths: BTreeSet<String> = BTreeSet::new();
    if let Some(query_path) = &query_path {
        considered_paths = path_aliases(query_path, &rename_map);
    }
    let mut considered_oids: BTreeSet<String> = BTreeSet::new();
    let mut processed_this_call = 0usize;
    let mut move_rounds = 0usize;
    let mut path_expansion_truncated = false;

    if query_path.is_some() {
        loop {
            let candidates: Vec<&HistoryCommit> = history
                .commits
                .iter()
                .filter(|commit| touches_any(commit, &considered_paths))
                .collect();
            for commit in &candidates {
                considered_oids.insert(commit.oid.clone());
            }
            let missing: Vec<&HistoryCommit> = candidates
                .iter()
                .filter(|commit| !store.commits.contains_key(&commit.oid))
                .copied()
                .collect();
            if !missing.is_empty() {
                let deltas = process_commits(root, &missing, progress);
                processed_this_call += deltas.len();
                for delta in deltas {
                    store.commits.insert(delta.oid.clone(), delta);
                }
            }
            if considered_paths.len() >= MAX_SEMANTIC_PATHS
                || move_rounds >= MAX_MOVE_EXPANSION_ROUNDS
            {
                path_expansion_truncated = true;
                break;
            }
            let mut new_paths: BTreeSet<String> = BTreeSet::new();
            for commit in &candidates {
                if let Some(delta) = store.commits.get(&commit.oid) {
                    collect_move_paths(delta, &mut new_paths);
                }
            }
            new_paths.retain(|path| !considered_paths.contains(path));
            if new_paths.is_empty() {
                break;
            }
            move_rounds += 1;
            for path in new_paths {
                if considered_paths.len() >= MAX_SEMANTIC_PATHS {
                    path_expansion_truncated = true;
                    break;
                }
                considered_paths.extend(path_aliases(&path, &rename_map));
            }
            if path_expansion_truncated {
                break;
            }
        }
    } else if build_all {
        let candidates: Vec<&HistoryCommit> = history.commits.iter().collect();
        for commit in &candidates {
            considered_oids.insert(commit.oid.clone());
        }
        let missing: Vec<&HistoryCommit> = candidates
            .iter()
            .filter(|commit| !store.commits.contains_key(&commit.oid))
            .copied()
            .collect();
        if !missing.is_empty() {
            let deltas = process_commits(root, &missing, progress);
            processed_this_call += deltas.len();
            for delta in deltas {
                store.commits.insert(delta.oid.clone(), delta);
            }
        }
    } else {
        for oid in store.commits.keys() {
            if history_order.contains_key(oid) {
                considered_oids.insert(oid.clone());
            }
        }
        let ignored = store
            .commits
            .keys()
            .filter(|oid| !history_order.contains_key(*oid))
            .count();
        if ignored > 0 {
            notes.push(format!(
                "{ignored} cached semantic commit(s) are not in the current history index and were ignored."
            ));
        }
    }

    if let Some(query_path) = &query_path {
        if considered_oids.is_empty() {
            notes.push(format!(
                "No commit in the history index touches `{query_path}` or its rename aliases."
            ));
        }
        if considered_paths.len() > 1 {
            notes.push(format!(
                "Resolved {} historical path alias(es) from renames for `{query_path}`.",
                considered_paths.len()
            ));
        }
        if move_rounds > 0 {
            notes.push(format!(
                "Followed cross-file move events through {move_rounds} additional path round(s)."
            ));
        }
        if path_expansion_truncated {
            notes.push(
                "Cross-file move expansion stopped at the path/round cap; history outside it was not indexed for this query."
                    .to_string(),
            );
        }
    }

    let mut semantic_index_saved = false;
    if processed_this_call > 0 {
        store.build_ms = started.elapsed().as_millis() as u64;
        store.built_unix_ms = unix_ms();
        match save_semantic(root, &store) {
            Ok(()) => semantic_index_saved = true,
            Err(error) => notes.push(format!(
                "The semantic history index could not be saved ({error:#}); this query still used the in-memory deltas."
            )),
        }
    }

    let mut considered_commits: Vec<&HistoryCommit> = considered_oids
        .iter()
        .filter_map(|oid| {
            history_order
                .get(oid)
                .and_then(|index| history.commits.get(*index))
        })
        .collect();
    considered_commits.sort_by_key(|commit| {
        history_order
            .get(&commit.oid)
            .copied()
            .unwrap_or(usize::MAX)
    });

    let prs: BTreeMap<u64, &HistoryPullRequest> =
        history.prs.iter().map(|pr| (pr.number, pr)).collect();
    let pr_paths = query_path.as_ref().map(|_| &considered_paths);
    let mut commit_views: HashMap<String, WhenCommit> = HashMap::new();
    let mut pr_cache: HashMap<String, Option<WhyPullRequest>> = HashMap::new();
    for commit in &considered_commits {
        commit_views
            .entry(commit.oid.clone())
            .or_insert_with(|| when_commit(commit));
        pr_cache
            .entry(commit.oid.clone())
            .or_insert_with(|| memory::pull_request_for_commit(&commit.subject, &prs, pr_paths));
    }

    let mut condition_records: Vec<ConditionRecord<'_>> = Vec::new();
    let mut symbol_records: Vec<SymbolRecord<'_>> = Vec::new();
    let mut condition_languages: BTreeSet<String> = BTreeSet::new();
    let mut condition_files_unsupported = 0usize;
    let mut commits_unavailable = 0usize;
    let mut merge_commits_skipped = 0usize;
    for commit in &considered_commits {
        let Some(delta) = store.commits.get(&commit.oid) else {
            continue;
        };
        match delta.status.as_str() {
            "ok" => {}
            "merge_skipped" => merge_commits_skipped += 1,
            _ => commits_unavailable += 1,
        }
        if let Some(coverage) = &delta.condition_coverage {
            condition_files_unsupported += coverage.files_unsupported;
        }
        for condition in &delta.conditions {
            condition_languages.insert(condition.language.clone());
            condition_records.push(ConditionRecord {
                commit,
                delta,
                condition,
                anchor: condition_anchor(condition),
            });
        }
        for symbol in &delta.symbols {
            symbol_records.push(SymbolRecord {
                commit,
                symbol,
                anchor: symbol_anchor(symbol),
            });
        }
    }

    // Build identity chains.
    let mut condition_uf = UnionFind::default();
    for record in &condition_records {
        if let Some(old) = &record.condition.old {
            condition_uf.add(&old.id);
        }
        if let Some(new) = &record.condition.new {
            condition_uf.add(&new.id);
        }
        if let (Some(old), Some(new)) = (&record.condition.old, &record.condition.new) {
            condition_uf.union(&old.id, &new.id);
        }
    }
    let condition_chain_ids: Vec<String> = condition_records
        .iter()
        .map(|record| condition_uf.find(&record.anchor))
        .collect();

    let mut symbol_uf = UnionFind::default();
    for record in &symbol_records {
        let old_key = symbol_old_key(record.symbol);
        let new_key = symbol_new_key(record.symbol);
        match record.symbol.change.as_str() {
            "add" => symbol_uf.add(&new_key),
            "remove" => symbol_uf.add(&old_key),
            _ => symbol_uf.union(&old_key, &new_key),
        }
    }
    let symbol_chain_ids: Vec<String> = symbol_records
        .iter()
        .map(|record| symbol_uf.find(&record.anchor))
        .collect();

    let query_lower = normalized_lower(query);
    let path_filter = query_path.as_ref().map(|_| &considered_paths);
    let condition_modes: Vec<u8> = condition_records
        .iter()
        .map(|record| {
            if path_filter.is_some_and(|paths| !condition_in_paths(record.condition, paths)) {
                0
            } else {
                condition_match_mode(&query_lower, record.condition)
            }
        })
        .collect();
    let symbol_modes: Vec<u8> = symbol_records
        .iter()
        .map(|record| {
            if path_filter.is_some_and(|paths| !symbol_in_paths(record.symbol, paths)) {
                0
            } else {
                symbol_match_mode(&query_lower, record.symbol)
            }
        })
        .collect();
    let best_mode = condition_modes
        .iter()
        .chain(symbol_modes.iter())
        .copied()
        .max()
        .unwrap_or(0);

    let mut matched_condition_chains: BTreeSet<String> = BTreeSet::new();
    let mut matched_symbol_chains: BTreeSet<String> = BTreeSet::new();
    if best_mode > 0 {
        for (index, mode) in condition_modes.iter().enumerate() {
            if *mode == best_mode {
                matched_condition_chains.insert(condition_chain_ids[index].clone());
            }
        }
        for (index, mode) in symbol_modes.iter().enumerate() {
            if *mode == best_mode {
                matched_symbol_chains.insert(symbol_chain_ids[index].clone());
            }
        }
    }

    let mut events: Vec<WhenEvent> = Vec::new();
    let mut introductions: Vec<WhenEvent> = Vec::new();
    let mut chains_without_introduction = 0usize;

    if !matched_condition_chains.is_empty() {
        let mut intro_index: HashMap<String, usize> = HashMap::new();
        for (index, record) in condition_records.iter().enumerate() {
            let chain = &condition_chain_ids[index];
            if !matched_condition_chains.contains(chain) {
                continue;
            }
            if record.condition.change == "add" {
                intro_index.entry(chain.clone()).or_insert(index);
            }
        }
        chains_without_introduction += matched_condition_chains.len() - intro_index.len();
        for (index, record) in condition_records.iter().enumerate() {
            let chain = &condition_chain_ids[index];
            if !matched_condition_chains.contains(chain) {
                continue;
            }
            let commit_view = commit_views
                .get(&record.commit.oid)
                .cloned()
                .unwrap_or_else(|| when_commit(record.commit));
            let pull_request = pr_cache.get(&record.commit.oid).and_then(Option::as_ref);
            let introduced = intro_index.get(chain) == Some(&index);
            let event = condition_event(record, chain, introduced, &commit_view, pull_request);
            if introduced {
                introductions.push(event.clone());
            }
            events.push(event);
        }
    }

    if !matched_symbol_chains.is_empty() {
        let mut intro_index: HashMap<String, usize> = HashMap::new();
        for (index, record) in symbol_records.iter().enumerate() {
            let chain = &symbol_chain_ids[index];
            if !matched_symbol_chains.contains(chain) {
                continue;
            }
            if record.symbol.change == "add" {
                intro_index.entry(chain.clone()).or_insert(index);
            }
        }
        chains_without_introduction += matched_symbol_chains.len() - intro_index.len();
        for (index, record) in symbol_records.iter().enumerate() {
            let chain = &symbol_chain_ids[index];
            if !matched_symbol_chains.contains(chain) {
                continue;
            }
            let commit_view = commit_views
                .get(&record.commit.oid)
                .cloned()
                .unwrap_or_else(|| when_commit(record.commit));
            let pull_request = pr_cache.get(&record.commit.oid).and_then(Option::as_ref);
            let introduced = intro_index.get(chain) == Some(&index);
            let event = symbol_event(record, chain, introduced, &commit_view, pull_request);
            if introduced {
                introductions.push(event.clone());
            }
            events.push(event);
        }
    }

    events.sort_by(|left, right| {
        event_order_key(left, &history_order).cmp(&event_order_key(right, &history_order))
    });
    introductions.sort_by(|left, right| {
        event_order_key(left, &history_order).cmp(&event_order_key(right, &history_order))
    });
    if shallow_history {
        for event in events.iter_mut().chain(introductions.iter_mut()) {
            if event.introduced {
                event.evidence = EvidenceStrength::Unknown;
                if !event
                    .match_evidence
                    .iter()
                    .any(|token| token == "shallow_history")
                {
                    event.match_evidence.push("shallow_history".to_string());
                }
            }
        }
        notes.push(
            "The history index reports a shallow repository; an add at the shallow edge may not be the true introduction, so introduction evidence is unknown."
                .to_string(),
        );
    }

    let events_without_pr = events
        .iter()
        .filter(|event| event.pull_request.is_none())
        .map(|event| event.commit.oid.clone())
        .collect::<HashSet<_>>();
    let commits_without_pull_request = events_without_pr.len();

    let events_truncated = limit > 0 && events.len() > limit;
    if events_truncated {
        events.truncate(limit);
    }

    let kind = match (
        !matched_condition_chains.is_empty(),
        !matched_symbol_chains.is_empty(),
    ) {
        (true, true) => "mixed",
        (true, false) => "condition",
        (false, true) => "symbol",
        (false, false) => "not_found",
    };
    let match_mode = match best_mode {
        2 => "exact",
        1 => "substring",
        _ => "none",
    };
    if best_mode == 0 {
        notes.push(
            "No condition expression or declaration/field name in the considered commits matched the query."
                .to_string(),
        );
    }

    let mut owners: Vec<alain_core::OwnersResponse> = Vec::new();
    if let Some(query_path) = &query_path {
        if root.join(query_path).is_file() {
            match memory::owners(root, query_path) {
                Ok(response) => owners.push(response),
                Err(error) => notes.push(format!(
                    "Ownership for `{query_path}` could not be resolved: {error:#}"
                )),
            }
        } else {
            notes.push(format!(
                "`{query_path}` does not exist in the current tree; current CODEOWNERS ownership is unavailable."
            ));
        }
    }

    if query_path.is_some() {
        notes.push(
            "Semantic history follows renames and cross-file move events within the path/round cap; unchanged conditions and fields have no event.".to_string(),
        );
    } else if !build_all {
        let indexed = considered_oids.len();
        if indexed < history.commits.len() {
            notes.push(format!(
                "No --path was given; only {indexed} of {} history commit(s) were already in the semantic history cache. Use --path to index one file or --all to index the rest.",
                history.commits.len()
            ));
        }
    }
    notes.push(
        "Semantic deltas are parser/matcher facts from cdiff, not proof of intent; condition extraction is TypeScript/JavaScript/TSX-only in this revision."
            .to_string(),
    );
    if semantic_index_rebuilt {
        notes.push(
            "The semantic history cache was rebuilt for this query; the previous file was not treated as current."
                .to_string(),
        );
    }
    if merge_commits_skipped > 0 {
        notes.push(format!(
            "{merge_commits_skipped} merge commit(s) were not semantically diffed; their changes are attributed to the commits they merge."
        ));
    }
    if commits_unavailable > 0 {
        notes.push(format!(
            "{commits_unavailable} considered commit(s) could not be semantically compared and are counted as unknown."
        ));
    }
    if chains_without_introduction > 0 {
        notes.push(format!(
            "No introduction commit was found in the indexed history for {chains_without_introduction} matched chain(s); the earliest recorded event is shown."
        ));
    }
    if matched_condition_chains.len() + matched_symbol_chains.len() > 1 {
        notes.push(format!(
            "{} matching histories were found; they were not merged. Add --path or a more specific query to disambiguate.",
            matched_condition_chains.len() + matched_symbol_chains.len()
        ));
    }
    if commits_without_pull_request > 0 {
        notes.push(format!(
            "{commits_without_pull_request} commit(s) in the result have no linked PR metadata; PR numbers are inferred from subjects when possible."
        ));
    }
    if condition_files_unsupported > 0 {
        notes.push(format!(
            "Condition extraction did not scan {condition_files_unsupported} changed parsed file occurrence(s) in languages with no condition extractor."
        ));
    }
    if path_expansion_truncated {
        notes.push(
            "The path/move expansion cap was reached; additional history may exist outside the considered paths."
                .to_string(),
        );
    }

    let mut evidence = EvidenceSummary::default();
    for event in &events {
        match event.evidence {
            EvidenceStrength::Confirmed => evidence.confirmed += 1,
            EvidenceStrength::Lexical => evidence.lexical += 1,
            EvidenceStrength::Inferred => evidence.inferred += 1,
            EvidenceStrength::Unknown => evidence.unknown += 1,
        }
    }
    for owner in &owners {
        evidence.add(&owner.evidence);
    }
    if commits_unavailable > 0 {
        evidence.unknown += commits_unavailable;
    }
    if chains_without_introduction > 0 {
        evidence.unknown += chains_without_introduction;
    }

    let event_commit_count = events
        .iter()
        .map(|event| event.commit.oid.clone())
        .collect::<HashSet<_>>()
        .len();
    let summary = format!(
        "when \"{query}\": {} introduction(s), {} event(s), {} commit(s){}",
        introductions.len(),
        events.len(),
        event_commit_count,
        query_path
            .as_ref()
            .map(|path| format!(" · {path}"))
            .unwrap_or_default()
    );
    let coverage = WhenCoverage {
        history_index_used: true,
        semantic_index_found,
        semantic_index_rebuilt,
        semantic_index_saved,
        commits_in_history: history.commits.len(),
        commits_semantically_indexed: store.commits.len(),
        commits_considered: considered_oids.len(),
        commits_processed: processed_this_call,
        commits_unavailable,
        merge_commits_skipped,
        commits_without_pull_request,
        shallow_history,
        condition_languages: condition_languages.into_iter().collect(),
        condition_files_unsupported,
        event_limit: limit,
        events_truncated,
        notes,
    };
    Ok(WhenResponse {
        query: query.to_string(),
        path: query_path,
        kind: kind.to_string(),
        match_mode: match_mode.to_string(),
        paths: considered_paths.into_iter().collect(),
        introductions,
        events,
        owners,
        evidence,
        summary,
        coverage,
    })
}
