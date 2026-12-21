use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{json, Value};

use crate::hash::{hash_tokens, jaccard_sorted, name_similarity};
use crate::model::{
    Container, ContainerKind, ContainerOrigin, FileUnit, Language, ParseQuality, SourceRange,
    Symbol, SymbolKind, Token,
};
use crate::schema::{
    Change, ChangeType, ConfidenceBucket, ContainerChange, FileChange, FileChangeType, Location,
    Options,
};

/// Body similarity that is strong enough on its own to call a cross-file
/// same-name pair a move. Matches the fuzzy matcher's floor.
const MOVE_BODY_SIMILARITY: f64 = 0.45;

/// A weaker body signal only becomes a move when the same pair of files has
/// another, strongly matching declaration: that is the shape of a file
/// consolidation, where duplicate scripts fold into one new file.
const CORROBORATING_IDENTIFIER_SIMILARITY: f64 = 0.50;

/// Two declarations in different files are treated as copies of one symbol
/// (and only one of them is reported) when their bodies agree this closely.
const DUPLICATE_BODY_SIMILARITY: f64 = 0.45;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum MatchStage {
    Identity,
    SameQualifiedName,
    ExactBody,
    SameFileSignature,
    ParentMapped,
    Fuzzy,
}

#[derive(Clone, Debug)]
struct Pair {
    old_idx: usize,
    new_idx: usize,
    stage: MatchStage,
    score: f64,
    ambiguous: bool,
}

#[derive(Clone, Debug, Default)]
pub struct MatchContext {
    /// old path -> new path for files moved/renamed as a whole.
    pub file_moves: HashMap<String, String>,
    pub file_changes: Vec<FileChange>,
    pub degraded_files: HashSet<String>,
}

impl MatchContext {
    pub fn add_file_move(&mut self, old_path: &str, new_path: &str, confidence: f64) {
        if old_path == new_path {
            return;
        }
        let kind = file_move_type(old_path, new_path);
        self.file_moves
            .insert(old_path.to_string(), new_path.to_string());
        let mut attributes = BTreeMap::new();
        crate::schema::annotate_migration(&mut attributes, new_path);
        self.file_changes.push(FileChange {
            kind,
            old_path: Some(old_path.to_string()),
            new_path: Some(new_path.to_string()),
            confidence,
            attributes,
            insertions: None,
            deletions: None,
            role: crate::schema::file_role(new_path),
        });
    }
}

#[derive(Clone, Debug, Default)]
pub struct MatcherResult {
    pub changes: Vec<Change>,
    pub container_changes: Vec<ContainerChange>,
    pub file_changes: Vec<FileChange>,
}

pub fn diff_units(old: &FileUnit, new: &FileUnit, options: &Options) -> MatcherResult {
    let mut context = MatchContext::default();
    if old.parse_quality == ParseQuality::Degraded {
        context.degraded_files.insert(old.path.clone());
    }
    if new.parse_quality == ParseQuality::Degraded {
        context.degraded_files.insert(new.path.clone());
    }
    if old.path != new.path && !old.path.is_empty() && !new.path.is_empty() {
        context.add_file_move(&old.path, &new.path, 1.0);
    }
    diff_symbols_with_containers(
        &old.symbols,
        &new.symbols,
        &old.containers,
        &new.containers,
        options,
        &context,
    )
}

pub fn diff_symbols(
    old_symbols: &[Symbol],
    new_symbols: &[Symbol],
    options: &Options,
    context: &MatchContext,
) -> MatcherResult {
    diff_symbols_with_containers(old_symbols, new_symbols, &[], &[], options, context)
}

/// Diff two sides where the caller aggregated symbols and containers from more
/// than one file (the git path). Symbol and container identity is
/// file-qualified, so aggregation is safe.
#[allow(clippy::too_many_arguments)]
pub fn diff_symbols_with_containers(
    old_symbols: &[Symbol],
    new_symbols: &[Symbol],
    old_containers: &[Container],
    new_containers: &[Container],
    options: &Options,
    context: &MatchContext,
) -> MatcherResult {
    let mut pairs = Vec::new();
    let mut old_used = vec![false; old_symbols.len()];
    let mut new_used = vec![false; new_symbols.len()];

    match_identity(
        old_symbols,
        new_symbols,
        context,
        &mut pairs,
        &mut old_used,
        &mut new_used,
    );
    let corroborated = corroborated_file_pairs(old_symbols, new_symbols, context);
    match_same_qualified_name(
        old_symbols,
        new_symbols,
        context,
        &corroborated,
        &mut pairs,
        &mut old_used,
        &mut new_used,
    );
    match_exact_body(
        old_symbols,
        new_symbols,
        &mut pairs,
        &mut old_used,
        &mut new_used,
    );
    match_same_file_signature(
        old_symbols,
        new_symbols,
        &mut pairs,
        &mut old_used,
        &mut new_used,
        context,
    );
    match_fuzzy(
        old_symbols,
        new_symbols,
        options,
        context,
        &mut pairs,
        &mut old_used,
        &mut new_used,
    );
    let parent_map = build_parent_move_map(old_symbols, new_symbols, &pairs);
    match_children_of_moved_parents(
        old_symbols,
        new_symbols,
        &parent_map,
        &mut pairs,
        &mut old_used,
        &mut new_used,
    );
    canonicalize_duplicate_moves(old_symbols, new_symbols, &mut pairs, &mut old_used);

    let rename_map = build_rename_map(old_symbols, new_symbols, &pairs);
    let parent_move_map = build_parent_move_map(old_symbols, new_symbols, &pairs);
    let container_match = match_containers(
        old_containers,
        new_containers,
        &rename_map,
        context,
        old_symbols,
        new_symbols,
    );

    let mut result = MatcherResult {
        changes: Vec::new(),
        container_changes: container_match.changes.clone(),
        file_changes: context.file_changes.clone(),
    };

    for pair in &pairs {
        let old_sym = &old_symbols[pair.old_idx];
        let new_sym = &new_symbols[pair.new_idx];

        let (body_changed, references_propagated) =
            body_change_status(old_sym, new_sym, &rename_map);
        let (sig_changed, signature_propagated) =
            signature_change_status(old_sym, new_sym, &rename_map);
        let mut evidence = base_evidence(old_sym, new_sym, pair, body_changed, sig_changed);
        if references_propagated {
            push_once(&mut evidence, "references_propagated");
        }
        if signature_propagated {
            push_once(&mut evidence, "signature_propagated");
        }

        let name_changed = old_sym.name != new_sym.name;
        let parent_changed = old_sym.parent != new_sym.parent;
        let file_changed = old_sym.file != new_sym.file;
        let metadata_changed = old_sym.metadata != new_sym.metadata;
        let branch_changed = old_sym.branch != new_sym.branch;
        let moved_with_file = context
            .file_moves
            .get(&old_sym.file)
            .map(|new_path| new_path == &new_sym.file)
            .unwrap_or(false);
        let moved_with_parent = parent_changed
            && parent_move_map
                .get(old_sym.parent.as_deref().unwrap_or(""))
                .map(|new_parent| Some(new_parent.as_str()) == new_sym.parent.as_deref())
                .unwrap_or(false);
        let container_move = container_match.membership_move(old_sym, new_sym);
        let moved_with_container = container_move.is_some();

        // A module/namespace declaration is represented by its container
        // change; the declaration symbol must not duplicate it.
        if matches!(old_sym.kind, SymbolKind::Module)
            && declares_container(old_sym, new_sym, old_containers, new_containers)
        {
            continue;
        }

        // A pure file move, parent move or container move explains the
        // container change; the symbol itself is not a move.
        let only_file_move = moved_with_file && !parent_changed && !moved_with_container;
        if only_file_move || moved_with_parent || moved_with_container {
            if !sig_changed
                && !body_changed
                && !name_changed
                && !metadata_changed
                && !branch_changed
            {
                continue;
            }
            let change_type = if name_changed
                && !sig_changed
                && !body_changed
                && !metadata_changed
                && !branch_changed
            {
                ChangeType::Rename
            } else {
                ChangeType::Modify
            };
            let mut attributes = BTreeMap::new();
            if moved_with_file {
                attributes.insert("moved_with_file".to_string(), Value::Bool(true));
            }
            if moved_with_parent {
                attributes.insert("moved_with_parent".to_string(), Value::Bool(true));
            }
            if let Some((old_container, new_container)) = &container_move {
                attributes.insert(
                    "moved_with_container".to_string(),
                    json!({
                        "before": old_container.clone(),
                        "after": new_container.clone(),
                    }),
                );
            }
            if name_changed {
                attributes.insert(
                    "renamed_from".to_string(),
                    Value::String(old_sym.name.clone()),
                );
            }
            result.changes.push(build_change(
                change_type,
                old_sym,
                new_sym,
                sig_changed,
                body_changed,
                name_changed,
                metadata_changed,
                branch_changed,
                evidence,
                confidence_for(pair, old_sym, new_sym),
                pair.ambiguous,
                attributes,
            ));
            continue;
        }

        let moved = file_changed || parent_changed;
        let change_type = match (
            moved,
            name_changed,
            sig_changed || body_changed || metadata_changed || branch_changed,
        ) {
            (true, _, false) => Some(ChangeType::Move),
            (true, _, true) => Some(ChangeType::Move),
            (false, true, false) => Some(ChangeType::Rename),
            (false, true, true) => Some(ChangeType::Modify),
            (false, false, true) => Some(ChangeType::Modify),
            (false, false, false) => None,
        };

        let Some(change_type) = change_type else {
            continue;
        };

        let mut attributes = BTreeMap::new();
        if name_changed {
            attributes.insert(
                "renamed_from".to_string(),
                Value::String(old_sym.name.clone()),
            );
        }

        result.changes.push(build_change(
            change_type,
            old_sym,
            new_sym,
            sig_changed,
            body_changed,
            name_changed,
            metadata_changed,
            branch_changed,
            evidence,
            confidence_for(pair, old_sym, new_sym),
            pair.ambiguous,
            attributes,
        ));
    }

    for (idx, sym) in old_symbols.iter().enumerate() {
        if old_used[idx] || suppressed_declaration(sym, old_containers, new_containers) {
            continue;
        }
        result.changes.push(removed_change(sym));
    }
    for (idx, sym) in new_symbols.iter().enumerate() {
        if new_used[idx] || suppressed_declaration(sym, old_containers, new_containers) {
            continue;
        }
        result.changes.push(added_change(sym));
    }

    cap_degraded(&mut result.changes, context);
    cap_degraded_containers(&mut result.container_changes, context);
    collapse_degraded_documents(
        &mut result.changes,
        &mut result.container_changes,
        old_symbols,
        new_symbols,
        context,
    );
    sort_changes(&mut result.changes);
    sort_container_changes(&mut result.container_changes);
    for change in &mut result.changes {
        let path = change
            .new
            .as_ref()
            .or(change.old.as_ref())
            .map(|location| location.file.clone());
        change.role = path.as_deref().and_then(crate::schema::file_role);
        if let (Some(path), Some(crate::schema::FileRole::Migration)) =
            (path.as_deref(), change.role)
        {
            crate::schema::annotate_migration(&mut change.attributes, path);
        }
    }
    for change in &mut result.container_changes {
        let path = change
            .new
            .as_ref()
            .or(change.old.as_ref())
            .map(|location| location.file.clone());
        change.role = path.as_deref().and_then(crate::schema::file_role);
        if let (Some(path), Some(crate::schema::FileRole::Migration)) =
            (path.as_deref(), change.role)
        {
            crate::schema::annotate_migration(&mut change.attributes, path);
        }
    }
    result
}

/// A module/namespace declaration symbol is suppressed when a matching
/// container exists on either side: the container layer owns the change,
/// including its public visibility and ranges.
fn suppressed_declaration(
    sym: &Symbol,
    old_containers: &[Container],
    new_containers: &[Container],
) -> bool {
    matches!(sym.kind, SymbolKind::Module)
        && declaring_container(sym, old_containers, new_containers).is_some()
}

fn declares_container(
    old: &Symbol,
    new: &Symbol,
    old_containers: &[Container],
    new_containers: &[Container],
) -> bool {
    declaring_container(old, old_containers, new_containers).is_some()
        || declaring_container(new, old_containers, new_containers).is_some()
}

fn declaring_container<'a>(
    sym: &Symbol,
    old_containers: &'a [Container],
    new_containers: &'a [Container],
) -> Option<&'a Container> {
    if !matches!(sym.kind, SymbolKind::Module) {
        return None;
    }
    old_containers
        .iter()
        .chain(new_containers.iter())
        .find(|container| {
            container.file == sym.file
                && container.qualified_name == sym.qualified_name
                && matches!(
                    container.kind,
                    ContainerKind::Module | ContainerKind::Namespace
                )
        })
}

fn cap_degraded(changes: &mut [Change], context: &MatchContext) {
    if context.degraded_files.is_empty() {
        return;
    }
    for change in changes {
        let degraded = change
            .old
            .as_ref()
            .map(|location| context.degraded_files.contains(&location.file))
            .unwrap_or(false)
            || change
                .new
                .as_ref()
                .map(|location| context.degraded_files.contains(&location.file))
                .unwrap_or(false);
        if degraded {
            change.confidence = change.confidence.min(0.69);
            change.confidence_bucket = Some(ConfidenceBucket::from_score(change.confidence));
            push_once(&mut change.evidence, "parse_degraded");
        }
    }
}

fn cap_degraded_containers(changes: &mut [ContainerChange], context: &MatchContext) {
    if context.degraded_files.is_empty() {
        return;
    }
    for change in changes {
        let degraded = change
            .old
            .as_ref()
            .map(|location| context.degraded_files.contains(&location.file))
            .unwrap_or(false)
            || change
                .new
                .as_ref()
                .map(|location| context.degraded_files.contains(&location.file))
                .unwrap_or(false);
        if degraded {
            change.confidence = change.confidence.min(0.69);
            change.confidence_bucket = Some(ConfidenceBucket::from_score(change.confidence));
            push_once(&mut change.evidence, "parse_degraded");
        }
    }
}

/// A degraded document parse collapses to one `document` placeholder symbol,
/// so matching it against a successfully parsed side would report every key on
/// that side as a removal. That is a lie: the keys were not deleted, the new
/// document just could not be read. Replace all key-level deltas for that file
/// with a single whole-document change. Removals in this state are never
/// breaking, so `--fail-on breaking` cannot fire on unparseable input.
fn collapse_degraded_documents(
    changes: &mut Vec<Change>,
    container_changes: &mut Vec<ContainerChange>,
    old_symbols: &[Symbol],
    new_symbols: &[Symbol],
    context: &MatchContext,
) {
    if context.degraded_files.is_empty() {
        return;
    }
    let mut handled: HashSet<(String, String)> = HashSet::new();
    for degraded in &context.degraded_files {
        if !Language::from_extension(degraded)
            .map(Language::is_document)
            .unwrap_or(false)
        {
            continue;
        }
        // Resolve the other side of a whole-file rename, if any.
        let old_path = context
            .file_moves
            .iter()
            .find(|(_, new_path)| *new_path == degraded)
            .map(|(old_path, _)| old_path.clone())
            .unwrap_or_else(|| degraded.clone());
        let new_path = context
            .file_moves
            .get(degraded)
            .cloned()
            .unwrap_or_else(|| degraded.clone());
        if !handled.insert((old_path.clone(), new_path.clone())) {
            continue;
        }

        changes.retain(|change| {
            !change
                .old
                .as_ref()
                .map(|location| location.file == old_path || location.file == new_path)
                .unwrap_or(false)
                && !change
                    .new
                    .as_ref()
                    .map(|location| location.file == old_path || location.file == new_path)
                    .unwrap_or(false)
        });
        container_changes.retain(|change| {
            !change
                .old
                .as_ref()
                .map(|location| location.file == old_path || location.file == new_path)
                .unwrap_or(false)
                && !change
                    .new
                    .as_ref()
                    .map(|location| location.file == old_path || location.file == new_path)
                    .unwrap_or(false)
        });

        let old_span = document_span(old_symbols, &old_path);
        let new_span = document_span(new_symbols, &new_path);
        let (kind, old, new) = match (old_span, new_span) {
            (Some(range), Some(new_range)) => (
                ChangeType::Modify,
                Some(document_location(&old_path, range)),
                Some(document_location(&new_path, new_range)),
            ),
            (None, Some(new_range)) => (
                ChangeType::Add,
                None,
                Some(document_location(&new_path, new_range)),
            ),
            (Some(range), None) => (
                ChangeType::Remove,
                Some(document_location(&old_path, range)),
                None,
            ),
            (None, None) => continue,
        };

        let mut attributes = BTreeMap::new();
        attributes.insert("breaking".to_string(), Value::Bool(false));
        attributes.insert("public".to_string(), Value::Bool(true));
        attributes.insert("whole_document".to_string(), Value::Bool(true));
        let confidence = 0.69;
        changes.push(Change {
            id: format!(
                "chg_{}",
                short_hash(&format!(
                    "document:{}:{}:{}",
                    old_path,
                    new_path,
                    kind.as_str()
                ))
            ),
            kind,
            symbol_kind: SymbolKind::Module,
            name: "document".to_string(),
            old,
            new,
            confidence,
            confidence_bucket: Some(ConfidenceBucket::from_score(confidence)),
            evidence: vec!["parse_degraded".to_string(), "whole_document".to_string()],
            attributes,
            hunks: Vec::new(),
            hunks_truncated: false,
            impact: None,
            role: None,
        });
    }
}

/// Whole-side range for a document. A degraded side carries one `document`
/// symbol over the whole file; a healthy side carries one symbol per leaf, so
/// use the widest end line and start at line 1.
fn document_span(symbols: &[Symbol], file: &str) -> Option<SourceRange> {
    let mut end_line = 0u32;
    let mut found = false;
    for symbol in symbols.iter().filter(|symbol| symbol.file == file) {
        found = true;
        end_line = end_line.max(symbol.range.end_line);
    }
    found.then(|| SourceRange {
        start_line: 1,
        start_column: 1,
        end_line: end_line.max(1),
        end_column: 1,
    })
}

fn document_location(file: &str, range: SourceRange) -> Location {
    Location {
        file: file.to_string(),
        qualified_name: "document".to_string(),
        range,
        branch: None,
    }
}

fn match_identity(
    old: &[Symbol],
    new: &[Symbol],
    context: &MatchContext,
    pairs: &mut Vec<Pair>,
    old_used: &mut [bool],
    new_used: &mut [bool],
) {
    let mut by_hash: HashMap<[u8; 32], Vec<usize>> = HashMap::new();
    for (idx, sym) in new.iter().enumerate() {
        by_hash.entry(sym.identity_hash).or_default().push(idx);
    }
    for (old_idx, old_sym) in old.iter().enumerate() {
        if old_used[old_idx] {
            continue;
        }
        let Some(candidates) = by_hash.get(&old_sym.identity_hash) else {
            continue;
        };
        // A copy elsewhere must not consume the original: when the same body
        // survives in the old symbol's own file (possibly renamed), pair that
        // continuation first and leave the copy as an addition.
        let copy_elsewhere = candidates.iter().any(|idx| {
            !new_used[*idx] && !same_logical_file(&old_sym.file, &new[*idx].file, context)
        });
        if copy_elsewhere {
            if let Some(new_idx) = same_file_continuation(old_sym, new, context, new_used) {
                let stage = if new[new_idx].identity_hash == old_sym.identity_hash {
                    MatchStage::Identity
                } else {
                    MatchStage::ExactBody
                };
                let score = if stage == MatchStage::Identity {
                    1.0
                } else {
                    0.97
                };
                pairs.push(Pair {
                    old_idx,
                    new_idx,
                    stage,
                    score,
                    ambiguous: false,
                });
                old_used[old_idx] = true;
                new_used[new_idx] = true;
                continue;
            }
        }
        if let Some(new_idx) = choose_candidate(old_sym, new, candidates, new_used) {
            pairs.push(Pair {
                old_idx,
                new_idx,
                stage: MatchStage::Identity,
                score: 1.0,
                ambiguous: false,
            });
            old_used[old_idx] = true;
            new_used[new_idx] = true;
        }
    }
}

fn same_logical_file(old_file: &str, new_file: &str, context: &MatchContext) -> bool {
    old_file == new_file
        || context
            .file_moves
            .get(old_file)
            .map(|moved_to| moved_to == new_file)
            .unwrap_or(false)
}

/// An unused symbol in the old symbol's own file (or the file it was renamed
/// to) with the same body. Used only to protect a surviving declaration from
/// being consumed by a copy that appeared elsewhere.
fn same_file_continuation(
    old: &Symbol,
    new: &[Symbol],
    context: &MatchContext,
    new_used: &[bool],
) -> Option<usize> {
    let mut best: Option<(usize, u32, bool, bool)> = None;
    for (idx, sym) in new.iter().enumerate() {
        if new_used[idx]
            || sym.kind != old.kind
            || sym.body_hash != old.body_hash
            || !same_logical_file(&old.file, &sym.file, context)
        {
            continue;
        }
        let key = (
            line_distance(old, sym),
            sym.name != old.name,
            sym.signature_hash != old.signature_hash,
        );
        if best
            .map(|(_, distance, renamed, resig)| key < (distance, renamed, resig))
            .unwrap_or(true)
        {
            best = Some((idx, key.0, key.1, key.2));
        }
    }
    best.map(|(idx, ..)| idx)
}

#[allow(clippy::too_many_arguments)]
fn match_same_qualified_name(
    old: &[Symbol],
    new: &[Symbol],
    context: &MatchContext,
    corroborated: &HashSet<(String, String)>,
    pairs: &mut Vec<Pair>,
    old_used: &mut [bool],
    new_used: &mut [bool],
) {
    let mut by_name: HashMap<(SymbolKind, &str, Option<&str>), Vec<usize>> = HashMap::new();
    for (idx, sym) in new.iter().enumerate() {
        by_name
            .entry((
                sym.kind,
                sym.qualified_name.as_str(),
                branch_leaf(sym.branch.as_deref()),
            ))
            .or_default()
            .push(idx);
    }
    for (old_idx, old_sym) in old.iter().enumerate() {
        if old_used[old_idx] {
            continue;
        }
        let Some(candidates) = by_name.get(&(
            old_sym.kind,
            old_sym.qualified_name.as_str(),
            branch_leaf(old_sym.branch.as_deref()),
        )) else {
            continue;
        };
        // A same qualified name is not enough across files: two unrelated
        // functions can share `init`. Require body evidence or a corroborating
        // move between the same two files, so only real relocations pair.
        let viable: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|idx| {
                !new_used[*idx]
                    && cross_file_move_plausible(old_sym, &new[*idx], context, corroborated)
            })
            .collect();
        if let Some(new_idx) = choose_candidate(old_sym, new, &viable, new_used) {
            pairs.push(Pair {
                old_idx,
                new_idx,
                stage: MatchStage::SameQualifiedName,
                score: 0.95,
                ambiguous: false,
            });
            old_used[old_idx] = true;
            new_used[new_idx] = true;
        }
    }
}

/// File pairs where a strong symbol match already proves that a declaration
/// moved from one file to the other. This lets a heavily rewritten sibling
/// move with its file instead of being reported as remove + add.
fn corroborated_file_pairs(
    old: &[Symbol],
    new: &[Symbol],
    context: &MatchContext,
) -> HashSet<(String, String)> {
    let mut by_name: HashMap<(SymbolKind, &str), Vec<usize>> = HashMap::new();
    for (idx, sym) in new.iter().enumerate() {
        by_name
            .entry((sym.kind, sym.name.as_str()))
            .or_default()
            .push(idx);
    }
    let mut out: HashSet<(String, String)> = context
        .file_moves
        .iter()
        .map(|(old_path, new_path)| (old_path.clone(), new_path.clone()))
        .collect();
    for old_sym in old {
        let Some(candidates) = by_name.get(&(old_sym.kind, old_sym.name.as_str())) else {
            continue;
        };
        for &new_idx in candidates {
            let new_sym = &new[new_idx];
            if old_sym.file == new_sym.file {
                continue;
            }
            if strong_body_match(old_sym, new_sym) {
                out.insert((old_sym.file.clone(), new_sym.file.clone()));
            }
        }
    }
    out
}

fn strong_body_match(old: &Symbol, new: &Symbol) -> bool {
    if old.body_hash == new.body_hash {
        return true;
    }
    !old.shingles.is_empty()
        && !new.shingles.is_empty()
        && jaccard_sorted(&old.shingles, &new.shingles) >= MOVE_BODY_SIMILARITY
}

fn cross_file_move_plausible(
    old: &Symbol,
    new: &Symbol,
    context: &MatchContext,
    corroborated: &HashSet<(String, String)>,
) -> bool {
    if old.file == new.file {
        return true;
    }
    if context
        .file_moves
        .get(&old.file)
        .map(|moved_to| moved_to == &new.file)
        .unwrap_or(false)
    {
        return true;
    }
    if strong_body_match(old, new) {
        return true;
    }
    let moderate = old.kind == new.kind
        && old.name == new.name
        && old.parent == new.parent
        && size_ratio(old, new) >= 0.5
        && identifier_similarity(old, new) >= CORROBORATING_IDENTIFIER_SIMILARITY;
    if !moderate {
        return false;
    }
    // A same-signature rewrite keeps enough of the declaration to be a move on
    // its own. A changed signature needs the sibling-move corroboration that
    // marks a file consolidation; a lone same-named function in an unrelated
    // file has neither.
    old.signature_hash == new.signature_hash
        || corroborated.contains(&(old.file.clone(), new.file.clone()))
}

/// Jaccard similarity of the identifier sets in two bodies. Punctuation and
/// keywords are ignored so two implementations of the same function remain
/// recognisable while unrelated functions with the same name do not.
fn identifier_similarity(old: &Symbol, new: &Symbol) -> f64 {
    let old_idents: HashSet<&str> = old
        .body_tokens
        .iter()
        .filter(|token| token.is_ident)
        .map(|token| token.text.as_ref())
        .collect();
    let new_idents: HashSet<&str> = new
        .body_tokens
        .iter()
        .filter(|token| token.is_ident)
        .map(|token| token.text.as_ref())
        .collect();
    if old_idents.is_empty() && new_idents.is_empty() {
        return 1.0;
    }
    let intersection = old_idents.intersection(&new_idents).count();
    let union = old_idents.union(&new_idents).count();
    intersection as f64 / union as f64
}

fn match_exact_body(
    old: &[Symbol],
    new: &[Symbol],
    pairs: &mut Vec<Pair>,
    old_used: &mut [bool],
    new_used: &mut [bool],
) {
    let mut by_body: HashMap<[u8; 32], Vec<usize>> = HashMap::new();
    for (idx, sym) in new.iter().enumerate() {
        if new_used[idx] {
            continue;
        }
        by_body.entry(sym.body_hash).or_default().push(idx);
    }
    let old_children = child_names_by_parent(old);
    let new_children = child_names_by_parent(new);
    for (old_idx, old_sym) in old.iter().enumerate() {
        let min_body_tokens = if matches!(
            old_sym.kind,
            SymbolKind::Class
                | SymbolKind::Interface
                | SymbolKind::Struct
                | SymbolKind::Enum
                | SymbolKind::TypeAlias
                | SymbolKind::Module
                | SymbolKind::Const
                | SymbolKind::Var
                | SymbolKind::Field
                | SymbolKind::Macro
        ) {
            1
        } else {
            6
        };
        if old_used[old_idx] || old_sym.body_tokens.len() < min_body_tokens {
            continue;
        }
        let Some(candidates) = by_body.get(&old_sym.body_hash) else {
            continue;
        };
        let viable: Vec<usize> = candidates
            .iter()
            .copied()
            .filter(|idx| !new_used[*idx])
            .filter(|idx| new[*idx].kind == old_sym.kind)
            .collect();
        let score_of = |idx: usize| {
            let sym = &new[idx];
            let same_name = sym.name == old_sym.name;
            let same_scope = sym.parent == old_sym.parent;
            let same_file = sym.file == old_sym.file;
            let child_overlap = child_overlap(
                &old_children,
                &new_children,
                &old_sym.qualified_name,
                &sym.qualified_name,
            );
            (
                branch_leaf(sym.branch.as_deref()) == branch_leaf(old_sym.branch.as_deref()),
                child_overlap,
                same_name,
                same_scope,
                same_file,
            )
        };
        let best_score = viable.iter().map(|idx| score_of(*idx)).max();
        let ambiguous = viable
            .iter()
            .filter(|idx| Some(score_of(**idx)) == best_score)
            .count()
            > 1;
        let candidate = viable.iter().copied().max_by_key(|idx| score_of(*idx));
        if let Some(new_idx) = candidate {
            let sym = &new[new_idx];
            let score = if sym.name == old_sym.name && sym.signature_hash == old_sym.signature_hash
            {
                0.99
            } else {
                0.97
            };
            pairs.push(Pair {
                old_idx,
                new_idx,
                stage: MatchStage::ExactBody,
                score,
                ambiguous,
            });
            old_used[old_idx] = true;
            new_used[new_idx] = true;
        }
    }
}

fn child_names_by_parent(symbols: &[Symbol]) -> HashMap<&str, HashSet<&str>> {
    let mut out: HashMap<&str, HashSet<&str>> = HashMap::new();
    for symbol in symbols {
        if let Some(parent) = symbol.parent.as_deref() {
            out.entry(parent).or_default().insert(symbol.name.as_str());
        }
    }
    out
}

fn child_overlap(
    old_children: &HashMap<&str, HashSet<&str>>,
    new_children: &HashMap<&str, HashSet<&str>>,
    old_parent: &str,
    new_parent: &str,
) -> usize {
    let empty = HashSet::new();
    let old_names = old_children.get(old_parent).unwrap_or(&empty);
    let new_names = new_children.get(new_parent).unwrap_or(&empty);
    old_names.intersection(new_names).count()
}

fn match_fuzzy(
    old: &[Symbol],
    new: &[Symbol],
    options: &Options,
    context: &MatchContext,
    pairs: &mut Vec<Pair>,
    old_used: &mut [bool],
    new_used: &mut [bool],
) {
    let mut index: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, sym) in new.iter().enumerate() {
        if new_used[idx] {
            continue;
        }
        for shingle in &sym.shingles {
            index.entry(*shingle).or_default().push(idx);
        }
    }

    let mut edges: Vec<(f64, usize, usize)> = Vec::new();
    for (old_idx, old_sym) in old.iter().enumerate() {
        if old_used[old_idx] {
            continue;
        }
        let mut overlap: HashMap<usize, usize> = HashMap::new();
        for shingle in &old_sym.shingles {
            if let Some(candidates) = index.get(shingle) {
                for idx in candidates {
                    if new_used[*idx] || new[*idx].kind != old_sym.kind {
                        continue;
                    }
                    *overlap.entry(*idx).or_default() += 1;
                }
            }
        }
        for (new_idx, shared) in overlap {
            if shared == 0 {
                continue;
            }
            let new_sym = &new[new_idx];
            let size_ratio = size_ratio(old_sym, new_sym);
            if size_ratio < 0.35 {
                continue;
            }
            let body_sim = jaccard_sorted(&old_sym.shingles, &new_sym.shingles);
            if body_sim < 0.45 {
                continue;
            }
            let sig_sim = if old_sym.signature_hash == new_sym.signature_hash {
                1.0
            } else {
                0.5
            };
            let name_sim = name_similarity(&old_sym.name, &new_sym.name);
            let tiny_body = old_sym.body_tokens.len() < 6 || new_sym.body_tokens.len() < 6;
            // A known whole-file move makes the two paths the same logical
            // file, so a rename inside a renamed file still matches.
            let same_file = old_sym.file == new_sym.file
                || context
                    .file_moves
                    .get(&old_sym.file)
                    .map(|moved_to| moved_to == &new_sym.file)
                    .unwrap_or(false);
            let scoped =
                same_file || (old_sym.parent.is_some() && old_sym.parent == new_sym.parent);
            if tiny_body && !scoped && name_sim < 0.35 {
                continue;
            }
            let scope_sim = if same_file && old_sym.parent == new_sym.parent {
                1.0
            } else if same_file || old_sym.parent == new_sym.parent {
                0.6
            } else {
                0.2
            };
            let score = 0.65 * body_sim + 0.20 * sig_sim + 0.10 * name_sim + 0.05 * scope_sim;
            if score >= options.min_confidence {
                edges.push((score, old_idx, new_idx));
            }
        }
    }

    let mut per_old: HashMap<usize, Vec<(f64, usize)>> = HashMap::new();
    let mut per_new: HashMap<usize, Vec<(f64, usize)>> = HashMap::new();
    for &(score, old_idx, new_idx) in &edges {
        per_old.entry(old_idx).or_default().push((score, new_idx));
        per_new.entry(new_idx).or_default().push((score, old_idx));
    }
    let mut edges: Vec<(f64, usize, usize, bool)> = edges
        .into_iter()
        .map(|(score, old_idx, new_idx)| {
            let ambiguous_old = per_old[&old_idx].iter().any(|(other_score, other_new)| {
                *other_new != new_idx && *other_score >= score - 0.03
            });
            let ambiguous_new = per_new[&new_idx].iter().any(|(other_score, other_old)| {
                *other_old != old_idx && *other_score >= score - 0.03
            });
            (score, old_idx, new_idx, ambiguous_old || ambiguous_new)
        })
        .collect();

    edges.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| old[a.1].qualified_name.cmp(&old[b.1].qualified_name))
            .then_with(|| new[a.2].qualified_name.cmp(&new[b.2].qualified_name))
    });

    for (score, old_idx, new_idx, ambiguous) in edges {
        if old_used[old_idx] || new_used[new_idx] {
            continue;
        }
        pairs.push(Pair {
            old_idx,
            new_idx,
            stage: MatchStage::Fuzzy,
            score,
            ambiguous,
        });
        old_used[old_idx] = true;
        new_used[new_idx] = true;
    }
}

fn match_same_file_signature(
    old: &[Symbol],
    new: &[Symbol],
    pairs: &mut Vec<Pair>,
    old_used: &mut [bool],
    new_used: &mut [bool],
    context: &MatchContext,
) {
    for (old_idx, old_sym) in old.iter().enumerate() {
        if old_used[old_idx] {
            continue;
        }
        let mut best: Option<(usize, u32, f64)> = None;
        let mut viable = 0usize;
        for (new_idx, new_sym) in new.iter().enumerate() {
            let same_file = new_sym.file == old_sym.file
                || context
                    .file_moves
                    .get(&old_sym.file)
                    .map(|moved| moved == &new_sym.file)
                    .unwrap_or(false);
            if new_used[new_idx]
                || new_sym.kind != old_sym.kind
                || !same_file
                || new_sym.signature_hash != old_sym.signature_hash
                || new_sym.name == old_sym.name
            {
                continue;
            }
            let distance = old_sym.range.start_line.abs_diff(new_sym.range.start_line);
            let name_sim = name_similarity(&old_sym.name, &new_sym.name);
            if distance > 2 && name_sim < 0.3 {
                continue;
            }
            viable += 1;
            let replace = best
                .map(|(_, best_distance, best_name)| {
                    distance < best_distance || (distance == best_distance && name_sim > best_name)
                })
                .unwrap_or(true);
            if replace {
                best = Some((new_idx, distance, name_sim));
            }
        }
        if let Some((new_idx, _, _)) = best {
            pairs.push(Pair {
                old_idx,
                new_idx,
                stage: MatchStage::SameFileSignature,
                score: 0.78,
                ambiguous: viable > 1,
            });
            old_used[old_idx] = true;
            new_used[new_idx] = true;
        }
    }
}

fn match_children_of_moved_parents(
    old: &[Symbol],
    new: &[Symbol],
    parent_map: &HashMap<String, String>,
    pairs: &mut Vec<Pair>,
    old_used: &mut [bool],
    new_used: &mut [bool],
) {
    if parent_map.is_empty() {
        return;
    }
    let mut by_name: HashMap<(SymbolKind, &str, &str), Vec<usize>> = HashMap::new();
    for (idx, sym) in new.iter().enumerate() {
        if new_used[idx] {
            continue;
        }
        let Some(parent) = sym.parent.as_deref() else {
            continue;
        };
        by_name
            .entry((sym.kind, sym.name.as_str(), parent))
            .or_default()
            .push(idx);
    }
    for (old_idx, old_sym) in old.iter().enumerate() {
        if old_used[old_idx] {
            continue;
        }
        let Some(parent) = old_sym.parent.as_deref() else {
            continue;
        };
        let Some(new_parent) = parent_map.get(parent) else {
            continue;
        };
        let Some(candidates) =
            by_name.get(&(old_sym.kind, old_sym.name.as_str(), new_parent.as_str()))
        else {
            continue;
        };
        if let Some(new_idx) = candidates.iter().copied().find(|idx| !new_used[*idx]) {
            pairs.push(Pair {
                old_idx,
                new_idx,
                stage: MatchStage::ParentMapped,
                score: 0.92,
                ambiguous: false,
            });
            old_used[old_idx] = true;
            new_used[new_idx] = true;
        }
    }
}

/// When several removed files carry equivalent copies of the same declaration
/// and only one copy moved into the new file, only one `move` row is truthful.
/// Prefer the copy from the file that still has an unpaired declaration (the
/// primary source); the file whose declarations were wholly absorbed is a
/// duplicate. The remaining equivalents are not reported as removals either:
/// the moved symbol stands for the whole duplicate group.
fn canonicalize_duplicate_moves(
    old: &[Symbol],
    new: &[Symbol],
    pairs: &mut [Pair],
    old_used: &mut [bool],
) {
    for pair in pairs.iter_mut() {
        let current_old = pair.old_idx;
        let new_sym = &new[pair.new_idx];
        if old[current_old].file == new_sym.file {
            continue;
        }
        let mut equivalents: Vec<usize> = old
            .iter()
            .enumerate()
            .filter(|(idx, sym)| {
                *idx != current_old
                    && !old_used[*idx]
                    && sym.file != old[current_old].file
                    && same_declaration_group(sym, &old[current_old])
                    && duplicate_equivalent(sym, &old[current_old])
            })
            .map(|(idx, _)| idx)
            .collect();
        if equivalents.is_empty() {
            continue;
        }
        let has_unpaired = |file: &str| {
            old.iter()
                .enumerate()
                .any(|(idx, sym)| sym.file == file && !old_used[idx])
        };
        let representative = if has_unpaired(&old[current_old].file) {
            current_old
        } else {
            equivalents.retain(|idx| has_unpaired(&old[*idx].file));
            equivalents
                .iter()
                .copied()
                .max_by(|left, right| {
                    representative_key(&old[*left], new_sym)
                        .cmp(&representative_key(&old[*right], new_sym))
                        .then_with(|| old[*right].file.cmp(&old[*left].file))
                        .then_with(|| {
                            old[*right]
                                .range
                                .start_line
                                .cmp(&old[*left].range.start_line)
                        })
                })
                .unwrap_or(current_old)
        };
        if representative != current_old {
            // The representative is equivalent but not necessarily identical,
            // so an identity/exact-body confidence would overstate the match.
            if matches!(pair.stage, MatchStage::Identity | MatchStage::ExactBody)
                && old[representative].identity_hash != new_sym.identity_hash
            {
                pair.stage = MatchStage::SameQualifiedName;
                pair.score = 0.95;
            }
            old_used[representative] = true;
            pair.old_idx = representative;
        }
        for (idx, sym) in old.iter().enumerate() {
            if !old_used[idx]
                && sym.file != old[representative].file
                && same_declaration_group(sym, &old[representative])
                && duplicate_equivalent(sym, &old[representative])
            {
                old_used[idx] = true;
            }
        }
    }
}

fn representative_key(sym: &Symbol, new: &Symbol) -> (bool, bool, i64, i64, u32) {
    (
        sym.signature_hash == new.signature_hash,
        sym.parent == new.parent,
        (jaccard_sorted(&sym.shingles, &new.shingles) * 1_000_000.0) as i64,
        (identifier_similarity(sym, new) * 1_000_000.0) as i64,
        u32::MAX - sym.range.start_line.abs_diff(new.range.start_line),
    )
}

fn same_declaration_group(left: &Symbol, right: &Symbol) -> bool {
    left.kind == right.kind
        && left.name == right.name
        && left.qualified_name == right.qualified_name
        && left.parent == right.parent
        && branch_leaf(left.branch.as_deref()) == branch_leaf(right.branch.as_deref())
}

fn duplicate_equivalent(left: &Symbol, right: &Symbol) -> bool {
    if left.body_hash == right.body_hash {
        return true;
    }
    if !left.shingles.is_empty()
        && !right.shingles.is_empty()
        && jaccard_sorted(&left.shingles, &right.shingles) >= DUPLICATE_BODY_SIMILARITY
    {
        return true;
    }
    left.signature_hash == right.signature_hash
        && size_ratio(left, right) >= 0.5
        && identifier_similarity(left, right) >= CORROBORATING_IDENTIFIER_SIMILARITY
}

/// Container matching state. `map` and `moved` are used to decide whether a
/// declaration moved with its container, so the same container is not reported
/// once per child.
#[derive(Clone, Debug, Default)]
struct ContainerMatch {
    /// old container id -> new container id for every matched container.
    map: HashMap<String, String>,
    /// old container ids whose scope location, name or origin changed. Symbols
    /// inside these containers moved with them.
    moved: HashSet<String>,
    /// old container ids that produced a container change.
    changed: HashSet<String>,
    /// old container id -> (old display name, new display name) for symbols
    /// that moved with the container.
    display: HashMap<String, (String, String)>,
    changes: Vec<ContainerChange>,
}

impl ContainerMatch {
    fn membership_move(&self, old: &Symbol, new: &Symbol) -> Option<(String, String)> {
        let old_container = old.container.as_deref()?;
        let new_container = new.container.as_deref()?;
        if self.map.get(old_container).map(String::as_str) != Some(new_container) {
            return None;
        }
        if !self.moved.contains(old_container) {
            return None;
        }
        self.display.get(old_container).cloned()
    }
}

fn emits_container_changes(kind: ContainerKind) -> bool {
    // A Rust trait is an `Interface` symbol, so its declaration change is
    // reported in `changes`; the trait container itself is only a scope.
    !matches!(kind, ContainerKind::Trait)
}

fn renamed(name: &str, rename_map: &HashMap<String, String>) -> String {
    rename_map
        .get(name)
        .cloned()
        .unwrap_or_else(|| name.to_string())
}

fn effective_origin(
    origin: &ContainerOrigin,
    rename_map: &HashMap<String, String>,
) -> ContainerOrigin {
    match origin {
        ContainerOrigin::Trait(name) => ContainerOrigin::Trait(renamed(name, rename_map)),
        other => other.clone(),
    }
}

fn container_depths(containers: &[Container]) -> HashMap<String, usize> {
    let by_id: HashMap<&str, &Container> = containers.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut depths = HashMap::new();
    for container in containers {
        let mut depth = 0usize;
        let mut current = container;
        while let Some(parent) = current.parent.as_deref().and_then(|id| by_id.get(id)) {
            depth += 1;
            current = parent;
            if depth > 64 {
                break;
            }
        }
        depths.insert(container.id.clone(), depth);
    }
    depths
}

/// Names of all declarations below each container (including nested
/// containers). Used to pair a renamed namespace with the namespace that still
/// holds the same declarations.
fn subtree_names(symbols: &[Symbol], containers: &[Container]) -> HashMap<String, HashSet<String>> {
    let by_id: HashMap<&str, &Container> = containers.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    for symbol in symbols {
        let Some(mut current) = symbol.container.as_deref() else {
            continue;
        };
        let mut guard = 0usize;
        loop {
            out.entry(current.to_string())
                .or_default()
                .insert(symbol.name.clone());
            let Some(container) = by_id.get(current) else {
                break;
            };
            let Some(parent) = container.parent.as_deref() else {
                break;
            };
            current = parent;
            guard += 1;
            if guard > 64 {
                break;
            }
        }
    }
    out
}

fn subtree_overlap(
    old_subtree: &HashMap<String, HashSet<String>>,
    new_subtree: &HashMap<String, HashSet<String>>,
    old_id: &str,
    new_id: &str,
) -> usize {
    let empty = HashSet::new();
    let old_names = old_subtree.get(old_id).unwrap_or(&empty);
    let new_names = new_subtree.get(new_id).unwrap_or(&empty);
    old_names.intersection(new_names).count()
}

#[allow(clippy::too_many_arguments)]
fn match_containers(
    old: &[Container],
    new: &[Container],
    rename_map: &HashMap<String, String>,
    context: &MatchContext,
    old_symbols: &[Symbol],
    new_symbols: &[Symbol],
) -> ContainerMatch {
    let mut out = ContainerMatch::default();
    if old.is_empty() && new.is_empty() {
        return out;
    }
    let old_subtree = subtree_names(old_symbols, old);
    let new_subtree = subtree_names(new_symbols, new);
    let old_depths = container_depths(old);
    let mut old_order: Vec<&Container> = old.iter().collect();
    old_order.sort_by(|a, b| {
        old_depths
            .get(&a.id)
            .cmp(&old_depths.get(&b.id))
            .then_with(|| a.range.start_line.cmp(&b.range.start_line))
    });

    let mut used_new: HashSet<String> = HashSet::new();
    for old_c in old_order {
        let mut parent_unmatched = false;
        let expected_parent: Option<String> = match &old_c.parent {
            None => None,
            Some(parent_id) => match out.map.get(parent_id) {
                Some(mapped) => Some(mapped.clone()),
                None => {
                    // A namespace/module/extension can move out of a removed
                    // parent. Other container kinds stay collapsed under it.
                    if matches!(
                        old_c.kind,
                        ContainerKind::Namespace | ContainerKind::Module | ContainerKind::Extension
                    ) {
                        parent_unmatched = true;
                        None
                    } else {
                        continue;
                    }
                }
            },
        };
        let old_name = renamed(&old_c.name, rename_map);
        let old_origin = effective_origin(&old_c.origin, rename_map);

        let mut exact: Vec<&Container> = Vec::new();
        for new_c in new {
            if used_new.contains(&new_c.id) || new_c.kind != old_c.kind {
                continue;
            }
            if new_c.parent != expected_parent {
                continue;
            }
            if renamed(&new_c.name, rename_map) != old_name {
                continue;
            }
            if effective_origin(&new_c.origin, rename_map) != old_origin {
                continue;
            }
            exact.push(new_c);
        }

        // An impl origin change pairs an inherent impl with a trait impl (or
        // one trait impl with another) for the same target and parent.
        let mut origin_candidates: Vec<&Container> = Vec::new();
        if exact.is_empty() && old_c.kind == ContainerKind::Impl {
            for new_c in new {
                if used_new.contains(&new_c.id) || new_c.kind != ContainerKind::Impl {
                    continue;
                }
                if new_c.parent != expected_parent {
                    continue;
                }
                if renamed(&new_c.name, rename_map) != old_name {
                    continue;
                }
                let new_origin = effective_origin(&new_c.origin, rename_map);
                if new_origin == old_origin {
                    continue;
                }
                if subtree_overlap(&old_subtree, &new_subtree, &old_c.id, &new_c.id) > 0 {
                    origin_candidates.push(new_c);
                }
            }
        }

        // A renamed namespace/module/extension keeps the declarations below
        // it; use that to pair the container when the declaration symbol did
        // not provide a rename.
        let mut rename_candidates: Vec<&Container> = Vec::new();
        if exact.is_empty()
            && matches!(
                old_c.kind,
                ContainerKind::Namespace | ContainerKind::Module | ContainerKind::Extension
            )
        {
            for new_c in new {
                if used_new.contains(&new_c.id) || new_c.kind != old_c.kind {
                    continue;
                }
                if !parent_unmatched && new_c.parent != expected_parent {
                    continue;
                }
                if subtree_overlap(&old_subtree, &new_subtree, &old_c.id, &new_c.id) > 0 {
                    rename_candidates.push(new_c);
                }
            }
        }

        // A same-named namespace/module/extension moved under a different
        // parent while its old parent disappeared. Pair it as a move instead
        // of reporting the parent as removed and the child as added.
        let mut move_candidates: Vec<&Container> = Vec::new();
        if exact.is_empty() {
            for new_c in new {
                if used_new.contains(&new_c.id) || new_c.kind != old_c.kind {
                    continue;
                }
                if renamed(&new_c.name, rename_map) != old_name {
                    continue;
                }
                if subtree_overlap(&old_subtree, &new_subtree, &old_c.id, &new_c.id) > 0 {
                    move_candidates.push(new_c);
                }
            }
        }

        let mut candidate: Option<(Vec<&Container>, &str)> = None;
        if !exact.is_empty() {
            candidate = Some((exact, "exact"));
        } else if !origin_candidates.is_empty() {
            candidate = Some((origin_candidates, "origin"));
        } else if !move_candidates.is_empty() {
            candidate = Some((move_candidates, "move"));
        } else if !rename_candidates.is_empty() {
            candidate = Some((rename_candidates, "rename"));
        }
        let Some((mut candidates, stage)) = candidate else {
            continue;
        };

        candidates.sort_by(|a, b| {
            let a_overlap = subtree_overlap(&old_subtree, &new_subtree, &old_c.id, &a.id);
            let b_overlap = subtree_overlap(&old_subtree, &new_subtree, &old_c.id, &b.id);
            b_overlap
                .cmp(&a_overlap)
                .then_with(|| (a.file == old_c.file).cmp(&(b.file == old_c.file)))
                .then_with(|| {
                    old_c
                        .range
                        .start_line
                        .abs_diff(a.range.start_line)
                        .cmp(&old_c.range.start_line.abs_diff(b.range.start_line))
                })
        });
        let top_overlap = subtree_overlap(&old_subtree, &new_subtree, &old_c.id, &candidates[0].id);
        let tied = candidates
            .iter()
            .filter(|candidate| {
                subtree_overlap(&old_subtree, &new_subtree, &old_c.id, &candidate.id) == top_overlap
            })
            .count();
        let ambiguous = tied > 1;
        let new_c = candidates[0];
        used_new.insert(new_c.id.clone());
        out.map.insert(old_c.id.clone(), new_c.id.clone());

        let origin_changed = effective_origin(&old_c.origin, rename_map)
            != effective_origin(&new_c.origin, rename_map);
        let signature_changed = container_signature_changed(old_c, new_c, rename_map);
        let name_changed = old_c.name != new_c.name;
        let qualified_changed = old_c.qualified_name != new_c.qualified_name;
        let file_changed = old_c.file != new_c.file;
        let file_moved_with_context = file_changed
            && context
                .file_moves
                .get(&old_c.file)
                .map(|moved_to| moved_to == &new_c.file)
                .unwrap_or(false);
        let parent_moved = old_c
            .parent
            .as_deref()
            .map(|parent| out.moved.contains(parent))
            .unwrap_or(false);
        let structurally_moved = file_changed || qualified_changed || origin_changed;
        if structurally_moved {
            out.moved.insert(old_c.id.clone());
            out.display.insert(
                old_c.id.clone(),
                (old_c.display_name(), new_c.display_name()),
            );
        }

        if !emits_container_changes(old_c.kind) {
            continue;
        }
        // Renaming an impl target or an extension target is explained by the
        // renamed type symbol itself, so report the type change, not a second
        // container change.
        let rename_explained_by_symbol = name_changed
            && matches!(old_c.kind, ContainerKind::Impl | ContainerKind::Extension)
            && rename_map.contains_key(&old_c.name);

        let aspects: Vec<&str> = {
            let mut aspects = Vec::new();
            if origin_changed {
                aspects.push("origin");
            }
            if signature_changed {
                aspects.push("signature");
            }
            aspects
        };
        let (change_kind, evidence, confidence): (Option<ChangeType>, Vec<&str>, f64) =
            if name_changed && !rename_explained_by_symbol {
                (
                    Some(ChangeType::Rename),
                    vec!["container_renamed"],
                    if stage == "exact" { 0.95 } else { 0.80 },
                )
            } else if file_changed && !file_moved_with_context {
                (
                    Some(ChangeType::Move),
                    vec!["container_moved", "different_file"],
                    0.95,
                )
            } else if qualified_changed && !parent_moved && !name_changed {
                (
                    Some(ChangeType::Move),
                    vec!["container_moved", "different_scope"],
                    0.90,
                )
            } else if origin_changed || signature_changed {
                (
                    Some(ChangeType::Modify),
                    vec![if origin_changed {
                        "container_origin_changed"
                    } else {
                        "container_signature_changed"
                    }],
                    0.94,
                )
            } else {
                (None, Vec::new(), 1.0)
            };

        let Some(change_kind) = change_kind else {
            continue;
        };
        out.changed.insert(old_c.id.clone());
        let mut attributes = BTreeMap::new();
        let is_public = old_c.is_public || new_c.is_public;
        attributes.insert("public".to_string(), Value::Bool(is_public));
        let breaking = is_public
            && match change_kind {
                ChangeType::Remove | ChangeType::Rename => true,
                ChangeType::Modify => true,
                // A move is only breaking when the moved container itself also
                // changed its origin or signature.
                ChangeType::Move => origin_changed || signature_changed,
                ChangeType::Add => false,
            };
        attributes.insert("breaking".to_string(), Value::Bool(breaking));
        if name_changed {
            attributes.insert(
                "renamed_from".to_string(),
                Value::String(old_c.name.clone()),
            );
        }
        if !aspects.is_empty() {
            attributes.insert(
                "aspects".to_string(),
                Value::Array(
                    aspects
                        .iter()
                        .map(|aspect| Value::String((*aspect).to_string()))
                        .collect(),
                ),
            );
        }
        if origin_changed {
            attributes.insert(
                "origin".to_string(),
                json!({
                    "before": old_c.origin_label(),
                    "after": new_c.origin_label(),
                }),
            );
        }
        if signature_changed {
            attributes.insert(
                "signature".to_string(),
                json!({
                    "before": old_c.signature_text.clone(),
                    "after": new_c.signature_text.clone(),
                }),
            );
        }
        let children = old_subtree
            .get(&old_c.id)
            .map(|names| names.len())
            .unwrap_or(0);
        attributes.insert("moved_children".to_string(), Value::Number(children.into()));
        if ambiguous {
            attributes.insert("ambiguous".to_string(), Value::Bool(true));
        }
        let mut evidence: Vec<String> = evidence.into_iter().map(str::to_string).collect();
        if stage == "rename" || stage == "move" {
            push_once(&mut evidence, "similar_children");
        }
        if rename_explained_by_symbol {
            push_once(&mut evidence, "symbol_rename");
        }
        if file_moved_with_context {
            push_once(&mut evidence, "moved_with_file");
        }
        if signature_changed {
            push_once(&mut evidence, "container_signature_changed");
        }
        if origin_changed {
            push_once(&mut evidence, "container_origin_changed");
        }
        if ambiguous {
            push_once(&mut evidence, "ambiguous_candidates");
        }
        let confidence = if ambiguous {
            confidence.min(0.84)
        } else {
            confidence
        };
        out.changes.push(build_container_change(
            change_kind,
            Some(old_c),
            Some(new_c),
            evidence,
            confidence,
            attributes,
        ));
    }

    // Added and removed containers. A nested container is covered by its
    // added/removed parent, so only the outermost one is reported.
    let removed: HashSet<&str> = old
        .iter()
        .filter(|container| !out.map.contains_key(&container.id))
        .map(|container| container.id.as_str())
        .collect();
    let added: HashSet<&str> = new
        .iter()
        .filter(|container| !used_new.contains(&container.id))
        .map(|container| container.id.as_str())
        .collect();

    for container in old {
        if out.map.contains_key(&container.id) || !emits_container_changes(container.kind) {
            continue;
        }
        if container
            .parent
            .as_deref()
            .map(|parent| removed.contains(parent))
            .unwrap_or(false)
        {
            continue;
        }
        let mut attributes = BTreeMap::new();
        attributes.insert("public".to_string(), Value::Bool(container.is_public));
        attributes.insert("breaking".to_string(), Value::Bool(container.is_public));
        let children = old_subtree
            .get(&container.id)
            .map(|names| names.len())
            .unwrap_or(0);
        attributes.insert("moved_children".to_string(), Value::Number(children.into()));
        out.changes.push(build_container_change(
            ChangeType::Remove,
            Some(container),
            None,
            vec!["removed_container".to_string()],
            1.0,
            attributes,
        ));
    }
    for container in new {
        if used_new.contains(&container.id) || !emits_container_changes(container.kind) {
            continue;
        }
        if container
            .parent
            .as_deref()
            .map(|parent| added.contains(parent))
            .unwrap_or(false)
        {
            continue;
        }
        let mut attributes = BTreeMap::new();
        attributes.insert("public".to_string(), Value::Bool(container.is_public));
        attributes.insert("breaking".to_string(), Value::Bool(false));
        out.changes.push(build_container_change(
            ChangeType::Add,
            None,
            Some(container),
            vec!["new_container".to_string()],
            1.0,
            attributes,
        ));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn build_container_change(
    kind: ChangeType,
    old: Option<&Container>,
    new: Option<&Container>,
    evidence: Vec<String>,
    confidence: f64,
    attributes: BTreeMap<String, Value>,
) -> ContainerChange {
    let location = |container: &Container| Location {
        file: container.file.clone(),
        qualified_name: container.qualified_name.clone(),
        range: container.range,
        branch: None,
    };
    // Added containers exist only on the new side; removed containers only on
    // the old side. Alterations have both.
    let (old_location, new_location) = (old.map(location), new.map(location));
    // The local identity: target type for impl/extension, local name for
    // namespaces/modules. The full scope is in `old`/`new.qualified_name` and
    // the trait origin is in `attributes.origin`.
    let container = new.or(old).expect("container change needs a container");
    let name = container.name.clone();
    let id = format!(
        "ctr_{}",
        short_hash(&format!(
            "{}:{}:{}:{}",
            kind.as_str(),
            old.map(|old| old.id.as_str()).unwrap_or(""),
            new.map(|new| new.id.as_str()).unwrap_or(""),
            container.qualified_name
        ))
    );
    ContainerChange {
        id,
        kind,
        container_kind: container.kind,
        name,
        old: old_location,
        new: new_location,
        confidence,
        confidence_bucket: Some(ConfidenceBucket::from_score(confidence)),
        evidence,
        attributes,
        role: None,
    }
}

fn sort_container_changes(changes: &mut [ContainerChange]) {
    changes.sort_by(|a, b| {
        let a_loc = a.new.as_ref().or(a.old.as_ref());
        let b_loc = b.new.as_ref().or(b.old.as_ref());
        let a_file = a_loc.map(|l| l.file.as_str()).unwrap_or("");
        let b_file = b_loc.map(|l| l.file.as_str()).unwrap_or("");
        a_file
            .cmp(b_file)
            .then_with(|| {
                a_loc
                    .map(|l| l.range.start_line)
                    .unwrap_or(0)
                    .cmp(&b_loc.map(|l| l.range.start_line).unwrap_or(0))
            })
            .then_with(|| a.container_kind.as_str().cmp(b.container_kind.as_str()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

fn branch_leaf(branch: Option<&str>) -> Option<&str> {
    branch.map(|branch| branch.rsplit(" > ").next().unwrap_or(branch))
}

fn choose_candidate(
    old_sym: &Symbol,
    new: &[Symbol],
    candidates: &[usize],
    new_used: &[bool],
) -> Option<usize> {
    candidates
        .iter()
        .copied()
        .filter(|idx| !new_used[*idx])
        .max_by_key(|idx| {
            let sym = &new[*idx];
            (
                branch_leaf(sym.branch.as_deref()) == branch_leaf(old_sym.branch.as_deref()),
                sym.name == old_sym.name,
                sym.qualified_name == old_sym.qualified_name,
                sym.parent == old_sym.parent,
                sym.file == old_sym.file,
                std::cmp::Reverse(line_distance(old_sym, sym)),
            )
        })
}

fn line_distance(a: &Symbol, b: &Symbol) -> u32 {
    a.range.start_line.abs_diff(b.range.start_line)
}

fn size_ratio(a: &Symbol, b: &Symbol) -> f64 {
    let a = a.body_tokens.len().max(1);
    let b = b.body_tokens.len().max(1);
    let (small, large) = if a < b { (a, b) } else { (b, a) };
    small as f64 / large as f64
}

fn build_rename_map(old: &[Symbol], new: &[Symbol], pairs: &[Pair]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in pairs {
        let old_sym = &old[pair.old_idx];
        let new_sym = &new[pair.new_idx];
        if old_sym.name != new_sym.name && old_sym.kind == new_sym.kind {
            map.insert(old_sym.name.clone(), new_sym.name.clone());
        }
    }
    map
}

fn build_parent_move_map(
    old: &[Symbol],
    new: &[Symbol],
    pairs: &[Pair],
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in pairs {
        let old_sym = &old[pair.old_idx];
        let new_sym = &new[pair.new_idx];
        if matches!(
            old_sym.kind,
            SymbolKind::Class
                | SymbolKind::Struct
                | SymbolKind::Interface
                | SymbolKind::TypeAlias
                | SymbolKind::Module
        ) && old_sym.kind == new_sym.kind
            && (old_sym.file != new_sym.file
                || old_sym.parent != new_sym.parent
                || old_sym.name != new_sym.name)
        {
            map.insert(
                old_sym.qualified_name.clone(),
                new_sym.qualified_name.clone(),
            );
        }
    }
    map
}

fn container_signature_changed(
    old: &Container,
    new: &Container,
    rename_map: &HashMap<String, String>,
) -> bool {
    if old.signature_hash == new.signature_hash {
        return false;
    }
    if rename_map.is_empty() {
        return true;
    }
    let label = format!("container:{}", old.kind.as_str());
    let old_tokens = normalize_renames(&old.signature_tokens, rename_map, RenameSide::Old);
    let new_tokens = normalize_renames(&new.signature_tokens, rename_map, RenameSide::New);
    hash_tokens(&label, &old_tokens) != hash_tokens(&label, &new_tokens)
}

fn signature_change_status(
    old: &Symbol,
    new: &Symbol,
    rename_map: &HashMap<String, String>,
) -> (bool, bool) {
    if old.signature_hash == new.signature_hash {
        return (false, false);
    }
    if rename_map.is_empty() {
        return (true, false);
    }
    let old_tokens = normalize_renames(&old.signature_tokens, rename_map, RenameSide::Old);
    let new_tokens = normalize_renames(&new.signature_tokens, rename_map, RenameSide::New);
    let label = format!("sig:{}", old.kind.as_str());
    if hash_tokens(&label, &old_tokens) == hash_tokens(&label, &new_tokens) {
        (false, true)
    } else {
        (true, false)
    }
}

fn body_change_status(
    old: &Symbol,
    new: &Symbol,
    rename_map: &HashMap<String, String>,
) -> (bool, bool) {
    if old.body_hash == new.body_hash {
        return (false, false);
    }
    if rename_map.is_empty() {
        return (true, false);
    }
    let old_tokens = normalize_renames(&old.body_tokens, rename_map, RenameSide::Old);
    let new_tokens = normalize_renames(&new.body_tokens, rename_map, RenameSide::New);
    if hash_tokens("body", &old_tokens) == hash_tokens("body", &new_tokens) {
        (false, true)
    } else {
        (true, false)
    }
}

enum RenameSide {
    Old,
    New,
}

fn normalize_renames(
    tokens: &[Token],
    rename_map: &HashMap<String, String>,
    side: RenameSide,
) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    for token in tokens {
        let mut token = token.clone();
        if token.is_ident {
            match side {
                RenameSide::Old => {
                    if let Some(new_name) = rename_map.get(token.text.as_ref()) {
                        token.text = format!("$renamed:{new_name}").into_boxed_str();
                    }
                }
                RenameSide::New => {
                    if rename_map
                        .values()
                        .any(|new_name| new_name.as_str() == token.text.as_ref())
                    {
                        token.text = format!("$renamed:{}", token.text).into_boxed_str();
                    }
                }
            }
        }
        out.push(token);
    }
    out
}

fn base_evidence(
    old: &Symbol,
    new: &Symbol,
    pair: &Pair,
    body_changed: bool,
    sig_changed: bool,
) -> Vec<String> {
    let mut evidence = Vec::new();
    if !body_changed {
        evidence.push("body_hash_equal".to_string());
    } else if pair.stage == MatchStage::Fuzzy {
        evidence.push("body_hash_similar".to_string());
    }
    if !sig_changed {
        evidence.push("signature_equal".to_string());
    } else {
        evidence.push("signature_changed".to_string());
    }
    if old.name == new.name {
        evidence.push("same_name".to_string());
    } else {
        evidence.push("name_changed".to_string());
    }
    if old.file == new.file {
        evidence.push("same_file".to_string());
    } else {
        evidence.push("different_file".to_string());
    }
    if old.parent == new.parent {
        evidence.push("same_parent".to_string());
    } else {
        evidence.push("different_parent".to_string());
    }
    if pair.stage == MatchStage::SameQualifiedName {
        evidence.push("same_qualified_name".to_string());
    }
    if pair.stage == MatchStage::Fuzzy {
        evidence.push("fuzzy_match".to_string());
    }
    if pair.stage == MatchStage::ParentMapped {
        evidence.push("parent_mapped".to_string());
    }
    if pair.stage == MatchStage::SameFileSignature {
        evidence.push("same_file_signature".to_string());
        if old.range.start_line.abs_diff(new.range.start_line) <= 2 {
            evidence.push("position_similar".to_string());
        }
    }
    evidence
}

fn confidence_for(pair: &Pair, old: &Symbol, new: &Symbol) -> f64 {
    let base = match pair.stage {
        MatchStage::Identity => 1.0,
        MatchStage::SameQualifiedName => 0.95,
        MatchStage::ExactBody => {
            if old.body_tokens.len() >= 6 && new.body_tokens.len() >= 6 {
                0.97
            } else {
                0.90
            }
        }
        MatchStage::SameFileSignature => 0.78,
        MatchStage::ParentMapped => 0.92,
        MatchStage::Fuzzy => pair.score,
    };
    base.min(0.99)
}

#[allow(clippy::too_many_arguments)]
fn build_change(
    kind: ChangeType,
    old: &Symbol,
    new: &Symbol,
    sig_changed: bool,
    body_changed: bool,
    name_changed: bool,
    metadata_changed: bool,
    branch_changed: bool,
    mut evidence: Vec<String>,
    confidence: f64,
    ambiguous: bool,
    mut attributes: BTreeMap<String, Value>,
) -> Change {
    let mut aspects: Vec<&str> = Vec::new();
    if sig_changed {
        aspects.push("signature");
    }
    if body_changed {
        aspects.push("body");
    }
    if metadata_changed {
        aspects.push("metadata");
    }
    if branch_changed {
        aspects.push("branch");
    }
    if !aspects.is_empty() {
        attributes.insert(
            "aspects".to_string(),
            Value::Array(
                aspects
                    .iter()
                    .map(|a| Value::String(a.to_string()))
                    .collect(),
            ),
        );
    }
    if sig_changed {
        attributes.insert(
            "signature".to_string(),
            json!({
                "before": old.signature_text.clone(),
                "after": new.signature_text.clone(),
            }),
        );
    }
    if metadata_changed {
        let mut metadata = serde_json::Map::new();
        if old.metadata.decorators != new.metadata.decorators {
            metadata.insert(
                "decorators".to_string(),
                json!({
                    "before": old.metadata.decorators.clone(),
                    "after": new.metadata.decorators.clone(),
                }),
            );
        }
        if old.metadata.generics != new.metadata.generics {
            metadata.insert(
                "generics".to_string(),
                json!({
                    "before": old.metadata.generics.clone(),
                    "after": new.metadata.generics.clone(),
                }),
            );
        }
        attributes.insert("metadata".to_string(), Value::Object(metadata));
        push_once(&mut evidence, "metadata_changed");
    }
    if name_changed {
        attributes.insert("renamed_from".to_string(), Value::String(old.name.clone()));
    }

    if branch_changed {
        attributes.insert(
            "branch".to_string(),
            json!({
                "before": old.branch.clone(),
                "after": new.branch.clone(),
            }),
        );
        push_once(&mut evidence, "branch_changed");
    }
    let breaking = is_breaking(kind, old, new, sig_changed);
    attributes.insert("breaking".to_string(), Value::Bool(breaking));
    attributes.insert(
        "public".to_string(),
        Value::Bool(old.is_public || new.is_public),
    );

    let mut confidence = confidence;
    if ambiguous {
        attributes.insert("ambiguous".to_string(), Value::Bool(true));
        push_once(&mut evidence, "ambiguous_candidates");
        confidence = confidence.min(0.84);
    }
    if old.parse_quality == ParseQuality::Degraded {
        confidence = confidence.min(0.69);
        push_once(&mut evidence, "parse_degraded");
    }

    Change {
        id: change_id(kind, old, new),
        kind,
        symbol_kind: new.kind,
        name: new.name.clone(),
        old: Some(location(old)),
        new: Some(location(new)),
        confidence,
        confidence_bucket: Some(ConfidenceBucket::from_score(confidence)),
        evidence,
        attributes,
        hunks: Vec::new(),
        hunks_truncated: false,
        impact: None,
        role: None,
    }
}

fn is_breaking(kind: ChangeType, old: &Symbol, new: &Symbol, sig_changed: bool) -> bool {
    if !old.is_public && !new.is_public {
        return false;
    }
    // Markdown sections are documentation structure, not a code API. A
    // heading rename or removal must not raise the code risk level.
    if Language::from_extension(&new.file) == Some(Language::Markdown)
        || Language::from_extension(&old.file) == Some(Language::Markdown)
    {
        return false;
    }
    match kind {
        ChangeType::Remove | ChangeType::Rename => true,
        ChangeType::Modify => {
            if sig_changed {
                return true;
            }
            matches!(
                new.kind,
                SymbolKind::Class
                    | SymbolKind::Interface
                    | SymbolKind::Struct
                    | SymbolKind::Enum
                    | SymbolKind::TypeAlias
                    | SymbolKind::Const
                    | SymbolKind::Var
            )
        }
        ChangeType::Move => false,
        ChangeType::Add => false,
    }
}

fn added_change(sym: &Symbol) -> Change {
    let mut evidence = vec!["new_symbol".to_string()];
    let mut confidence = 1.0;
    if sym.parse_quality == ParseQuality::Degraded {
        confidence = 0.69;
        evidence.push("parse_degraded".to_string());
    }
    let mut attributes = BTreeMap::new();
    attributes.insert("breaking".to_string(), Value::Bool(false));
    attributes.insert("public".to_string(), Value::Bool(sym.is_public));
    Change {
        id: format!(
            "chg_{}",
            short_hash(&format!(
                "add:{}:{}:{}",
                sym.file, sym.qualified_name, sym.range.start_line
            ))
        ),
        kind: ChangeType::Add,
        symbol_kind: sym.kind,
        name: sym.name.clone(),
        old: None,
        new: Some(location(sym)),
        confidence,
        confidence_bucket: Some(ConfidenceBucket::from_score(confidence)),
        evidence,
        attributes,
        hunks: Vec::new(),
        hunks_truncated: false,
        impact: None,
        role: None,
    }
}

fn removed_change(sym: &Symbol) -> Change {
    let mut evidence = vec!["removed_symbol".to_string()];
    let mut confidence = 1.0;
    if sym.parse_quality == ParseQuality::Degraded {
        confidence = 0.69;
        evidence.push("parse_degraded".to_string());
    }
    let mut attributes = BTreeMap::new();
    attributes.insert("breaking".to_string(), Value::Bool(sym.is_public));
    attributes.insert("public".to_string(), Value::Bool(sym.is_public));
    Change {
        id: format!(
            "chg_{}",
            short_hash(&format!(
                "remove:{}:{}:{}",
                sym.file, sym.qualified_name, sym.range.start_line
            ))
        ),
        kind: ChangeType::Remove,
        symbol_kind: sym.kind,
        name: sym.name.clone(),
        old: Some(location(sym)),
        new: None,
        confidence,
        confidence_bucket: Some(ConfidenceBucket::from_score(confidence)),
        evidence,
        attributes,
        hunks: Vec::new(),
        hunks_truncated: false,
        impact: None,
        role: None,
    }
}

fn location(sym: &Symbol) -> Location {
    Location {
        file: sym.file.clone(),
        qualified_name: sym.qualified_name.clone(),
        range: sym.range,
        branch: sym.branch.clone(),
    }
}

fn change_id(kind: ChangeType, old: &Symbol, new: &Symbol) -> String {
    format!(
        "chg_{}",
        short_hash(&format!(
            "{}:{}:{}:{}:{}:{}:{}",
            kind.as_str(),
            old.file,
            old.qualified_name,
            old.range.start_line,
            new.file,
            new.qualified_name,
            new.range.start_line
        ))
    )
}

fn short_hash(input: &str) -> String {
    let hash = blake3::hash(input.as_bytes());
    hash.to_hex()[..12].to_string()
}

fn file_move_type(old_path: &str, new_path: &str) -> FileChangeType {
    let old_parent = std::path::Path::new(old_path).parent();
    let new_parent = std::path::Path::new(new_path).parent();
    if old_parent == new_parent {
        FileChangeType::Rename
    } else {
        FileChangeType::Move
    }
}

fn push_once(values: &mut Vec<String>, value: &str) {
    if !values.iter().any(|v| v == value) {
        values.push(value.to_string());
    }
}

fn sort_changes(changes: &mut [Change]) {
    changes.sort_by(|a, b| {
        let a_loc = a.new.as_ref().or(a.old.as_ref());
        let b_loc = b.new.as_ref().or(b.old.as_ref());
        let a_file = a_loc.map(|l| l.file.as_str()).unwrap_or("");
        let b_file = b_loc.map(|l| l.file.as_str()).unwrap_or("");
        a_file
            .cmp(b_file)
            .then_with(|| {
                a_loc
                    .map(|l| l.range.start_line)
                    .unwrap_or(0)
                    .cmp(&b_loc.map(|l| l.range.start_line).unwrap_or(0))
            })
            .then_with(|| a.kind.as_str().cmp(b.kind.as_str()))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Exposed for tests and the future `--include-local-renames` mode.
pub fn renamed_identifier_set(tokens: &[Token]) -> HashSet<String> {
    tokens
        .iter()
        .filter(|t| t.is_ident)
        .map(|t| t.text.to_ascii_lowercase())
        .collect()
}
