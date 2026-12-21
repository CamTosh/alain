use std::collections::BTreeSet;
use std::fmt;
use std::str::FromStr;
use std::time::Instant;

use cdiff_core::dependencies;
use cdiff_core::detail::{attach_hunks, paginate, HunkSource};
use cdiff_core::impact::{
    attach_impact, attach_indexed_impact, column_of, mark_not_checked, search_name, ReferenceHit,
};
use cdiff_core::matcher::{diff_symbols_with_containers, MatchContext};
use cdiff_core::model::{Container, Language, ParseQuality, Symbol};
use cdiff_core::pipeline::{
    build_response, line_stats_full, retain_kinds, retain_public, InputTimings,
};
use cdiff_core::schema::{
    Coverage, Detail, DiffRequest, DiffResponse, EffectiveMode, ImpactMode, ImpactSite,
    ImpactStatus, Options, ReferenceKind, RefsResponse, RequestSource, SkipReason, SkippedFile,
    Stats, Timings, Warning,
};
use cdiff_git::{GitFilePair, GitRepo, GrepSide};
use rayon::prelude::*;

#[derive(Clone, Debug, Default)]
pub struct GitSpec {
    pub repo: String,
    pub from: Option<String>,
    pub to: Option<String>,
    pub revspec: Option<String>,
    pub staged: bool,
    pub base: Option<String>,
    pub merge_base: bool,
    pub paths: Vec<String>,
}

impl GitSpec {
    pub fn resolve(&self) -> Result<(String, String, bool), EngineError> {
        if let Some(base) = &self.base {
            if self.from.is_some() || self.to.is_some() || self.revspec.is_some() {
                return Err(EngineError::invalid(
                    "--base cannot be combined with --from, --to and a revision spec",
                    "Pass either --base, explicit --from/--to, or a range like main...HEAD.",
                ));
            }
            return Ok((
                base.clone(),
                if self.staged { "INDEX" } else { "WORKTREE" }.to_string(),
                true,
            ));
        }

        if self.staged {
            if self.revspec.is_some() || self.to.is_some() {
                return Err(EngineError::invalid(
                    "--staged cannot be combined with --to or a revision spec",
                    "Use --staged with an optional --from revision.",
                ));
            }
            return Ok((
                self.from.clone().unwrap_or_else(|| "HEAD".to_string()),
                "INDEX".to_string(),
                false,
            ));
        }

        if self.from.is_some() || self.to.is_some() {
            if self.revspec.is_some() {
                return Err(EngineError::invalid(
                    "use either --from/--to or a revision spec, not both",
                    "For example: cdiff main...HEAD, or cdiff --from main --to HEAD.",
                ));
            }
            return Ok((
                self.from.clone().unwrap_or_else(|| "HEAD".to_string()),
                self.to.clone().unwrap_or_else(|| "WORKTREE".to_string()),
                self.merge_base,
            ));
        }

        match self.revspec.as_deref() {
            Some(spec) if spec.contains("...") => {
                let (from, to) = split_range(spec, "...")?;
                Ok((from, to, true))
            }
            Some(spec) if spec.contains("..") => {
                let (from, to) = split_range(spec, "..")?;
                Ok((from, to, self.merge_base))
            }
            Some(spec) if !spec.is_empty() => {
                Ok((spec.to_string(), "WORKTREE".to_string(), self.merge_base))
            }
            Some(_) => Err(EngineError::invalid(
                "empty revision spec",
                "Use a revision such as HEAD, HEAD~1, main..HEAD, or main...HEAD.",
            )),
            None => Ok(("HEAD".to_string(), "WORKTREE".to_string(), self.merge_base)),
        }
    }
}

fn split_range(spec: &str, separator: &str) -> Result<(String, String), EngineError> {
    let Some((from, to)) = spec.split_once(separator) else {
        return Err(EngineError::invalid(
            format!("invalid revision range `{spec}`"),
            "Expected a range like main..HEAD or main...HEAD.",
        ));
    };
    if from.is_empty() || to.is_empty() {
        return Err(EngineError::invalid(
            format!("invalid revision range `{spec}`"),
            "Both sides of the range must be non-empty.",
        ));
    }
    Ok((from.to_string(), to.to_string()))
}

struct ParsedGitFile {
    path: String,
    language: Option<Language>,
    old_symbols: Vec<Symbol>,
    new_symbols: Vec<Symbol>,
    old_containers: Vec<Container>,
    new_containers: Vec<Container>,
    old_imports: Vec<String>,
    new_imports: Vec<String>,
    warnings: Vec<Warning>,
    degraded_files: Vec<String>,
    degraded: bool,
    generated: bool,
    lines_changed: usize,
    diff_hunks: usize,
    insertions: usize,
    deletions: usize,
    skipped: Option<SkippedFile>,
}

fn parse_git_pair(pair: &GitFilePair, options: &Options) -> ParsedGitFile {
    let display_path = pair
        .new_path
        .as_deref()
        .or(pair.old_path.as_deref())
        .unwrap_or("");
    let mut result = ParsedGitFile {
        path: display_path.to_string(),
        language: None,
        old_symbols: Vec::new(),
        new_symbols: Vec::new(),
        old_containers: Vec::new(),
        new_containers: Vec::new(),
        old_imports: Vec::new(),
        new_imports: Vec::new(),
        warnings: Vec::new(),
        degraded_files: Vec::new(),
        degraded: false,
        generated: false,
        lines_changed: 0,
        diff_hunks: 0,
        insertions: 0,
        deletions: 0,
        skipped: None,
    };

    if cdiff_core::schema::is_generated(display_path) {
        result.generated = true;
        if !options.include_generated {
            fill_line_stats(&mut result, pair);
            result.skipped = Some(SkippedFile {
                path: display_path.to_string(),
                reason: SkipReason::Generated,
            });
            return result;
        }
    }

    let Some(language) = Language::from_extension(display_path) else {
        if pair_sides_too_large(pair, options.max_file_bytes) {
            result.skipped = Some(SkippedFile {
                path: display_path.to_string(),
                reason: SkipReason::TooLarge,
            });
            return result;
        }
        fill_line_stats(&mut result, pair);
        result.warnings.push(Warning {
            code: "unsupported_language".to_string(),
            message: format!("skipped {display_path}: unsupported file type"),
            file: Some(display_path.to_string()),
            symbol: None,
        });
        result.skipped = Some(SkippedFile {
            path: display_path.to_string(),
            reason: SkipReason::UnsupportedLanguage,
        });
        return result;
    };
    if pair.old_path.is_some() && pair.old_source.is_none() {
        result.warnings.push(Warning {
            code: "file_skipped".to_string(),
            message: format!("skipped {display_path}: old side is not readable UTF-8"),
            file: Some(display_path.to_string()),
            symbol: None,
        });
        result.skipped = Some(SkippedFile {
            path: display_path.to_string(),
            reason: SkipReason::NonUtf8,
        });
        return result;
    }
    if pair.new_path.is_some() && pair.new_source.is_none() {
        result.warnings.push(Warning {
            code: "file_skipped".to_string(),
            message: format!("skipped {display_path}: new side is not readable UTF-8"),
            file: Some(display_path.to_string()),
            symbol: None,
        });
        result.skipped = Some(SkippedFile {
            path: display_path.to_string(),
            reason: SkipReason::NonUtf8,
        });
        return result;
    }

    let old_path = pair.old_path.as_deref().unwrap_or(display_path);
    let new_path = pair.new_path.as_deref().unwrap_or(display_path);
    let old_source = pair.old_source.as_deref().unwrap_or("");
    let new_source = pair.new_source.as_deref().unwrap_or("");
    if old_source.len() > options.max_file_bytes || new_source.len() > options.max_file_bytes {
        result.warnings.push(Warning {
            code: "file_skipped".to_string(),
            message: format!(
                "skipped {display_path}: file exceeds the {} byte limit",
                options.max_file_bytes
            ),
            file: Some(display_path.to_string()),
            symbol: None,
        });
        result.skipped = Some(SkippedFile {
            path: display_path.to_string(),
            reason: SkipReason::TooLarge,
        });
        return result;
    }
    fill_line_stats(&mut result, pair);

    // Parse both sides of one file in parallel. Across files, the outer
    // `par_iter` lets rayon fill all cores; nested work is stolen by the same
    // pool, so a single large file still uses more than one thread.
    let (old_unit, new_unit) = rayon::join(
        || {
            pair.old_source
                .as_deref()
                .map(|source| cdiff_lang::parse(language, old_path, source))
        },
        || {
            pair.new_source
                .as_deref()
                .map(|source| cdiff_lang::parse(language, new_path, source))
        },
    );

    result.language = Some(language);
    if let Some(unit) = old_unit {
        if unit.parse_quality == ParseQuality::Degraded {
            result.warnings.push(Warning::parse_degraded_with(
                old_path,
                unit.warnings.first().map(String::as_str),
            ));
            result.degraded_files.push(old_path.to_string());
            result.degraded = true;
        }
        result.old_symbols = unit.symbols;
        result.old_containers = unit.containers;
        result.old_imports = unit.imports;
    }
    if let Some(unit) = new_unit {
        if unit.parse_quality == ParseQuality::Degraded {
            result.warnings.push(Warning::parse_degraded_with(
                new_path,
                unit.warnings.first().map(String::as_str),
            ));
            result.degraded_files.push(new_path.to_string());
            result.degraded = true;
        }
        result.new_symbols = unit.symbols;
        result.new_containers = unit.containers;
        result.new_imports = unit.imports;
    }

    result
}

fn pair_sides_too_large(pair: &GitFilePair, limit: usize) -> bool {
    pair.old_source.as_deref().map(str::len).unwrap_or(0) > limit
        || pair.new_source.as_deref().map(str::len).unwrap_or(0) > limit
}

/// Fill textual line stats for readable sides, including formats that have no
/// semantic adapter. Callers check the size limit first.
fn fill_line_stats(result: &mut ParsedGitFile, pair: &GitFilePair) {
    let sides_readable = (pair.old_path.is_none() || pair.old_source.is_some())
        && (pair.new_path.is_none() || pair.new_source.is_some());
    if !sides_readable {
        return;
    }
    let stats = line_stats_full(
        pair.old_source.as_deref().unwrap_or(""),
        pair.new_source.as_deref().unwrap_or(""),
    );
    result.lines_changed = stats.lines_changed;
    result.diff_hunks = stats.hunks;
    result.insertions = stats.insertions;
    result.deletions = stats.deletions;
}

pub struct Engine;

impl Engine {
    pub fn execute(request: DiffRequest) -> Result<DiffResponse, EngineError> {
        let options = request.options;
        match request.source {
            RequestSource::Inline {
                language,
                old,
                new,
                old_path,
                new_path,
            } => Self::diff_inline(
                language,
                &old,
                &new,
                old_path.as_deref(),
                new_path.as_deref(),
                &options,
            ),
            RequestSource::Git {
                repo,
                from,
                to,
                revspec,
                staged,
                base,
                merge_base,
                paths,
            } => {
                let spec = GitSpec {
                    repo,
                    from,
                    to,
                    revspec,
                    staged,
                    base,
                    merge_base,
                    paths,
                };
                Self::diff_git(&spec, &options)
            }
        }
    }

    pub fn diff_inline(
        language: Language,
        old_source: &str,
        new_source: &str,
        old_path: Option<&str>,
        new_path: Option<&str>,
        options: &Options,
    ) -> Result<DiffResponse, EngineError> {
        if old_source.len() > options.max_file_bytes {
            return Err(EngineError::file_too_large(
                "old input",
                old_source.len(),
                options.max_file_bytes,
            ));
        }
        if new_source.len() > options.max_file_bytes {
            return Err(EngineError::file_too_large(
                "new input",
                new_source.len(),
                options.max_file_bytes,
            ));
        }
        let fallback = default_path(language).to_string();
        let old_path = old_path.map(str::to_string).unwrap_or(fallback);
        let new_path = new_path
            .map(str::to_string)
            .unwrap_or_else(|| old_path.clone());

        if options.detail == Detail::Manifest {
            return Ok(inline_manifest_response(
                language, old_source, new_source, &old_path, &new_path, options,
            ));
        }

        let parse_start = Instant::now();
        let (old_unit, new_unit) = std::thread::scope(|scope| {
            let old = scope.spawn(|| cdiff_lang::parse(language, &old_path, old_source));
            let new = cdiff_lang::parse(language, &new_path, new_source);
            let old = old
                .join()
                .map_err(|_| EngineError::internal("old parser thread panicked"))?;
            Ok::<_, EngineError>((old, new))
        })?;
        let parse_ms = parse_start.elapsed().as_secs_f64() * 1000.0;
        let mut response = build_response(
            &old_unit,
            &new_unit,
            old_source,
            new_source,
            options,
            InputTimings {
                load_ms: 0.0,
                parse_ms,
            },
        );
        response.detail = options.detail;
        apply_inline_impact(&mut response, new_source, &new_path, options);
        if options.detail != Detail::Digest {
            response.pagination = paginate(&mut response, options);
        }
        Ok(response)
    }

    pub fn diff_git(spec: &GitSpec, options: &Options) -> Result<DiffResponse, EngineError> {
        let (from, to, merge_base) = spec.resolve()?;
        let repo_path = if spec.repo.is_empty() {
            "."
        } else {
            spec.repo.as_str()
        };
        let git_repo = GitRepo::open(repo_path).map_err(EngineError::git)?;
        let load_start = Instant::now();

        if options.detail == Detail::Manifest {
            let manifest = git_repo
                .manifest(&from, &to, merge_base, &spec.paths)
                .map_err(EngineError::git)?;
            let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;
            return Ok(manifest_response(manifest, &spec.paths, load_ms, options));
        }

        let git_diff = git_repo
            .diff(&from, &to, merge_base, &spec.paths)
            .map_err(EngineError::git)?;
        let load_ms = load_start.elapsed().as_secs_f64() * 1000.0;

        let parse_start = Instant::now();
        let parsed_files: Vec<ParsedGitFile> = git_diff
            .pairs
            .par_iter()
            .map(|pair| parse_git_pair(pair, options))
            .collect();

        let mut old_symbols = Vec::new();
        let mut new_symbols = Vec::new();
        let mut old_containers = Vec::new();
        let mut new_containers = Vec::new();
        let mut warnings: Vec<Warning> = git_diff
            .warnings
            .iter()
            .map(|message| Warning {
                code: "file_skipped".to_string(),
                message: message.clone(),
                file: None,
                symbol: None,
            })
            .collect();
        let mut languages: BTreeSet<&'static str> = BTreeSet::new();
        let mut first_language: Option<Language> = None;
        let mut degraded_files: BTreeSet<String> = BTreeSet::new();
        let mut skipped: Vec<SkippedFile> = Vec::new();
        let mut lines_changed = 0usize;
        let mut diff_hunks = 0usize;
        let mut insertions = 0usize;
        let mut deletions = 0usize;
        let mut files_parsed = 0usize;
        let mut files_degraded = 0usize;
        let mut generated_files = 0usize;
        let mut dependency_changes = Vec::new();

        for parsed in parsed_files {
            if let Some(change) =
                dependencies::diff_imports(&parsed.path, &parsed.old_imports, &parsed.new_imports)
            {
                dependency_changes.push(change);
            }
            if parsed.degraded {
                files_degraded += 1;
            }
            if parsed.generated {
                generated_files += 1;
            }
            if let Some(language) = parsed.language {
                files_parsed += 1;
                languages.insert(language.as_str());
                if first_language.is_none() {
                    first_language = Some(language);
                }
            }
            if let Some(skipped_file) = parsed.skipped {
                skipped.push(skipped_file);
            }
            warnings.extend(parsed.warnings);
            for file in parsed.degraded_files {
                degraded_files.insert(file);
            }
            old_symbols.extend(parsed.old_symbols);
            new_symbols.extend(parsed.new_symbols);
            old_containers.extend(parsed.old_containers);
            new_containers.extend(parsed.new_containers);
            lines_changed += parsed.lines_changed;
            diff_hunks += parsed.diff_hunks;
            insertions += parsed.insertions;
            deletions += parsed.deletions;
        }
        let parse_ms = parse_start.elapsed().as_secs_f64() * 1000.0;

        let mut context = MatchContext {
            file_changes: git_diff.file_changes.clone(),
            degraded_files: degraded_files.iter().cloned().collect(),
            ..Default::default()
        };
        for (old_path, new_path) in &git_diff.file_moves {
            context
                .file_moves
                .insert(old_path.clone(), new_path.clone());
        }

        let match_start = Instant::now();
        let mut result = diff_symbols_with_containers(
            &old_symbols,
            &new_symbols,
            &old_containers,
            &new_containers,
            options,
            &context,
        );
        retain_kinds(&mut result.changes, options);
        if options.public_only {
            retain_public(&mut result.changes, &mut result.container_changes);
        }
        let aggregates = cdiff_core::schema::compute_aggregates(
            &result.changes,
            options.group_by,
            1000,
            git_diff.pairs.len(),
        );
        let match_ms = match_start.elapsed().as_secs_f64() * 1000.0;

        // Attach hunks while the sources are still owned by `git_diff`.
        let hunk_sources: Vec<HunkSource<'_>> = git_diff
            .pairs
            .iter()
            .map(|pair| {
                let display = pair
                    .new_path
                    .as_deref()
                    .or(pair.old_path.as_deref())
                    .unwrap_or("");
                HunkSource {
                    old_path: pair.old_path.as_deref().unwrap_or(display),
                    new_path: pair.new_path.as_deref().unwrap_or(display),
                    old: pair.old_source.as_deref().unwrap_or(""),
                    new: pair.new_source.as_deref().unwrap_or(""),
                }
            })
            .collect();
        let detail_start = Instant::now();
        if options.detail != Detail::Digest {
            attach_hunks(&mut result.changes, &hunk_sources, options);
        }
        let detail_ms = detail_start.elapsed().as_secs_f64() * 1000.0;

        let mut excluded_paths: Vec<String> = Vec::new();
        let mut excluded_files = 0usize;
        let mut excluded_truncated = false;
        if !spec.paths.is_empty() {
            match git_repo.changed_file_entries(&from, &to, merge_base) {
                Ok(all_entries) => {
                    let scoped: BTreeSet<&str> = git_diff
                        .pairs
                        .iter()
                        .flat_map(|pair| [pair.old_path.as_deref(), pair.new_path.as_deref()])
                        .flatten()
                        .collect();
                    let mut excluded: Vec<String> = Vec::new();
                    let mut split: Vec<String> = Vec::new();
                    for entry in &all_entries {
                        let old_in = entry
                            .old_path
                            .as_deref()
                            .map(|path| scoped.contains(path))
                            .unwrap_or(false);
                        let new_in = entry
                            .new_path
                            .as_deref()
                            .map(|path| scoped.contains(path))
                            .unwrap_or(false);
                        if entry.old_path.is_some() && entry.new_path.is_some() && old_in != new_in
                        {
                            // A rename whose other side is outside the scope.
                            // `git diff` represents the in-scope side as an
                            // add or delete, so do not count the other side as
                            // excluded, but say that the view is split.
                            split.push(
                                entry
                                    .new_path
                                    .clone()
                                    .or_else(|| entry.old_path.clone())
                                    .unwrap_or_default(),
                            );
                        }
                        if !(old_in || new_in) {
                            excluded.push(
                                entry
                                    .new_path
                                    .clone()
                                    .or_else(|| entry.old_path.clone())
                                    .unwrap_or_default(),
                            );
                        }
                    }
                    if !split.is_empty() {
                        split.sort();
                        split.dedup();
                        warnings.push(Warning {
                            code: "path_scope_split_rename".to_string(),
                            message: format!(
                                "path scope split a rename or move; only one side was analyzed: {}",
                                split.join(", ")
                            ),
                            file: None,
                            symbol: None,
                        });
                    }
                    excluded.sort();
                    excluded.dedup();
                    excluded_files = excluded.len();
                    if excluded.len() > options.max_skipped_files {
                        excluded.truncate(options.max_skipped_files);
                        excluded_truncated = true;
                    }
                    excluded_paths = excluded;
                }
                Err(error) => {
                    warnings.push(Warning {
                        code: "scope_count_failed".to_string(),
                        message: format!(
                            "could not list changed files outside the path scope: {error}"
                        ),
                        file: None,
                        symbol: None,
                    });
                }
            }
        }
        let mut coverage = Coverage {
            files_seen: git_diff.pairs.len(),
            files_parsed,
            files_skipped: git_diff.pairs.len().saturating_sub(files_parsed),
            files_degraded,
            generated_files,
            manifest_only_files: 0,
            skipped,
            skipped_truncated: false,
            scope: spec.paths.clone(),
            excluded_files,
            excluded: excluded_paths,
            excluded_truncated,
            manifest_only: false,
            impact_scan: None,
        };
        coverage.files_skipped = coverage.files_seen.saturating_sub(coverage.files_parsed);
        coverage = coverage.clip(options.max_skipped_files);

        let impact_start = Instant::now();
        apply_git_impact(
            &mut result.changes,
            &git_repo,
            &to,
            &git_diff,
            options,
            &mut warnings,
            &mut coverage,
        );
        let impact_ms = impact_start.elapsed().as_secs_f64() * 1000.0;

        let stats = Stats {
            files_changed: git_diff.pairs.len(),
            lines_changed,
            diff_hunks,
            semantic_changes: result.changes.len(),
            container_changes: result.container_changes.len(),
            file_changes: result.file_changes.len(),
            files_parsed,
            files_skipped: coverage.files_skipped,
            insertions,
            deletions,
            latency_ms: load_ms + parse_ms + match_ms + impact_ms + detail_ms,
            timings: Some(Timings {
                load_ms: Some(load_ms),
                parse_ms: Some(parse_ms),
                match_ms: Some(match_ms),
                impact_ms: Some(impact_ms),
                detail_ms: Some(detail_ms),
                render_ms: Some(0.0),
            }),
            cache: None,
        };

        let language = first_language.unwrap_or(Language::TypeScript);
        let mut response = DiffResponse::new(
            language,
            EffectiveMode::Fast,
            result.changes,
            result.container_changes,
            result.file_changes,
            dependency_changes,
            stats,
            warnings,
        )
        .with_coverage(coverage)
        .with_aggregates(aggregates);
        if languages.len() > 1 {
            response.language = "mixed".to_string();
        } else if languages.is_empty() {
            response.language = "unknown".to_string();
        }
        response.commit = git_diff.commit;
        if options.detail == Detail::Digest {
            response.changes.clear();
            response.container_changes.clear();
        }
        response.detail = options.detail;
        if options.detail != Detail::Digest {
            response.pagination = paginate(&mut response, options);
        }
        Ok(response)
    }

    pub fn default_git_spec(repo: Option<String>) -> GitSpec {
        GitSpec {
            repo: repo.unwrap_or_else(|| ".".to_string()),
            ..Default::default()
        }
    }

    /// Snapshot the working tree as a tree object (no refs, no index changes).
    ///
    /// The object id can be passed back to `diff_git` as `from`, or used with
    /// `--baseline <tree>` to compare only the edits made after the snapshot.
    pub fn snapshot_worktree(repo: Option<&str>) -> Result<String, EngineError> {
        let repo_path = repo.filter(|path| !path.is_empty()).unwrap_or(".");
        GitRepo::open(repo_path)
            .map_err(EngineError::git)?
            .snapshot_worktree()
            .map_err(EngineError::git)
    }

    /// Find references to a symbol in the current working tree.
    ///
    /// This runs before any edit exists, so it cannot hang off a
    /// [`DiffResponse`]. It reuses the same one-shot lexical index as
    /// `--impact indexed`: `git grep` discovers candidate files, then each
    /// supported language classifies occurrences as code, comment, string or
    /// doc. Document formats count as text references.
    pub fn refs(
        symbol: &str,
        repo: Option<&str>,
        max_sites: usize,
    ) -> Result<RefsResponse, EngineError> {
        let symbol = symbol.trim();
        if symbol.is_empty() {
            return Err(EngineError::invalid(
                "empty symbol",
                "Pass a symbol name, for example `cdiff refs getUser`.",
            ));
        }
        let pattern = symbol
            .rsplit('.')
            .next()
            .unwrap_or(symbol)
            .trim()
            .to_string();
        let qualifier = symbol
            .rsplit_once('.')
            .map(|(parent, _)| parent.rsplit('.').next().unwrap_or(parent))
            .filter(|parent| !parent.is_empty())
            .map(str::to_string);
        if pattern.is_empty() {
            return Err(EngineError::invalid(
                format!("`{symbol}` has no searchable identifier"),
                "Pass a symbol such as `getUser` or `User.fetch`.",
            ));
        }
        let repo_path = repo.filter(|path| !path.is_empty()).unwrap_or(".");
        let git_repo = GitRepo::open(repo_path).map_err(EngineError::git)?;
        let side = GrepSide::Worktree;
        let candidate = git_repo
            .grep_files(std::slice::from_ref(&pattern), &side)
            .map_err(EngineError::git)?;
        let mut files = candidate.files;
        let mut truncated = candidate.truncated;
        if files.len() > 2_000 {
            files.truncate(2_000);
            truncated = true;
        }
        let read = git_repo
            .read_text_files(&files, &side)
            .map_err(EngineError::git)?;
        truncated |= read.truncated;

        let cap = if max_sites == 0 {
            usize::MAX
        } else {
            max_sites
        };
        let mut code_references = 0usize;
        let mut text_references = 0usize;
        let mut sites: Vec<ImpactSite> = Vec::new();
        for (path, source) in &read.files {
            // A qualified lookup asks for one member of one container. A file
            // that never mentions the container cannot be using that member as
            // `Container.member`, so it is not a candidate for this member.
            let container_mentioned = qualifier
                .as_deref()
                .map(|parent| cdiff_core::impact::contains_identifier(source, parent))
                .unwrap_or(true);
            if !container_mentioned {
                continue;
            }
            for hit in indexed_hits(path, source, std::slice::from_ref(&pattern)) {
                if !cdiff_core::impact::matches_reference(
                    &hit.text,
                    &pattern,
                    qualifier.as_deref(),
                    // In a file that mentions the container, a bare member
                    // name can be an object-literal key for that type, so it
                    // is kept; outside those files only qualified/member
                    // access counts.
                    container_mentioned,
                ) {
                    continue;
                }
                match hit.kind {
                    ReferenceKind::Code => code_references += 1,
                    ReferenceKind::Comment | ReferenceKind::String | ReferenceKind::Doc => {
                        text_references += 1;
                    }
                }
                if sites.len() < cap {
                    sites.push(ImpactSite {
                        file: path.clone(),
                        line: hit.line,
                        column: hit.column,
                        excerpt: cdiff_core::impact::excerpt(&hit.text),
                        kind: hit.kind,
                    });
                }
            }
        }
        let references = code_references + text_references;
        truncated |= references > sites.len();
        let files_scanned = read
            .files
            .iter()
            .filter(|(path, _)| Language::from_extension(path).is_some())
            .count();
        let status = if references == 0 {
            ImpactStatus::NoReferencesFound
        } else {
            ImpactStatus::ReferencesFound
        };
        let mut note = String::from(
            "lexical whole-repo index; matches the identifier name, classified as code, comment, string or doc; not a type-checked call graph",
        );
        if symbol != pattern {
            note.push_str(&format!(
                "; searched the leaf `{pattern}` of `{symbol}`, counting `{symbol}` and member access (`.{pattern}`) only in files that mention the container"
            ));
        } else if references > 20 {
            note.push_str(
                "; this is an unqualified name, so every same-named declaration or member matches; pass `Type.member` to qualify by container",
            );
        }
        Ok(RefsResponse {
            schema_version: cdiff_core::schema::SCHEMA_VERSION.to_string(),
            symbol: symbol.to_string(),
            pattern,
            method: "index",
            scope: "repo:worktree".to_string(),
            status,
            references,
            code_references,
            text_references,
            sites,
            truncated,
            files_scanned,
            files_total: candidate.files_scanned,
            note: Some(note),
        })
    }
}

fn inline_manifest_response(
    language: Language,
    old_source: &str,
    new_source: &str,
    old_path: &str,
    new_path: &str,
    options: &Options,
) -> DiffResponse {
    let stats = line_stats_full(old_source, new_source);
    let renamed = old_path != new_path;
    let changed = old_source != new_source || renamed;
    let files_seen = usize::from(changed);
    let mut skipped = Vec::new();
    if changed {
        skipped.push(SkippedFile {
            path: new_path.to_string(),
            reason: SkipReason::ManifestOnly,
        });
    }
    let coverage = Coverage {
        files_seen,
        files_parsed: 0,
        files_skipped: files_seen,
        files_degraded: 0,
        skipped,
        scope: Vec::new(),
        excluded_files: 0,
        excluded: Vec::new(),
        excluded_truncated: false,
        manifest_only: true,
        ..Default::default()
    };
    let stats = Stats {
        file_changes: usize::from(changed),
        files_changed: files_seen,
        lines_changed: stats.lines_changed,
        diff_hunks: stats.hunks,
        insertions: stats.insertions,
        deletions: stats.deletions,
        latency_ms: 0.0,
        timings: Some(Timings {
            load_ms: Some(0.0),
            parse_ms: Some(0.0),
            match_ms: Some(0.0),
            impact_ms: Some(0.0),
            detail_ms: Some(0.0),
            render_ms: Some(0.0),
        }),
        ..Default::default()
    };
    let file_changes = if renamed {
        vec![cdiff_core::schema::FileChange {
            kind: cdiff_core::schema::FileChangeType::Rename,
            old_path: Some(old_path.to_string()),
            new_path: Some(new_path.to_string()),
            confidence: 1.0,
            attributes: Default::default(),
            insertions: None,
            deletions: None,
            role: cdiff_core::schema::file_role(new_path),
        }]
    } else if old_source != new_source {
        vec![cdiff_core::schema::FileChange {
            kind: cdiff_core::schema::FileChangeType::Modify,
            old_path: None,
            new_path: Some(new_path.to_string()),
            confidence: 1.0,
            attributes: Default::default(),
            insertions: Some(stats.insertions),
            deletions: Some(stats.deletions),
            role: cdiff_core::schema::file_role(new_path),
        }]
    } else {
        Vec::new()
    };
    let response = DiffResponse::new(
        language,
        EffectiveMode::Fast,
        Vec::new(),
        Vec::new(),
        file_changes,
        Vec::new(),
        stats,
        Vec::new(),
    )
    .as_manifest(coverage);
    let _ = options;
    response
}

fn manifest_response(
    manifest: cdiff_git::GitManifest,
    scope: &[String],
    load_ms: f64,
    options: &Options,
) -> DiffResponse {
    let mut languages: BTreeSet<&'static str> = BTreeSet::new();
    let mut first_language: Option<Language> = None;
    for entry in &manifest.entries {
        if let Some(language) = Language::from_extension(entry.display_path()) {
            languages.insert(language.as_str());
            if first_language.is_none() {
                first_language = Some(language);
            }
        }
    }
    let file_changes: Vec<cdiff_core::schema::FileChange> = manifest
        .entries
        .iter()
        .filter_map(|entry| entry.file_change())
        .collect();
    let generated_files = manifest
        .entries
        .iter()
        .filter(|entry| cdiff_core::schema::is_generated(entry.display_path()))
        .count();
    let coverage = Coverage {
        files_seen: manifest.entries.len(),
        files_parsed: 0,
        // A manifest did not skip anything: it deliberately did not parse.
        files_skipped: 0,
        files_degraded: 0,
        generated_files,
        manifest_only_files: manifest.entries.len(),
        skipped: Vec::new(),
        skipped_truncated: false,
        scope: scope.to_vec(),
        excluded_files: manifest.excluded_files,
        excluded: manifest
            .excluded_paths
            .iter()
            .take(options.max_skipped_files)
            .cloned()
            .collect(),
        excluded_truncated: manifest.excluded_paths.len() > options.max_skipped_files,
        manifest_only: true,
        impact_scan: None,
    };
    let stats = Stats {
        file_changes: file_changes.len(),
        files_changed: manifest.entries.len(),
        lines_changed: manifest.insertions + manifest.deletions,
        insertions: manifest.insertions,
        deletions: manifest.deletions,
        latency_ms: load_ms,
        timings: Some(Timings {
            load_ms: Some(load_ms),
            parse_ms: Some(0.0),
            match_ms: Some(0.0),
            impact_ms: Some(0.0),
            detail_ms: Some(0.0),
            render_ms: Some(0.0),
        }),
        ..Default::default()
    };
    let mut response = DiffResponse::new(
        first_language.unwrap_or(Language::TypeScript),
        EffectiveMode::Fast,
        Vec::new(),
        Vec::new(),
        file_changes,
        Vec::new(),
        stats,
        manifest
            .warnings
            .iter()
            .map(|message| Warning {
                code: "file_skipped".to_string(),
                message: message.clone(),
                file: None,
                symbol: None,
            })
            .collect(),
    )
    .as_manifest(coverage);
    if languages.len() > 1 {
        response.language = "mixed".to_string();
    } else if languages.is_empty() {
        response.language = "unknown".to_string();
    }
    response.commit = manifest.commit;
    response.pagination = paginate(&mut response, options);
    response
}

fn impact_patterns(changes: &[cdiff_core::schema::Change]) -> Vec<String> {
    changes
        .iter()
        .filter_map(search_name)
        .map(|(name, _)| name)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn hit_column(text: &str, patterns: &[String]) -> u32 {
    patterns
        .iter()
        .filter(|pattern| cdiff_core::impact::contains_identifier(text, pattern))
        .map(|pattern| column_of(text, pattern))
        .min()
        .unwrap_or(1)
}

fn is_plain_identifier(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(is_ident_byte)
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Column of the first whole identifier in `text` that is one of `names`.
/// Equivalent to the minimum `column_of` over every matching pattern.
fn first_identifier_column(text: &str, names: &std::collections::HashSet<&str>) -> Option<u32> {
    let bytes = text.as_bytes();
    let mut start = None;
    for (idx, &byte) in bytes.iter().enumerate() {
        if is_ident_byte(byte) {
            start.get_or_insert(idx);
        } else if let Some(from) = start.take() {
            if names.contains(&text[from..idx]) {
                return Some((from + 1) as u32);
            }
        }
    }
    if let Some(from) = start {
        if names.contains(&text[from..]) {
            return Some((from + 1) as u32);
        }
    }
    None
}

/// Lex one candidate file for the indexed impact/refs search.
///
/// Code files use the language-aware comment/string scanner. Document formats
/// (Markdown, JSON, YAML, TOML, SQL) have no code lexer, so a whole-identifier
/// match on a line is reported as a `doc` reference instead of being dropped:
/// docs are still a real place a stale name can remain.
fn indexed_hits(path: &str, source: &str, patterns: &[String]) -> Vec<ReferenceHit> {
    let Some(language) = Language::from_extension(path) else {
        return Vec::new();
    };
    if language.is_document() {
        let mut hits = Vec::new();
        // Document lines (especially minified JSON or long Markdown prose) can
        // be far longer than code lines. Tokenize each line once instead of
        // asking every pattern whether it occurs.
        let plain = patterns.iter().all(|pattern| is_plain_identifier(pattern));
        let names: std::collections::HashSet<&str> = patterns.iter().map(String::as_str).collect();
        for (idx, line) in source.lines().enumerate() {
            let column = if plain {
                first_identifier_column(line, &names)
            } else if patterns
                .iter()
                .any(|pattern| cdiff_core::impact::contains_identifier(line, pattern))
            {
                Some(hit_column(line, patterns))
            } else {
                None
            };
            if let Some(column) = column {
                hits.push(ReferenceHit {
                    file: path.to_string(),
                    line: idx as u32 + 1,
                    column,
                    text: line.to_string(),
                    kind: ReferenceKind::Doc,
                });
            }
        }
        return hits;
    }
    cdiff_lang::references::scan(language, source, patterns)
        .into_iter()
        .map(|hit| ReferenceHit {
            file: path.to_string(),
            line: hit.line,
            column: hit.column,
            text: hit.text,
            kind: hit.kind,
        })
        .collect()
}

fn apply_inline_impact(
    response: &mut DiffResponse,
    new_source: &str,
    new_path: &str,
    options: &Options,
) {
    if options.detail != Detail::Full {
        return;
    }
    if options.impact == ImpactMode::Off {
        mark_not_checked(
            &mut response.changes,
            "impact checks disabled (--impact off)",
        );
        return;
    }
    let patterns = impact_patterns(&response.changes);
    if patterns.is_empty() {
        return;
    }
    if options.impact == ImpactMode::Indexed {
        let hits = indexed_hits(new_path, new_source, &patterns);
        attach_indexed_impact(
            &mut response.changes,
            &hits,
            "inline:new",
            options.impact_sites,
            false,
        );
        response.coverage.impact_scan = Some(cdiff_core::schema::ImpactScan {
            scope: "inline:new".to_string(),
            method: "index",
            files_scanned: 1,
            files_total: 1,
            truncated: false,
        });
        return;
    }
    let file = response
        .changes
        .iter()
        .find_map(|change| change.new.as_ref().map(|location| location.file.clone()))
        .unwrap_or_else(|| new_path.to_string());
    let mut hits = Vec::new();
    for (idx, line) in new_source.lines().enumerate() {
        if patterns
            .iter()
            .any(|pattern| cdiff_core::impact::contains_identifier(line, pattern))
        {
            hits.push(ReferenceHit {
                file: file.clone(),
                line: idx as u32 + 1,
                column: hit_column(line, &patterns),
                text: line.to_string(),
                kind: cdiff_core::schema::ReferenceKind::Code,
            });
        }
    }
    attach_impact(
        &mut response.changes,
        &hits,
        "inline:new",
        options.impact_sites,
        false,
        Some("textual scan of the supplied new source only; use git mode to check the whole repository".to_string()),
    );
    response.coverage.impact_scan = Some(cdiff_core::schema::ImpactScan {
        scope: "inline:new".to_string(),
        method: "text_scan",
        files_scanned: 1,
        files_total: 1,
        truncated: false,
    });
}

fn apply_git_impact(
    changes: &mut [cdiff_core::schema::Change],
    repo: &GitRepo,
    to: &str,
    diff: &cdiff_git::GitDiff,
    options: &Options,
    warnings: &mut Vec<Warning>,
    coverage: &mut Coverage,
) {
    if options.detail != Detail::Full {
        return;
    }
    if options.impact == ImpactMode::Off {
        mark_not_checked(changes, "impact checks disabled (--impact off)");
        return;
    }
    let patterns = impact_patterns(changes);
    if patterns.is_empty() {
        return;
    }
    if options.impact == ImpactMode::Indexed {
        apply_indexed_git_impact(changes, repo, to, options, warnings, coverage);
        return;
    }
    if options.impact == ImpactMode::Changed {
        let mut hits = Vec::new();
        let mut files_scanned = 0usize;
        for pair in &diff.pairs {
            let Some(source) = pair.new_source.as_deref() else {
                continue;
            };
            let path = pair
                .new_path
                .as_deref()
                .or(pair.old_path.as_deref())
                .unwrap_or("");
            files_scanned += 1;
            for (idx, line) in source.lines().enumerate() {
                if patterns
                    .iter()
                    .any(|pattern| cdiff_core::impact::contains_identifier(line, pattern))
                {
                    hits.push(ReferenceHit {
                        file: path.to_string(),
                        line: idx as u32 + 1,
                        column: hit_column(line, &patterns),
                        text: line.to_string(),
                        kind: cdiff_core::schema::ReferenceKind::Code,
                    });
                }
            }
        }
        attach_impact(
            changes,
            &hits,
            "changed_files",
            options.impact_sites,
            false,
            Some(
                "textual scan of changed files only; pass --impact repo to search the whole tree"
                    .to_string(),
            ),
        );
        coverage.impact_scan = Some(cdiff_core::schema::ImpactScan {
            scope: "changed_files".to_string(),
            method: "text_scan",
            files_scanned,
            files_total: files_scanned,
            truncated: false,
        });
        return;
    }

    let side = grep_side(to);
    let scope = match side {
        GrepSide::Worktree => "repo:worktree".to_string(),
        GrepSide::Index => "repo:index".to_string(),
        GrepSide::Revision(ref rev) => format!("repo:{rev}"),
    };
    match repo.grep(&patterns, &side) {
        Ok(result) => {
            let hits: Vec<ReferenceHit> = result
                .hits
                .iter()
                .map(|hit| ReferenceHit {
                    file: hit.file.clone(),
                    line: hit.line,
                    column: hit_column(&hit.text, &patterns),
                    text: hit.text.clone(),
                    kind: cdiff_core::schema::ReferenceKind::Code,
                })
                .collect();
            attach_impact(
                changes,
                &hits,
                scope.clone(),
                options.impact_sites,
                result.truncated,
                None,
            );
            coverage.impact_scan = Some(cdiff_core::schema::ImpactScan {
                scope,
                method: "text_scan",
                files_scanned: result.files_scanned,
                files_total: result.files_scanned,
                truncated: result.truncated,
            });
        }
        Err(error) => {
            warnings.push(Warning {
                code: "impact_unavailable".to_string(),
                message: format!("reference check could not run: {error}"),
                file: None,
                symbol: None,
            });
            mark_not_checked(changes, "reference scan failed; see warnings");
        }
    }
}

fn apply_indexed_git_impact(
    changes: &mut [cdiff_core::schema::Change],
    repo: &GitRepo,
    to: &str,
    options: &Options,
    warnings: &mut Vec<Warning>,
    coverage: &mut Coverage,
) {
    let patterns = impact_patterns(changes);
    if patterns.is_empty() {
        return;
    }
    let side = grep_side(to);
    let scope = match side {
        GrepSide::Worktree => "repo:worktree".to_string(),
        GrepSide::Index => "repo:index".to_string(),
        GrepSide::Revision(ref rev) => format!("repo:{rev}"),
    };
    let candidate = match repo.grep_files(&patterns, &side) {
        Ok(result) => result,
        Err(error) => {
            warnings.push(Warning {
                code: "impact_unavailable".to_string(),
                message: format!("reference index could not run: {error}"),
                file: None,
                symbol: None,
            });
            mark_not_checked(changes, "reference index failed; see warnings");
            return;
        }
    };
    let mut files = candidate.files;
    let mut truncated = candidate.truncated;
    if files.len() > 2_000 {
        files.truncate(2_000);
        truncated = true;
    }
    let read = match repo.read_text_files(&files, &side) {
        Ok(read) => read,
        Err(error) => {
            warnings.push(Warning {
                code: "impact_unavailable".to_string(),
                message: format!("reference index could not read candidates: {error}"),
                file: None,
                symbol: None,
            });
            mark_not_checked(changes, "reference index failed; see warnings");
            return;
        }
    };
    truncated |= read.truncated;
    // Lex candidate files in parallel; indexed collection preserves file
    // order, so reference sites remain deterministic.
    let hits: Vec<ReferenceHit> = read
        .files
        .par_iter()
        .map(|(path, source)| indexed_hits(path, source, &patterns))
        .collect::<Vec<_>>()
        .into_iter()
        .flatten()
        .collect();
    attach_indexed_impact(
        changes,
        &hits,
        scope.clone(),
        options.impact_sites,
        truncated,
    );
    let files_scanned = read
        .files
        .iter()
        .filter(|(path, _)| Language::from_extension(path).is_some())
        .count();
    coverage.impact_scan = Some(cdiff_core::schema::ImpactScan {
        scope,
        method: "index",
        files_scanned,
        files_total: candidate.files_scanned,
        truncated,
    });
}

fn grep_side(to: &str) -> GrepSide {
    if to.eq_ignore_ascii_case("WORKTREE") {
        GrepSide::Worktree
    } else if to.eq_ignore_ascii_case("INDEX") {
        GrepSide::Index
    } else {
        GrepSide::Revision(to.to_string())
    }
}

fn default_path(language: Language) -> &'static str {
    match language {
        Language::TypeScript => "input.ts",
        Language::JavaScript => "input.js",
        Language::Tsx => "input.tsx",
        Language::Python => "input.py",
        Language::Go => "input.go",
        Language::Rust => "input.rs",
        Language::Php => "input.php",
        Language::C => "input.c",
        Language::Cpp => "input.cpp",
        Language::Zig => "input.zig",
        Language::Java => "input.java",
        Language::CSharp => "input.cs",
        Language::Swift => "input.swift",
        Language::Ruby => "input.rb",
        Language::Bash => "input.sh",
        Language::Json => "input.json",
        Language::Yaml => "input.yaml",
        Language::Toml => "input.toml",
        Language::Sql => "input.sql",
        Language::Markdown => "input.md",
        Language::Prisma => "input.prisma",
    }
}

#[derive(Clone, Debug)]
pub struct EngineError {
    code: &'static str,
    message: String,
    hint: Option<String>,
    status: u16,
}

impl EngineError {
    pub fn invalid(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            code: "INVALID_REQUEST",
            message: message.into(),
            hint: Some(hint.into()),
            status: 400,
        }
    }

    pub fn git(error: anyhow::Error) -> Self {
        let full = format!("{error:#}");
        let first_line = full
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("unknown git error");
        Self {
            code: "GIT_ERROR",
            message: format!("git error: {first_line}"),
            hint: Some(
                "Check the repository path, the revision names, and that the commit exists."
                    .to_string(),
            ),
            status: 422,
        }
    }

    pub fn file_too_large(what: &str, size: usize, limit: usize) -> Self {
        Self {
            code: "FILE_TOO_LARGE",
            message: format!("{what} is {size} bytes, above the {limit} byte limit"),
            hint: Some("Raise max_file_bytes or diff a smaller file.".to_string()),
            status: 413,
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            code: "INTERNAL_ERROR",
            message: message.into(),
            hint: None,
            status: 500,
        }
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn hint(&self) -> Option<&str> {
        self.hint.as_deref()
    }

    pub fn exit_code(&self) -> i32 {
        match self.code {
            "INVALID_REQUEST" => 2,
            "FILE_TOO_LARGE" | "GIT_ERROR" => 3,
            _ => 4,
        }
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for EngineError {}

impl From<anyhow::Error> for EngineError {
    fn from(error: anyhow::Error) -> Self {
        Self::internal(format!("{error:#}"))
    }
}

pub fn language_from_str(value: &str) -> Result<Language, EngineError> {
    Language::from_str(value).map_err(|_| {
        EngineError::invalid(
            format!("unsupported language `{value}`"),
            "Use typescript, javascript, tsx, python, go, rust, php, c, cpp, zig, java, csharp, swift, ruby, bash, json, yaml, toml, sql or markdown.",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_head_vs_worktree() {
        let spec = GitSpec::default();
        assert_eq!(
            spec.resolve().unwrap(),
            ("HEAD".to_string(), "WORKTREE".to_string(), false)
        );
    }

    #[test]
    fn parses_three_dot_range_as_merge_base() {
        let spec = GitSpec {
            revspec: Some("main...feature".to_string()),
            ..Default::default()
        };
        assert_eq!(
            spec.resolve().unwrap(),
            ("main".to_string(), "feature".to_string(), true)
        );
    }

    #[test]
    fn staged_uses_index() {
        let spec = GitSpec {
            staged: true,
            ..Default::default()
        };
        assert_eq!(
            spec.resolve().unwrap(),
            ("HEAD".to_string(), "INDEX".to_string(), false)
        );
    }

    #[test]
    fn conflicting_base_and_range_is_rejected() {
        let spec = GitSpec {
            base: Some("main".to_string()),
            revspec: Some("a..b".to_string()),
            ..Default::default()
        };
        let error = spec.resolve().unwrap_err();
        assert_eq!(error.code(), "INVALID_REQUEST");
    }

    #[test]
    fn inline_mode_labels_each_side_with_its_own_path() {
        let old = "export function alpha(a: number) { return a * 2; }\n";
        let new = "export function beta(a: number) { const b = a; return b + 1; }\n";
        let response = Engine::diff_inline(
            Language::TypeScript,
            old,
            new,
            Some("src/old.ts"),
            Some("src/new.ts"),
            &Options::default(),
        )
        .unwrap();

        assert!(!response.changes.is_empty());
        for change in &response.changes {
            if let Some(location) = &change.old {
                assert_eq!(location.file, "src/old.ts", "{:?}", change.kind);
            }
            if let Some(location) = &change.new {
                assert_eq!(location.file, "src/new.ts", "{:?}", change.kind);
            }
        }
    }

    #[test]
    fn inline_indexed_impact_classifies_comment_hits() {
        let response = Engine::diff_inline(
            Language::TypeScript,
            "export function fetchUser() { return 1; }\n",
            "// fetchUser moved here\nexport function getUser() { return 1; }\n",
            Some("src/a.ts"),
            Some("src/a.ts"),
            &Options {
                impact: ImpactMode::Indexed,
                ..Default::default()
            },
        )
        .unwrap();
        let impact = response.changes[0].impact.as_ref().unwrap();
        assert_eq!(impact.method, "index");
        assert_eq!(impact.code_references, 0);
        assert_eq!(impact.text_references, 1);
        assert_eq!(
            impact.sites[0].kind,
            cdiff_core::schema::ReferenceKind::Comment
        );
    }

    #[test]
    fn inline_manifest_reports_a_rename_even_with_identical_content() {
        let source = "export function keep(a: number) { return a; }\n";
        let response = Engine::diff_inline(
            Language::TypeScript,
            source,
            source,
            Some("src/old.ts"),
            Some("src/new.ts"),
            &Options {
                detail: Detail::Manifest,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(response.detail, Detail::Manifest);
        assert_eq!(response.coverage.files_seen, 1);
        assert!(!response.file_changes.is_empty());
        assert_eq!(
            response.file_changes[0].kind,
            cdiff_core::schema::FileChangeType::Rename
        );
    }

    #[test]
    fn inline_manifest_reports_a_content_change_in_file_changes() {
        let response = Engine::diff_inline(
            Language::TypeScript,
            "export const a = 1;\n",
            "export const a = 2;\n",
            Some("src/a.ts"),
            Some("src/a.ts"),
            &Options {
                detail: Detail::Manifest,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(response.detail, Detail::Manifest);
        assert_eq!(response.file_changes.len(), 1);
        assert_eq!(
            response.file_changes[0].kind,
            cdiff_core::schema::FileChangeType::Modify
        );
        assert!(response.file_changes[0].insertions.is_some());
    }

    #[test]
    fn inline_mode_detects_a_file_rename() {
        let source = "export function keep(a: number) { return a; }\n";
        let response = Engine::diff_inline(
            Language::TypeScript,
            source,
            source,
            Some("src/old.ts"),
            Some("src/new.ts"),
            &Options::default(),
        )
        .unwrap();

        assert_eq!(response.file_changes.len(), 1);
        assert_eq!(
            response.file_changes[0].kind,
            cdiff_core::schema::FileChangeType::Rename
        );
        assert_eq!(
            response.file_changes[0].old_path.as_deref(),
            Some("src/old.ts")
        );
        assert_eq!(
            response.file_changes[0].new_path.as_deref(),
            Some("src/new.ts")
        );
    }

    #[test]
    fn legacy_single_path_still_defaults_both_sides() {
        let request: DiffRequest = serde_json::from_str(
            r#"{"source":{"type":"inline","language":"typescript","old":"","new":"","path":"src/api.ts"}}"#,
        )
        .unwrap();
        let RequestSource::Inline {
            old_path, new_path, ..
        } = request.source
        else {
            panic!("expected inline source");
        };
        assert_eq!(old_path.as_deref(), Some("src/api.ts"));
        assert_eq!(new_path, None);
    }
}
