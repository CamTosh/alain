use std::time::Instant;

use similar::{ChangeTag, TextDiff};

use crate::dependencies;
use crate::detail::{attach_hunks, HunkSource};
use crate::matcher;
use crate::model::{FileUnit, ParseQuality};
use crate::schema::{
    compute_aggregates, Change, ContainerChange, Coverage, Detail, DiffResponse, EffectiveMode,
    Options, SkippedFile, Stats, Timings, Warning,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct InputTimings {
    pub load_ms: f64,
    pub parse_ms: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct LineStats {
    pub lines_changed: usize,
    pub hunks: usize,
    pub insertions: usize,
    pub deletions: usize,
}

pub fn build_response(
    old: &FileUnit,
    new: &FileUnit,
    old_source: &str,
    new_source: &str,
    options: &Options,
    input: InputTimings,
) -> DiffResponse {
    let match_start = Instant::now();
    let result = matcher::diff_units(old, new, options);
    let match_ms = match_start.elapsed().as_secs_f64() * 1000.0;

    let line_stats = line_stats_full(old_source, new_source);
    let changed = old.source_hash != new.source_hash;
    let files_changed = usize::from(changed);
    let mut changes = result.changes;
    let mut container_changes = result.container_changes;
    retain_kinds(&mut changes, options);
    if options.public_only {
        retain_public(&mut changes, &mut container_changes);
    }

    // Aggregates describe the whole filtered set and must be computed before
    // paging or digest projection.
    let aggregates = compute_aggregates(&changes, options.group_by, 1000, files_changed);

    // Snippets are attached before paging so every page carries its own
    // snippets and the page boundary is independent of the caps.
    let detail_start = Instant::now();
    if options.detail != Detail::Digest {
        attach_hunks(
            &mut changes,
            &[HunkSource {
                old_path: &old.path,
                new_path: &new.path,
                old: old_source,
                new: new_source,
            }],
            options,
        );
    }
    let detail_ms = detail_start.elapsed().as_secs_f64() * 1000.0;

    let semantic_changes = changes.len();
    let latency_ms = input.load_ms + input.parse_ms + match_ms + detail_ms;

    let mut warnings = Vec::new();
    let mut warned = std::collections::BTreeSet::new();
    if old.parse_quality == ParseQuality::Degraded && warned.insert(old.path.clone()) {
        warnings.push(Warning::parse_degraded_with(
            &old.path,
            old.warnings.first().map(String::as_str),
        ));
    }
    if new.parse_quality == ParseQuality::Degraded && warned.insert(new.path.clone()) {
        warnings.push(Warning::parse_degraded_with(
            &new.path,
            new.warnings.first().map(String::as_str),
        ));
    }

    // One inline comparison is one logical file: two sides of a renamed or
    // moved file must not count twice in coverage.
    let degraded = usize::from(
        changed
            && (old.parse_quality == ParseQuality::Degraded
                || new.parse_quality == ParseQuality::Degraded),
    );
    let coverage = Coverage {
        files_seen: files_changed,
        files_parsed: files_changed,
        files_degraded: degraded,
        ..Default::default()
    };

    let dependency_changes: Vec<crate::schema::DependencyChange> =
        dependencies::diff_units(old, new).into_iter().collect();
    let stats = Stats {
        files_changed,
        lines_changed: line_stats.lines_changed,
        diff_hunks: line_stats.hunks,
        semantic_changes,
        container_changes: container_changes.len(),
        file_changes: result.file_changes.len(),
        files_parsed: files_changed,
        files_skipped: 0,
        insertions: line_stats.insertions,
        deletions: line_stats.deletions,
        latency_ms,
        timings: Some(Timings {
            load_ms: Some(input.load_ms),
            parse_ms: Some(input.parse_ms),
            match_ms: Some(match_ms),
            impact_ms: Some(0.0),
            detail_ms: Some(detail_ms),
            render_ms: Some(0.0),
        }),
        cache: None,
    };

    let mut response = DiffResponse::new(
        new.language,
        options.mode.effective(files_changed),
        changes,
        container_changes,
        result.file_changes,
        dependency_changes,
        stats,
        warnings,
    )
    .with_coverage(coverage)
    .with_aggregates(aggregates);
    if options.detail == Detail::Digest {
        response.changes.clear();
        response.container_changes.clear();
    }
    response.detail = options.detail;
    response
}

pub fn line_stats(old_source: &str, new_source: &str) -> (usize, usize) {
    let stats = line_stats_full(old_source, new_source);
    (stats.lines_changed, stats.hunks)
}

pub fn line_stats_full(old_source: &str, new_source: &str) -> LineStats {
    if old_source == new_source {
        return LineStats::default();
    }
    let diff = TextDiff::from_lines(old_source, new_source);
    let mut insertions = 0;
    let mut deletions = 0;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => insertions += 1,
            ChangeTag::Delete => deletions += 1,
            ChangeTag::Equal => {}
        }
    }
    let changed = insertions + deletions;
    let hunks = diff.grouped_ops(3).len();
    LineStats {
        lines_changed: changed,
        hunks,
        insertions,
        deletions,
    }
}

/// Build an empty response with exact coverage. Used by transports when the
/// diff contains no files at all.
pub fn empty_response(
    language: crate::model::Language,
    options: &Options,
    warnings: Vec<Warning>,
) -> DiffResponse {
    DiffResponse::new(
        language,
        options.mode.effective(0),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Stats::default(),
        warnings,
    )
    .with_coverage(Coverage::default())
}

pub fn effective_mode(options: &Options, changed_files: usize) -> EffectiveMode {
    options.mode.effective(changed_files)
}

pub fn skipped(path: &str, reason: crate::schema::SkipReason) -> SkippedFile {
    SkippedFile {
        path: path.to_string(),
        reason,
    }
}

/// Apply `--kind` / `--exclude-kind` to the matched change set. Container
/// changes have no symbol kind and are left untouched.
pub fn retain_kinds(changes: &mut Vec<Change>, options: &Options) {
    if options.kinds.is_empty() && options.exclude_kinds.is_empty() {
        return;
    }
    changes.retain(|change| {
        let included = options.kinds.is_empty() || options.kinds.contains(&change.symbol_kind);
        included && !options.exclude_kinds.contains(&change.symbol_kind)
    });
}

/// Keep only changes that concern a public symbol. Shared by the inline and git
/// paths so `--public-only` means the same thing everywhere.
pub fn retain_public(changes: &mut Vec<Change>, container_changes: &mut Vec<ContainerChange>) {
    let public = |change: &Change| {
        change
            .attributes
            .get("public")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    changes.retain(public);
    container_changes.retain(|change| {
        change
            .attributes
            .get("public")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    });
}
