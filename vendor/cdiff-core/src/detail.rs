//! Change-level detail: changed-line hunks, snippets and pagination.
//!
//! Hunks are computed once per file pair and then clipped to each change's
//! symbol range. That gives sub-function granularity for free: a 1,900-line
//! function with three edited blocks produces three hunks, not one giant
//! "modify".

use std::collections::HashMap;

use similar::TextDiff;

use crate::model::SourceRange;
use crate::schema::{Change, ChangeHunk, DiffResponse, LineRange, Options, PageInfo, Pagination};

/// Maximum characters kept from one changed line. Long minified or generated
/// lines must not blow up a prompt.
pub const MAX_SNIPPET_LINE_CHARS: usize = 200;

#[derive(Clone, Copy, Debug)]
pub struct HunkSource<'a> {
    pub old_path: &'a str,
    pub new_path: &'a str,
    pub old: &'a str,
    pub new: &'a str,
}

#[derive(Clone, Debug)]
struct FileHunk {
    old: Option<LineRange>,
    new: Option<LineRange>,
    removed: Vec<String>,
    added: Vec<String>,
    clipped: bool,
}

/// Attach changed-line hunks to each change whose symbol range overlaps them.
///
/// A change with no overlapping hunk is left without hunks: this happens for
/// pure renames/moves, where nothing inside the declaration changed.
pub fn attach_hunks(changes: &mut [Change], sources: &[HunkSource<'_>], options: &Options) {
    if !options.snippets || options.detail != crate::schema::Detail::Full {
        return;
    }
    let mut cache: HashMap<(String, String), Vec<FileHunk>> = HashMap::new();
    for source in sources {
        if source.old == source.new {
            cache.insert(
                (source.old_path.to_string(), source.new_path.to_string()),
                Vec::new(),
            );
            continue;
        }
        cache
            .entry((source.old_path.to_string(), source.new_path.to_string()))
            .or_insert_with(|| file_hunks(source.old, source.new));
    }

    for change in changes {
        let Some(change_new) = change.new.as_ref() else {
            change.hunks_truncated =
                attach_for_side(&mut change.hunks, &change.old, &cache, options, true);
            continue;
        };
        let Some(change_old) = change.old.as_ref() else {
            change.hunks_truncated =
                attach_for_side(&mut change.hunks, &change.new, &cache, options, false);
            continue;
        };
        let key = (change_old.file.clone(), change_new.file.clone());
        let Some(hunks) = cache.get(&key) else {
            continue;
        };
        change.hunks = select_hunks(
            hunks,
            Some(&change_old.range),
            Some(&change_new.range),
            options,
        );
        if change.hunks.len() == options.max_hunks
            && hunks_overlap_count(hunks, change_old, change_new) > options.max_hunks
        {
            change.hunks_truncated = true;
        }
    }
}

fn attach_for_side(
    out: &mut Vec<ChangeHunk>,
    location: &Option<crate::schema::Location>,
    cache: &HashMap<(String, String), Vec<FileHunk>>,
    options: &Options,
    removed_side: bool,
) -> bool {
    let Some(location) = location else {
        return false;
    };
    for ((old_path, new_path), hunks) in cache {
        let primary = if removed_side { old_path } else { new_path };
        if primary != &location.file {
            continue;
        }
        let overlap = hunks
            .iter()
            .filter(|hunk| {
                hunk.old
                    .as_ref()
                    .map(|range| range.overlaps(&location.range))
                    .unwrap_or(false)
                    || hunk
                        .new
                        .as_ref()
                        .map(|range| range.overlaps(&location.range))
                        .unwrap_or(false)
            })
            .count();
        let mut selected =
            select_hunks(hunks, Some(&location.range), Some(&location.range), options);
        // An add has no old side and a removal has no new side. Keeping the
        // opposite side's lines inside a shared `replace` op would show the
        // neighbouring symbol's code as if it belonged to this change.
        for hunk in &mut selected {
            if removed_side {
                hunk.new = None;
                hunk.added.clear();
            } else {
                hunk.old = None;
                hunk.removed.clear();
            }
        }
        *out = selected;
        return options.max_hunks > 0 && overlap > options.max_hunks;
    }
    false
}

fn hunks_overlap_count(
    hunks: &[FileHunk],
    old: &crate::schema::Location,
    new: &crate::schema::Location,
) -> usize {
    hunks
        .iter()
        .filter(|hunk| {
            hunk.old
                .as_ref()
                .map(|range| range.overlaps(&old.range))
                .unwrap_or(false)
                || hunk
                    .new
                    .as_ref()
                    .map(|range| range.overlaps(&new.range))
                    .unwrap_or(false)
        })
        .count()
}

fn select_hunks(
    hunks: &[FileHunk],
    old_range: Option<&SourceRange>,
    new_range: Option<&SourceRange>,
    options: &Options,
) -> Vec<ChangeHunk> {
    let max_hunks = if options.max_hunks == 0 {
        usize::MAX
    } else {
        options.max_hunks
    };
    let mut out = Vec::new();
    for hunk in hunks {
        let old_clip = intersect(hunk.old.as_ref(), old_range);
        let new_clip = intersect(hunk.new.as_ref(), new_range);
        if old_clip.is_none() && new_clip.is_none() {
            continue;
        }
        let mut removed = clip_lines(&hunk.removed, hunk.old.as_ref(), old_clip.as_ref());
        let mut added = clip_lines(&hunk.added, hunk.new.as_ref(), new_clip.as_ref());
        let removed_available = removed.len();
        let added_available = added.len();
        let mut truncated = hunk.clipped;
        if options.snippet_lines > 0 {
            if removed.len() > options.snippet_lines {
                removed.truncate(options.snippet_lines);
                truncated = true;
            }
            if added.len() > options.snippet_lines {
                added.truncate(options.snippet_lines);
                truncated = true;
            }
        }
        if removed.len() < removed_available || added.len() < added_available {
            truncated = true;
        }
        if removed.is_empty() && added.is_empty() && !hunk.clipped {
            continue;
        }
        out.push(ChangeHunk {
            old: old_clip,
            new: new_clip,
            removed,
            added,
            truncated,
        });
        if out.len() >= max_hunks {
            break;
        }
    }
    out
}

fn intersect(hunk: Option<&LineRange>, symbol: Option<&SourceRange>) -> Option<LineRange> {
    let (hunk, symbol) = (hunk?, symbol?);
    let start = hunk.start_line.max(symbol.start_line);
    let end = hunk.end_line.min(symbol.end_line);
    (start <= end).then(|| LineRange::new(start, end))
}

fn clip_lines(
    lines: &[String],
    hunk: Option<&LineRange>,
    clipped: Option<&LineRange>,
) -> Vec<String> {
    let (Some(hunk), Some(clipped)) = (hunk, clipped) else {
        return Vec::new();
    };
    lines
        .iter()
        .enumerate()
        .filter(|(offset, _)| {
            let line = hunk.start_line.saturating_add(*offset as u32);
            line >= clipped.start_line && line <= clipped.end_line
        })
        .map(|(_, line)| line.clone())
        .collect()
}

fn file_hunks(old: &str, new: &str) -> Vec<FileHunk> {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let diff = TextDiff::from_lines(old, new);
    let mut hunks = Vec::new();
    for op in diff.ops() {
        if op.tag() == similar::DiffTag::Equal {
            continue;
        }
        let old_range = op.old_range();
        let new_range = op.new_range();
        let mut clipped = false;
        let removed: Vec<String> = old_lines
            .get(old_range.clone())
            .unwrap_or(&[])
            .iter()
            .map(|line| {
                let (line, was_clipped) = clip_line(line);
                clipped |= was_clipped;
                line
            })
            .collect();
        let added: Vec<String> = new_lines
            .get(new_range.clone())
            .unwrap_or(&[])
            .iter()
            .map(|line| {
                let (line, was_clipped) = clip_line(line);
                clipped |= was_clipped;
                line
            })
            .collect();
        hunks.push(FileHunk {
            old: (!old_range.is_empty())
                .then(|| LineRange::new(old_range.start as u32 + 1, old_range.end as u32)),
            new: (!new_range.is_empty())
                .then(|| LineRange::new(new_range.start as u32 + 1, new_range.end as u32)),
            removed,
            added,
            clipped,
        });
    }
    // A final newline change produces no line op; report it as a one-line
    // hunk so the change is never silently blank.
    if hunks.is_empty() && old != new {
        hunks.push(FileHunk {
            old: Some(LineRange::new(1, old_lines.len().max(1) as u32)),
            new: Some(LineRange::new(1, new_lines.len().max(1) as u32)),
            removed: Vec::new(),
            added: Vec::new(),
            clipped: false,
        });
    }
    hunks
}

fn clip_line(line: &str) -> (String, bool) {
    let line = line.trim_end_matches('\r');
    let mut chars = line.chars();
    let clipped: String = chars.by_ref().take(MAX_SNIPPET_LINE_CHARS).collect();
    if chars.next().is_some() {
        (format!("{clipped}…"), true)
    } else {
        (clipped, false)
    }
}

/// Apply offset/limit to `changes` and `container_changes` without changing
/// the totals in `counts`/`stats`.
pub fn paginate(response: &mut DiffResponse, options: &Options) -> Option<Pagination> {
    let limit = options.limit;
    let offset = options.offset;
    let change_total = response.stats.semantic_changes.max(response.changes.len());
    let container_total = response
        .stats
        .container_changes
        .max(response.container_changes.len());
    let file_total = response.file_changes.len();
    let need_changes = offset > 0 || (limit > 0 && change_total > limit);
    let need_containers = offset > 0 || (limit > 0 && container_total > limit);
    let need_files = offset > 0 || (limit > 0 && file_total > limit);
    if !need_changes && !need_containers && !need_files {
        return None;
    }

    let returned_changes = page_slice(&mut response.changes, offset, limit);
    let returned_containers = page_slice(&mut response.container_changes, offset, limit);
    let returned_files = page_slice(&mut response.file_changes, offset, limit);
    let changes = PageInfo::page(change_total, offset, limit, returned_changes);
    let containers = PageInfo::page(container_total, offset, limit, returned_containers);
    let files = PageInfo::page(file_total, offset, limit, returned_files);
    let mut hint = None;
    if changes.total > 0 && offset >= changes.total && !files.has_more && !containers.has_more {
        hint = Some(format!(
            "offset {} is past the end ({} changes); use --offset 0",
            offset, changes.total
        ));
    } else if changes.has_more || containers.has_more || files.has_more {
        let next = changes
            .next_offset
            .or(files.next_offset)
            .or(containers.next_offset)
            .unwrap_or(offset);
        hint = Some(format!(
            "Next page: --offset {next} --limit {limit}. Totals are in counts/stats/coverage; this page contains {}/{} changes and {}/{} files.",
            returned_changes, changes.total, returned_files, files.total
        ));
    }
    Some(Pagination {
        changes,
        container_changes: containers,
        files,
        hint,
    })
}

fn page_slice<T>(items: &mut Vec<T>, offset: usize, limit: usize) -> usize {
    if offset >= items.len() {
        items.clear();
        return 0;
    }
    if offset > 0 {
        items.drain(..offset);
    }
    if limit > 0 && items.len() > limit {
        items.truncate(limit);
    }
    items.len()
}

/// Count changes whose `-`/`+` lines are non-empty. Useful for tests and for
/// the TOON renderer's compact hunk table.
pub fn count_hunks(changes: &[Change]) -> usize {
    changes.iter().map(|change| change.hunks.len()).sum()
}

/// Render one hunk as text lines with `-`/`+` prefixes.
pub fn hunk_lines(hunk: &ChangeHunk) -> Vec<String> {
    let mut out = Vec::with_capacity(hunk.removed.len() + hunk.added.len());
    out.extend(hunk.removed.iter().map(|line| format!("-{line}")));
    out.extend(hunk.added.iter().map(|line| format!("+{line}")));
    if hunk.truncated {
        out.push("…".to_string());
    }
    out
}

/// Compact one hunk into a single line for TOON.
pub fn hunk_compact(hunk: &ChangeHunk) -> String {
    let mut parts = Vec::new();
    for line in &hunk.removed {
        parts.push(format!("-{line}"));
    }
    for line in &hunk.added {
        parts.push(format!("+{line}"));
    }
    if hunk.truncated {
        parts.push("…".to_string());
    }
    parts.join("|")
}
