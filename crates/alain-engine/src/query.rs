//! Symbol search, reference lookup, impact and explain.
//!
//! These queries are lexical and deterministic. Every response carries the
//! coverage that produced it so "no reference found" is read as a bounded
//! search result, not a semantic proof.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashSet};

use alain_core::{
    text::search_terms, ContextSymbol, DefinitionView, EvidenceStrength, EvidenceSummary,
    ExplainResponse, ImpactFile, ImpactResponse, Index, IndexedSymbol, ParseState, RefCounts,
    RefCoverage, RefKind, RefView, RefsResponse, SearchHit, SearchResponse,
};
use anyhow::Result;

use crate::git;

pub const REFERENCE_SEMANTICS: &str = "lexical-identifier-index/v1";

const REFERENCE_NOTES: &[&str] = &[
    "References come from a lexical identifier index, not a type checker; same-named declarations share sites.",
    "A missing reference means the indexed declaration names did not include this identifier; it is not proof of no use.",
    "Only files with a supported parser contribute declaration names. Skipped and unsupported files are excluded and counted.",
];

pub fn coverage_notes() -> Vec<String> {
    REFERENCE_NOTES
        .iter()
        .map(|note| (*note).to_string())
        .collect()
}

fn ref_coverage(index: &Index) -> RefCoverage {
    RefCoverage {
        reference_semantics: REFERENCE_SEMANTICS.to_string(),
        files_indexed: index.files.len(),
        files_degraded: index
            .files
            .iter()
            .filter(|file| file.parse == ParseState::Degraded)
            .count(),
        files_skipped: index.skipped.len(),
        refs_indexed: index.refs.len(),
        symbols_indexed: index.symbols.len(),
        notes: coverage_notes(),
    }
}

fn matches_query(symbol: &IndexedSymbol, query_lower: &str) -> bool {
    symbol.name_lower == query_lower || symbol.qualified_lower == query_lower
}

/// Resolve an unqualified or qualified name to every indexed declaration that
/// matches. An empty result is reported by the caller with coverage.
pub fn definitions<'a>(index: &'a Index, symbol: &str) -> Vec<&'a IndexedSymbol> {
    let query = symbol.trim().to_ascii_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<&IndexedSymbol> = index
        .symbols
        .iter()
        .filter(|declaration| matches_query(declaration, &query))
        .collect();
    found.sort_by(|left, right| {
        definition_path(index, left)
            .cmp(definition_path(index, right))
            .then_with(|| left.start_line.cmp(&right.start_line))
            .then_with(|| left.name.cmp(&right.name))
    });
    found
}

pub(crate) fn definition_path<'a>(index: &'a Index, symbol: &'a IndexedSymbol) -> &'a str {
    index
        .file(symbol.file_id)
        .map(|file| file.path.as_str())
        .unwrap_or("")
}

pub(crate) fn definition_view(index: &Index, symbol: &IndexedSymbol) -> DefinitionView {
    DefinitionView {
        path: definition_path(index, symbol).to_string(),
        name: symbol.name.clone(),
        qualified_name: symbol.qualified_name.clone(),
        kind: symbol.kind.clone(),
        start_line: symbol.start_line,
        end_line: symbol.end_line,
        signature: symbol.signature.clone(),
        is_public: symbol.is_public,
        uid: symbol.uid.clone(),
        evidence: EvidenceStrength::Confirmed,
    }
}

struct RefData {
    counts: RefCounts,
    all_sites: usize,
    sites: Vec<RefView>,
    files: BTreeMap<u32, (usize, usize)>, // non-definition: file id -> (code refs, total refs)
}

fn collect_refs(index: &Index, resolved: &[&IndexedSymbol], limit: usize) -> RefData {
    let mut counts = RefCounts {
        definitions: resolved.len(),
        ..RefCounts::default()
    };
    let mut files: BTreeMap<u32, (usize, usize)> = BTreeMap::new();
    let mut sites = Vec::new();
    let mut all_sites = 0usize;
    let unlimited = limit == 0;
    let mut seen = HashSet::new();
    let target_names: BTreeSet<&str> = resolved.iter().map(|symbol| symbol.name.as_str()).collect();
    let definition_keys: HashSet<(u32, u32, &str)> = resolved
        .iter()
        .map(|symbol| (symbol.file_id, symbol.start_line, symbol.name.as_str()))
        .collect();

    for name in target_names {
        for site in index.refs_for_name(name) {
            let key = (
                site.name_id,
                site.file_id,
                site.line,
                site.column,
                site.kind,
            );
            if !seen.insert(key) {
                continue;
            }
            let is_definition = definition_keys.contains(&(
                site.file_id,
                site.line,
                index.name(site.name_id).unwrap_or(""),
            ));
            all_sites += 1;
            if !is_definition {
                counts.total += 1;
                match site.kind {
                    RefKind::Code => counts.code += 1,
                    RefKind::Comment => counts.comment += 1,
                    RefKind::String => counts.string += 1,
                    RefKind::Doc => counts.doc += 1,
                }
            }
            if !is_definition {
                let entry = files.entry(site.file_id).or_insert((0, 0));
                entry.1 += 1;
                if site.kind == RefKind::Code {
                    entry.0 += 1;
                }
            }

            if !unlimited && sites.len() >= limit {
                continue;
            }
            let Some(file) = index.file(site.file_id) else {
                continue;
            };
            sites.push(RefView {
                path: file.path.clone(),
                line: site.line,
                column: site.column,
                kind: site.kind,
                is_definition,
                text: file.source_line(site.line).to_string(),
                evidence: EvidenceStrength::Lexical,
            });
        }
    }
    sites.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.column.cmp(&right.column))
    });
    RefData {
        counts,
        all_sites,
        sites,
        files,
    }
}

pub fn refs(index: &Index, symbol: &str, limit: usize) -> Result<RefsResponse> {
    let resolved = definitions(index, symbol);
    let data = collect_refs(index, &resolved, limit);
    let sites_truncated = data.sites.len() < data.all_sites;
    let evidence =
        EvidenceSummary::counts(resolved.len(), data.sites.len(), 0, index.skipped.len());
    Ok(RefsResponse {
        symbol: symbol.to_string(),
        definitions: resolved
            .iter()
            .map(|definition| definition_view(index, definition))
            .collect(),
        counts: data.counts,
        sites: data.sites,
        sites_truncated,
        evidence,
        coverage: ref_coverage(index),
    })
}

fn split_consumers(index: &Index, data: &RefData) -> (Vec<ImpactFile>, Vec<ImpactFile>) {
    let mut consumers = Vec::new();
    let mut tests = Vec::new();
    for (file_id, (code_refs, total_refs)) in &data.files {
        let Some(file) = index.file(*file_id) else {
            continue;
        };
        if file.role.is_test() {
            tests.push((file.role, *total_refs, file.path.clone()));
        } else if *code_refs > 0 {
            consumers.push((file.role, *code_refs, file.path.clone()));
        }
    }
    consumers.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.2.cmp(&right.2)));
    tests.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.2.cmp(&right.2)));
    let to_files = |items: Vec<(alain_core::FileRole, usize, String)>| {
        items
            .into_iter()
            .map(|(role, refs, path)| ImpactFile {
                path,
                role,
                refs,
                evidence: EvidenceStrength::Lexical,
            })
            .collect()
    };
    (to_files(consumers), to_files(tests))
}

pub fn impact(index: &Index, symbol: &str) -> Result<ImpactResponse> {
    let resolved = definitions(index, symbol);
    let data = collect_refs(index, &resolved, 0);
    let (consumers, tests) = split_consumers(index, &data);
    let evidence = EvidenceSummary::counts(
        resolved.len(),
        consumers.len() + tests.len(),
        0,
        index.skipped.len()
            + index
                .files
                .iter()
                .filter(|file| file.parse == ParseState::Degraded)
                .count(),
    );
    Ok(ImpactResponse {
        symbol: symbol.to_string(),
        definitions: resolved
            .iter()
            .map(|definition| definition_view(index, definition))
            .collect(),
        consumers,
        tests,
        counts: data.counts.clone(),
        no_references: data.counts.code == 0,
        evidence,
        coverage: ref_coverage(index),
    })
}

pub fn explain(
    index: &Index,
    repo_root: &std::path::Path,
    symbol: &str,
) -> Result<ExplainResponse> {
    let resolved = definitions(index, symbol);
    let data = collect_refs(index, &resolved, 0);
    let (consumers, tests) = split_consumers(index, &data);
    let mut history = Vec::new();
    if let Some(first) = resolved.first() {
        history = git::history_for_path(repo_root, definition_path(index, first), 5)?;
    }
    let summary = format!(
        "{} definition(s), {} known site(s) ({} code), {} consumer file(s), {} test file(s)",
        resolved.len(),
        data.counts.total,
        data.counts.code,
        consumers.len(),
        tests.len()
    );
    let evidence = EvidenceSummary::counts(
        resolved.len() + history.len(),
        consumers.len() + tests.len(),
        0,
        index.skipped.len()
            + index
                .files
                .iter()
                .filter(|file| file.parse == ParseState::Degraded)
                .count(),
    );
    Ok(ExplainResponse {
        symbol: symbol.to_string(),
        definitions: resolved
            .iter()
            .map(|definition| definition_view(index, definition))
            .collect(),
        counts: data.counts,
        consumers,
        tests,
        history,
        evidence,
        summary,
        coverage: ref_coverage(index),
    })
}

fn hit_for_symbol(index: &Index, symbol: &IndexedSymbol, score: u32) -> SearchHit {
    SearchHit {
        id: symbol.uid.clone(),
        kind: "symbol".to_string(),
        path: definition_path(index, symbol).to_string(),
        symbol: Some(ContextSymbol {
            name: symbol.name.clone(),
            qualified_name: symbol.qualified_name.clone(),
            kind: symbol.kind.clone(),
            signature: symbol.signature.clone(),
            uid: symbol.uid.clone(),
            is_public: symbol.is_public,
        }),
        line: symbol.start_line,
        role: index
            .file(symbol.file_id)
            .map(|file| file.role)
            .unwrap_or(alain_core::FileRole::Other),
        score,
    }
}

pub fn search(index: &Index, query: &str, limit: usize) -> Result<SearchResponse> {
    let terms = search_terms(query);
    let query_lower = query.trim().to_ascii_lowercase();
    if terms.is_empty() || query_lower.is_empty() {
        return Ok(SearchResponse {
            query: query.to_string(),
            mode: "exact".to_string(),
            total: 0,
            hits: Vec::new(),
            hits_truncated: false,
            coverage: ref_coverage(index),
        });
    }

    // Exact-first fast path: agents usually look up a declaration by name.
    let exact_ids = index.exact_symbols(&query_lower);
    if !exact_ids.is_empty() {
        let mut ids = exact_ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let mut hits: Vec<SearchHit> = ids
            .into_iter()
            .filter_map(|id| index.symbol(id))
            .map(|symbol| {
                let score = if symbol.qualified_lower == query_lower {
                    1_800
                } else if symbol.name_lower == query_lower {
                    1_500
                } else {
                    1_200
                };
                hit_for_symbol(index, symbol, score)
            })
            .collect();
        hits.sort_by(|left, right| {
            right
                .score
                .cmp(&left.score)
                .then_with(|| left.path.cmp(&right.path))
                .then_with(|| left.line.cmp(&right.line))
                .then_with(|| left.id.cmp(&right.id))
        });
        let total = hits.len();
        let hits_truncated = limit > 0 && total > limit;
        if limit > 0 {
            hits.truncate(limit);
        }
        return Ok(SearchResponse {
            query: query.to_string(),
            mode: "exact".to_string(),
            total,
            hits,
            hits_truncated,
            coverage: ref_coverage(index),
        });
    }

    let unlimited = limit == 0;
    let mut selected_heaps: Vec<(u32, usize)> = Vec::new();
    let mut heap: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::new();
    let mut matched_in_file = vec![false; index.files.len()];
    let mut matched_symbols = 0usize;

    for (symbol_index, symbol) in index.symbols.iter().enumerate() {
        let mut score = 0u32;
        let mut matched = false;
        if symbol.name_lower == query_lower {
            score += 1_000;
            matched = true;
        }
        if symbol.qualified_lower == query_lower {
            score += 1_200;
            matched = true;
        }
        for term in &terms {
            if symbol.name_lower == *term {
                score += 400;
                matched = true;
            } else if symbol.name_lower.starts_with(term) {
                score += 200;
                matched = true;
            } else if symbol.name_lower.contains(term) {
                score += 100;
                matched = true;
            } else if symbol.qualified_lower.contains(term) {
                score += 60;
                matched = true;
            }
        }
        let path_lower = index
            .file(symbol.file_id)
            .map(|file| file.path_lower.as_str())
            .unwrap_or("");
        for term in &terms {
            if path_lower.contains(term) {
                score += 20;
                matched = true;
            }
        }
        if !matched {
            continue;
        }
        if symbol.is_public {
            score += 10;
        }
        matched_symbols += 1;
        if let Some(slot) = matched_in_file.get_mut(symbol.file_id as usize) {
            *slot = true;
        }
        if unlimited {
            selected_heaps.push((score, symbol_index));
        } else {
            let item = (score, symbol_index);
            if heap.len() < limit {
                heap.push(Reverse(item));
            } else if let Some(Reverse(minimum)) = heap.peek() {
                if item > *minimum {
                    heap.pop();
                    heap.push(Reverse(item));
                }
            }
        }
    }

    let selected: Vec<(u32, usize)> = if unlimited {
        selected_heaps
    } else {
        heap.into_iter().map(|Reverse(item)| item).collect()
    };
    let mut hits: Vec<SearchHit> = selected
        .into_iter()
        .filter_map(|(score, symbol_index)| {
            index
                .symbols
                .get(symbol_index)
                .map(|symbol| hit_for_symbol(index, symbol, score))
        })
        .collect();

    let mut file_hits = 0usize;
    for (file_id, file) in index.files.iter().enumerate() {
        if matched_in_file.get(file_id).copied().unwrap_or(false) {
            continue;
        }
        let mut score = 0u32;
        if file.path_lower.contains(&query_lower) {
            score += 500;
        }
        for term in &terms {
            if file.path_lower.contains(term) {
                score += 50;
            }
        }
        if score == 0 {
            continue;
        }
        file_hits += 1;
        hits.push(SearchHit {
            id: format!("file:{file_id}:{}", file.path),
            kind: "file".to_string(),
            path: file.path.clone(),
            symbol: None,
            line: 1,
            role: file.role,
            score,
        });
    }

    hits.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.id.cmp(&right.id))
    });
    let total = matched_symbols + file_hits;
    let hits_truncated = !unlimited && total > limit;
    if !unlimited {
        hits.truncate(limit);
    }
    Ok(SearchResponse {
        query: query.to_string(),
        mode: "substring".to_string(),
        total,
        hits,
        hits_truncated,
        coverage: ref_coverage(index),
    })
}
