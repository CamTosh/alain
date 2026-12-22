//! Git plumbing. Alain shells out to the installed git for revision
//! resolution, file discovery and history; it never talks to a network.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use alain_core::{
    AuthorSummary, CommitView, EvidenceStrength, ResolvedRevision, RevisionSpec, WhyCommit,
};
use anyhow::{anyhow, bail, Context, Result};

pub fn run_git(repo: &Path, args: &[&str]) -> Result<Output> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .with_context(|| format!("failed to run git {}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        return Err(anyhow!(
            "git {} failed in {}: {}",
            args.join(" "),
            repo.display(),
            detail
        ));
    }
    Ok(output)
}

pub fn git_stdout(repo: &Path, args: &[&str]) -> Result<String> {
    let output = run_git(repo, args)?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end_matches(['\r', '\n'])
        .to_string())
}

fn try_git_stdout(repo: &Path, args: &[&str]) -> Option<String> {
    run_git(repo, args)
        .ok()
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .trim_end_matches(['\r', '\n'])
                .to_string()
        })
        .filter(|text| !text.is_empty())
}

pub fn find_root(path: &Path) -> Result<PathBuf> {
    let root = git_stdout(path, &["rev-parse", "--show-toplevel"])
        .with_context(|| format!("{} is not inside a git repository", path.display()))?;
    if root.is_empty() {
        bail!("git returned an empty repository root");
    }
    Ok(PathBuf::from(root))
}

pub fn current_head(repo: &Path) -> Result<String> {
    let head = git_stdout(repo, &["rev-parse", "--verify", "HEAD"])?;
    if head.is_empty() {
        bail!("repository has no commits");
    }
    Ok(head)
}

pub fn current_head_or_empty(repo: &Path) -> String {
    try_git_stdout(repo, &["rev-parse", "--verify", "HEAD"]).unwrap_or_default()
}

pub fn resolve_commit(repo: &Path, rev: &str) -> Result<String> {
    let commit = git_stdout(
        repo,
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?;
    if commit.is_empty() {
        bail!("revision `{rev}` did not resolve to a commit");
    }
    Ok(commit)
}

/// Every file git knows about in the working tree: tracked plus untracked,
/// minus ignored paths. Results are sorted so an index is reproducible.
pub fn list_files(repo: &Path) -> Result<Vec<String>> {
    let output = run_git(
        repo,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let mut files = BTreeSet::new();
    for bytes in output.stdout.split(|byte| *byte == 0) {
        if bytes.is_empty() {
            continue;
        }
        if let Ok(path) = std::str::from_utf8(bytes) {
            files.insert(path.to_string());
        }
    }
    Ok(files.into_iter().collect())
}

/// Keep the local cache out of git without touching the tracked `.gitignore`.
/// This matters for `HEAD..worktree` comparisons: cdiff snapshots untracked,
/// non-ignored files, and `.alain/` must never appear as a change.
pub fn ensure_local_exclude(repo: &Path, entry: &str) -> Result<bool> {
    let git_dir = git_stdout(repo, &["rev-parse", "--absolute-git-dir"])?;
    let path = PathBuf::from(git_dir).join("info").join("exclude");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let current = fs::read_to_string(&path).unwrap_or_default();
    if current.lines().any(|line| line.trim() == entry) {
        return Ok(false);
    }
    let mut next = current;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(entry);
    next.push('\n');
    fs::write(&path, next).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(true)
}

pub fn empty_tree(repo: &Path) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["hash-object", "-t", "tree", "--stdin"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .context("failed to run git hash-object for the empty tree")?;
    if !output.status.success() {
        bail!(
            "could not compute the empty tree: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let tree = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if tree.is_empty() {
        bail!("git hash-object returned an empty tree id");
    }
    Ok(tree)
}

pub fn default_branch(repo: &Path) -> String {
    if let Some(remote_head) = try_git_stdout(
        repo,
        &[
            "symbolic-ref",
            "--quiet",
            "--short",
            "refs/remotes/origin/HEAD",
        ],
    ) {
        return remote_head;
    }
    for candidate in ["main", "master", "trunk"] {
        if run_git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{candidate}^{{commit}}"),
            ],
        )
        .is_ok()
        {
            return candidate.to_string();
        }
    }
    "HEAD".to_string()
}

fn find_pr_head(repo: &Path, number: u32) -> Option<String> {
    let candidates = [
        format!("refs/pull/{number}/head"),
        format!("refs/remotes/origin/pr/{number}"),
        format!("refs/remotes/origin/pull/{number}/head"),
        format!("pull/{number}/head"),
    ];
    candidates.into_iter().find(|candidate| {
        run_git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{candidate}^{{commit}}"),
            ],
        )
        .is_ok()
    })
}

fn parent_or_empty_tree(repo: &Path, commit: &str) -> Result<String> {
    match try_git_stdout(repo, &["rev-parse", "--verify", &format!("{commit}^")]) {
        Some(parent) if !parent.is_empty() => Ok(parent),
        _ => empty_tree(repo),
    }
}

/// Resolve a selector to the pair of revisions handed to cdiff. This is also
/// where PR refs and date windows become ordinary git ranges.
pub fn resolve_revision(repo: &Path, spec: &RevisionSpec) -> Result<ResolvedRevision> {
    match spec {
        RevisionSpec::Worktree => {
            let _ = current_head(repo)
                .context("cannot diff the working tree before the first commit")?;
            Ok(ResolvedRevision {
                from: "HEAD".into(),
                to: "WORKTREE".into(),
                merge_base: false,
                label: "HEAD..worktree".into(),
                kind: "worktree".into(),
            })
        }
        RevisionSpec::Range {
            from,
            to,
            merge_base,
        } => {
            if from.trim().is_empty() || to.trim().is_empty() {
                bail!("both ends of a range are required");
            }
            let separator = if *merge_base { "..." } else { ".." };
            Ok(ResolvedRevision {
                from: from.clone(),
                to: to.clone(),
                merge_base: *merge_base,
                label: format!("{from}{separator}{to}"),
                kind: "range".into(),
            })
        }
        RevisionSpec::Single { rev } => {
            let commit = resolve_commit(repo, rev)?;
            let parent = parent_or_empty_tree(repo, &commit)?;
            Ok(ResolvedRevision {
                from: parent,
                to: commit.clone(),
                merge_base: false,
                label: format!("{rev} (single commit)"),
                kind: "single".into(),
            })
        }
        RevisionSpec::Branch { branch, base } => {
            let head = resolve_commit(repo, branch)?;
            let base_name = base.clone().unwrap_or_else(|| default_branch(repo));
            let base_commit = resolve_commit(repo, &base_name)
                .with_context(|| format!("failed to resolve base branch `{base_name}`"))?;
            Ok(ResolvedRevision {
                from: base_commit,
                to: head,
                merge_base: true,
                label: format!("{base_name}...{branch}"),
                kind: "branch".into(),
            })
        }
        RevisionSpec::Pr { number, base } => {
            let head_ref = find_pr_head(repo, *number).ok_or_else(|| {
                anyhow!(
                    "PR #{number} is not available as a local ref. Alain never fetches. Run \
                     `git fetch origin pull/{number}/head:refs/pull/{number}/head` and retry."
                )
            })?;
            let head = resolve_commit(repo, &head_ref)?;
            let base_name = base.clone().unwrap_or_else(|| default_branch(repo));
            let base_commit = resolve_commit(repo, &base_name)
                .with_context(|| format!("failed to resolve PR base branch `{base_name}`"))?;
            Ok(ResolvedRevision {
                from: base_commit,
                to: head,
                merge_base: true,
                label: format!("PR #{number}"),
                kind: "pr".into(),
            })
        }
        RevisionSpec::Dates { since, until } => {
            if since.is_none() && until.is_none() {
                bail!("a date window needs at least one of since or until");
            }
            let mut args: Vec<String> = vec!["rev-list".into(), "--reverse".into()];
            if let Some(since) = since {
                args.push(format!("--since={since}"));
            }
            if let Some(until) = until {
                args.push(format!("--until={until}"));
            }
            args.push("HEAD".into());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = git_stdout(repo, &arg_refs)?;
            let commits: Vec<&str> = output.lines().filter(|line| !line.is_empty()).collect();
            let Some(first) = commits.first() else {
                bail!("no commits fall in the selected date window");
            };
            let Some(last) = commits.last() else {
                bail!("no commits fall in the selected date window");
            };
            let from = parent_or_empty_tree(repo, first)?;
            let window = match (since, until) {
                (Some(since), Some(until)) => format!("{since}..{until}"),
                (Some(since), None) => format!("{since}..HEAD"),
                (None, Some(until)) => format!("..{until}"),
                (None, None) => unreachable!(),
            };
            Ok(ResolvedRevision {
                from,
                to: (*last).to_string(),
                merge_base: false,
                label: format!("date window {window} ({} commits)", commits.len()),
                kind: "dates".into(),
            })
        }
    }
}

/// Recent commits touching a path, newest first. Used by `explain`.
pub fn history_for_path(repo: &Path, path: &str, limit: usize) -> Result<Vec<CommitView>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let limit_arg = format!("-{limit}");
    let output = run_git(
        repo,
        &[
            "log",
            &limit_arg,
            "--format=%H%x1f%h%x1f%as%x1f%s",
            "--",
            path,
        ],
    )?;
    let mut commits = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut parts = line.split('\u{1f}');
        let (Some(oid), Some(short), Some(date), Some(subject)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        commits.push(CommitView {
            oid: oid.to_string(),
            short: short.to_string(),
            subject: subject.to_string(),
            date: date.to_string(),
        });
    }
    Ok(commits)
}

/// Recent commits touching one path, with author and message evidence.
pub fn why_history(repo: &Path, path: &str, limit: usize, follow: bool) -> Result<Vec<WhyCommit>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let count = format!("-n{limit}");
    let format = "%H%x1f%h%x1f%an%x1f%ae%x1f%as%x1f%s%x1f%b%x1e";
    let format_arg = format!("--format={format}");
    let mut args = vec!["log", count.as_str(), format_arg.as_str()];
    if follow {
        args.push("--follow");
    }
    args.push("--");
    args.push(path);
    let output = run_git(repo, &args)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut commits = Vec::new();
    for record in text.split('\u{1e}') {
        let record = record.trim_matches(['\n', '\r']);
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.split('\u{1f}').collect();
        if fields.len() < 7 {
            continue;
        }
        commits.push(WhyCommit {
            oid: fields[0].to_string(),
            short: fields[1].to_string(),
            author_name: fields[2].to_string(),
            author_email: fields[3].to_string(),
            date: fields[4].to_string(),
            subject: fields[5].to_string(),
            body: if fields[6].trim().is_empty() {
                None
            } else {
                Some(fields[6].trim().to_string())
            },
            body_truncated: false,
            path: path.to_string(),
            pull_request: None,
            evidence: EvidenceStrength::Confirmed,
        });
    }
    Ok(commits)
}

/// Commit authors for one path, most frequent first. This is historical
/// evidence, not a current team roster.
pub fn authors_for_path(repo: &Path, path: &str, follow: bool) -> Result<Vec<AuthorSummary>> {
    let mut args = vec!["log", "--no-merges", "--format=%an%x1f%ae%x1f%as"];
    if follow {
        args.push("--follow");
    }
    args.push("--");
    args.push(path);
    let output = run_git(repo, &args)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut by_email: std::collections::BTreeMap<String, AuthorSummary> =
        std::collections::BTreeMap::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\u{1f}').collect();
        if fields.len() < 3 {
            continue;
        }
        let email = fields[1].trim().to_ascii_lowercase();
        let entry = by_email
            .entry(email.clone())
            .or_insert_with(|| AuthorSummary {
                name: fields[0].trim().to_string(),
                email: email.clone(),
                commits: 0,
                last_date: String::new(),
                evidence: EvidenceStrength::Confirmed,
            });
        entry.commits += 1;
        if fields[2] > entry.last_date.as_str() {
            entry.last_date = fields[2].to_string();
            entry.name = fields[0].trim().to_string();
        }
    }
    let mut authors: Vec<AuthorSummary> = by_email.into_values().collect();
    authors.sort_by(|left, right| {
        right
            .commits
            .cmp(&left.commits)
            .then_with(|| right.last_date.cmp(&left.last_date))
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(authors)
}
