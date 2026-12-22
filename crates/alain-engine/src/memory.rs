//! Codebase-memory queries: CODEOWNERS, git authorship, and why-history.
//!
//! Everything here is local: CODEOWNERS files, git logs and the optional local
//! history index. No GitHub, issue tracker or model call is made.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use alain_core::{
    AuthorSummary, CodeOwnerMatch, DefinitionView, HistoryPullRequest, Index, OwnersCoverage,
    OwnersResponse, WhyCommit, WhyCoverage, WhyPullRequest, WhyResponse,
};
use anyhow::{anyhow, bail, Context, Result};
use globset::{GlobBuilder, GlobMatcher};

use crate::{git, history, query};

const CODEOWNERS_PATHS: &[&str] = &[
    ".github/CODEOWNERS",
    "CODEOWNERS",
    "docs/CODEOWNERS",
    ".gitlab/CODEOWNERS",
];

const AUTHOR_LIMIT: usize = 10;
const BODY_LIMIT: usize = 2000;

struct CodeownersRule {
    line: u32,
    pattern: String,
    owners: Vec<String>,
    matcher: GlobMatcher,
}

fn normalize_existing_path(root: &Path, input: &str) -> Result<String> {
    let input = input.trim();
    if input.is_empty() {
        bail!("path is empty");
    }
    let root_canon = root
        .canonicalize()
        .with_context(|| format!("could not resolve repository {}", root.display()))?;
    let candidate = if Path::new(input).is_absolute() {
        PathBuf::from(input)
    } else {
        root_canon.join(input)
    };
    let candidate = candidate
        .canonicalize()
        .with_context(|| format!("path not found in repository: {input}"))?;
    let relative = candidate
        .strip_prefix(&root_canon)
        .map_err(|_| anyhow!("path is outside the repository: {input}"))?;
    if relative.as_os_str().is_empty() {
        bail!("path is the repository root; point at a file or directory");
    }
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

fn codeowners_glob(pattern: &str) -> Option<String> {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern == "/" || pattern.starts_with('!') {
        return None;
    }
    let anchored = pattern.starts_with('/');
    let is_dir = pattern.ends_with('/');
    let core = pattern.trim_start_matches('/').trim_end_matches('/');
    if core.is_empty() {
        return None;
    }
    let mut glob = core.to_string();
    if !anchored && !core.contains('/') {
        glob = format!("**/{glob}");
    }
    if is_dir {
        glob.push_str("/**");
    }
    Some(glob)
}

fn parse_codeowners(root: &Path, relative: &str) -> Result<Vec<CodeownersRule>> {
    let text = fs::read_to_string(root.join(relative))
        .with_context(|| format!("could not read {relative}"))?;
    let mut rules = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let content = raw.split('#').next().unwrap_or("").trim();
        if content.is_empty() {
            continue;
        }
        let mut fields = content.split_whitespace();
        let Some(pattern) = fields.next() else {
            continue;
        };
        let owners: Vec<String> = fields.map(str::to_string).collect();
        if owners.is_empty() {
            continue;
        }
        let Some(glob) = codeowners_glob(pattern) else {
            continue;
        };
        let matcher = GlobBuilder::new(&glob)
            .literal_separator(true)
            .build()
            .with_context(|| format!("invalid CODEOWNERS pattern `{pattern}` in {relative}"))?
            .compile_matcher();
        rules.push(CodeownersRule {
            line: index as u32 + 1,
            pattern: pattern.to_string(),
            owners,
            matcher,
        });
    }
    Ok(rules)
}

fn rule_matches(rule: &CodeownersRule, path: &str) -> bool {
    if rule.matcher.is_match(path) || rule.matcher.is_match(format!("{path}/")) {
        return true;
    }
    // A CODEOWNERS pattern that names a directory covers its descendants too.
    let mut current = Path::new(path).parent();
    while let Some(parent) = current {
        if parent.as_os_str().is_empty() {
            break;
        }
        if rule.matcher.is_match(parent) {
            return true;
        }
        current = parent.parent();
    }
    false
}

fn read_codeowners(root: &Path) -> Option<(String, Vec<CodeownersRule>)> {
    for candidate in CODEOWNERS_PATHS {
        if root.join(candidate).is_file() {
            if let Ok(rules) = parse_codeowners(root, candidate) {
                return Some((candidate.to_string(), rules));
            }
            return Some((candidate.to_string(), Vec::new()));
        }
    }
    None
}

fn top_authors(
    root: &Path,
    path: &str,
    follow: bool,
) -> Result<(Vec<AuthorSummary>, usize, usize, bool)> {
    match git::authors_for_path(root, path, follow) {
        Ok(authors) => {
            let total = authors.len();
            let commits: usize = authors.iter().map(|author| author.commits).sum();
            let shown = authors.into_iter().take(AUTHOR_LIMIT).collect();
            Ok((shown, total, commits, false))
        }
        Err(_) => Ok((Vec::new(), 0, 0, true)),
    }
}

/// Resolve CODEOWNERS and historical authors for one repository path.
pub fn owners(root: &Path, path: &str) -> Result<OwnersResponse> {
    let path = normalize_existing_path(root, path)?;
    let follow = root.join(&path).is_file();
    let (codeowners_file, rules) = read_codeowners(root).unzip();
    let rules = rules.unwrap_or_default();
    let matches: Vec<(usize, &CodeownersRule)> = rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule_matches(rule, &path))
        .collect();
    let selected_index = matches.last().map(|(index, _)| *index);
    let codeowners_matches: Vec<CodeOwnerMatch> = matches
        .iter()
        .map(|(index, rule)| CodeOwnerMatch {
            line: rule.line,
            pattern: rule.pattern.clone(),
            owners: rule.owners.clone(),
            selected: Some(*index) == selected_index,
        })
        .collect();
    let codeowners = selected_index
        .and_then(|index| rules.get(index))
        .map(|rule| rule.owners.clone())
        .unwrap_or_default();
    let (authors, authors_total, commits_scanned, history_error) =
        top_authors(root, &path, follow)?;

    let mut notes = vec![
        "CODEOWNERS is declarative policy and can be stale; the last matching rule is selected.".to_string(),
        "Authors come from git log --no-merges for the path (renames followed for files). They are historical evidence, not a current team roster.".to_string(),
        "Reviewers, issue discussions and current team membership are not included.".to_string(),
    ];
    if codeowners_file.is_none() {
        notes.insert(
            0,
            "No CODEOWNERS file found (checked .github/CODEOWNERS, CODEOWNERS, docs/CODEOWNERS, .gitlab/CODEOWNERS).".to_string(),
        );
    }
    if history_error {
        notes.push("git history could not be read for this path; authorship is empty.".to_string());
    }
    let summary = if codeowners_matches.is_empty() {
        format!(
            "{}: no CODEOWNERS rule matched; {} author(s) over {} commit(s)",
            path, authors_total, commits_scanned
        )
    } else {
        format!(
            "{}: {} CODEOWNERS match(es), effective owners: {}; {} author(s) over {} commit(s)",
            path,
            codeowners_matches.len(),
            if codeowners.is_empty() {
                "(none)".to_string()
            } else {
                codeowners.join(", ")
            },
            authors_total,
            commits_scanned
        )
    };
    Ok(OwnersResponse {
        path,
        codeowners_file: codeowners_file.clone(),
        codeowners_matches,
        codeowners,
        authors: authors.clone(),
        summary,
        coverage: OwnersCoverage {
            codeowners_file,
            commits_scanned,
            authors_total,
            authors_shown: authors.len(),
            notes,
        },
    })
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

/// Explain why a path or declaration exists by returning git evidence for its
/// file/path history, inferred PRs, and local ownership.
pub fn why(index: &Index, root: &Path, target: &str, limit: usize) -> Result<WhyResponse> {
    let target = target.trim();
    if target.is_empty() {
        bail!("target is empty");
    }
    let mut definitions: Vec<DefinitionView> = Vec::new();
    let mut paths: BTreeSet<String> = BTreeSet::new();
    let kind;
    if let Ok(path) = normalize_existing_path(root, target) {
        kind = "path";
        paths.insert(path);
    } else {
        kind = "symbol";
        let resolved = query::definitions(index, target);
        if resolved.is_empty() {
            bail!("no path or declaration matched `{target}`");
        }
        for symbol in &resolved {
            definitions.push(query::definition_view(index, symbol));
            paths.insert(query::definition_path(index, symbol).to_string());
        }
    }

    let history_index = history::load(root).ok();
    let prs: BTreeMap<u64, &HistoryPullRequest> = history_index
        .as_ref()
        .map(|history| {
            history
                .prs
                .iter()
                .map(|pr| (pr.number, pr))
                .collect::<BTreeMap<_, _>>()
        })
        .unwrap_or_default();

    let mut commits: Vec<WhyCommit> = Vec::new();
    let mut path_owners = Vec::new();
    let mut history_scope = "file";
    for path in &paths {
        let is_file = root.join(path).is_file();
        if !is_file {
            history_scope = "path";
        }
        let mut path_commits = git::why_history(root, path, limit, is_file)?;
        for commit in &mut path_commits {
            let (body, truncated) = truncate_body(commit.body.take());
            commit.body = body;
            commit.body_truncated = truncated;
            if let Some(number) = history::pr_number_from_subject(&commit.subject) {
                commit.pull_request = prs
                    .get(&number)
                    .map(|pr| WhyPullRequest {
                        number,
                        title: pr.title.clone(),
                        url: pr.url.clone(),
                        source: pr.source.clone(),
                    })
                    .or_else(|| {
                        Some(WhyPullRequest {
                            number,
                            title: None,
                            url: None,
                            source: "subject".to_string(),
                        })
                    });
            }
        }
        commits.extend(path_commits);
        path_owners.push(owners(root, path)?);
    }
    let mut notes = vec![
        "History is from git log for the resolved file or directory, not line-level blame.".to_string(),
        "Commit messages are evidence of intent; they do not prove a line's current purpose.".to_string(),
        "PR metadata comes from merge/squash commit subjects and, when present, the local history index. Review comments and issue bodies are not included.".to_string(),
    ];
    if history_index.is_none() {
        notes.push(
            "No local history index found; PR links are inferred from commit subjects only."
                .to_string(),
        );
    }
    let pr_count = commits
        .iter()
        .filter(|commit| commit.pull_request.is_some())
        .count();
    let owner_count = path_owners
        .iter()
        .map(|owner| owner.codeowners.len())
        .sum::<usize>();
    let summary = format!(
        "{}: {} commit(s) across {} path(s), {} linked PR(s), {} CODEOWNERS owner(s)",
        target,
        commits.len(),
        paths.len(),
        pr_count,
        owner_count
    );
    Ok(WhyResponse {
        target: target.to_string(),
        kind: kind.to_string(),
        paths: paths.into_iter().collect(),
        definitions,
        commits,
        owners: path_owners,
        summary,
        coverage: WhyCoverage {
            history_scope: history_scope.to_string(),
            commit_limit: limit,
            history_index_used: history_index.is_some(),
            notes,
        },
    })
}
