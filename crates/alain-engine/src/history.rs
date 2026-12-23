//! Full project history index.
//!
//! Default operation is local-only: every commit reachable from every local
//! ref (branches, remote branches, tags and PR refs) is indexed, down to the
//! root commits. `--fetch-prs` explicitly opts into GitHub CLI metadata and
//! fetches only PR head objects that are not already local.
//!
//! Semantic change detection remains on demand through cdiff; this index stores
//! commit metadata, changed files, refs and pull requests.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use alain_core::text::search_terms;
use alain_core::{
    HistoryCommit, HistoryCommitHit, HistoryDiscussion, HistoryFileChange, HistoryIndex,
    HistoryPullRequest, HistoryPullRequestHit, HistoryRef, HistorySearchResponse,
};
use anyhow::{bail, Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::config::{HISTORY_FILE, INDEX_DIR};
use crate::git;
use crate::progress::{ProgressEvent, ProgressSink};

const LOG_FORMAT: &str = "%x1e%H%x1f%P%x1f%an%x1f%ae%x1f%aI%x1f%cI%x1f%s%x1f%b%x1d";
const HISTORY_CHUNK_THRESHOLD: usize = 4_096;
const HISTORY_CHUNK_SIZE: usize = 1_000;
const HISTORY_FILE_MAGIC: [u8; 8] = *b"ALAINHST";
const HISTORY_FILE_FRAMING: u32 = 2;
/// Magic, framing version and the header byte length.
const HISTORY_PREFIX_LEN: u64 = 8 + 4 + 8;
/// Directory offset, directory length and the trailing magic.
const HISTORY_FOOTER_LEN: u64 = 8 + 8 + 8;

/// Small header kept at the front of `.alain/history.bin`. Commit bodies and
/// file lists live in individually addressable records after it.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryFileHeader {
    history_version: u32,
    root: String,
    head: String,
    built_unix_ms: u64,
    build_ms: u64,
    refs: Vec<HistoryRef>,
    warnings: Vec<String>,
}

/// Commit fields needed to answer `when`. File changes are stored separately
/// and are not read for a path query.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryCommitMetadata {
    oid: String,
    short: String,
    parents: Vec<String>,
    author_name: String,
    author_email: String,
    authored_at: String,
    committed_at: String,
    subject: String,
    body: String,
    refs: Vec<String>,
}

/// Borrowed metadata serializer with the same field order as
/// `HistoryCommitMetadata`, so saving does not clone commit metadata.
#[derive(Serialize)]
struct HistoryCommitMetadataRef<'a> {
    oid: &'a str,
    short: &'a str,
    parents: &'a [String],
    author_name: &'a str,
    author_email: &'a str,
    authored_at: &'a str,
    committed_at: &'a str,
    subject: &'a str,
    body: &'a str,
    refs: &'a [String],
}

impl HistoryCommitMetadata {
    fn with_files(self, files: Vec<HistoryFileChange>) -> HistoryCommit {
        HistoryCommit {
            oid: self.oid,
            short: self.short,
            parents: self.parents,
            author_name: self.author_name,
            author_email: self.author_email,
            authored_at: self.authored_at,
            committed_at: self.committed_at,
            subject: self.subject,
            body: self.body,
            files,
            refs: self.refs,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryCommitLocation {
    offset: u64,
    len: u64,
}

/// Full commit-directory entry used by whole-history loads. Path queries use
/// `commit_locations` instead and never decode this list.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryCommitRecordRef {
    oid: String,
    files_offset: u64,
    files_len: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryPullRequestRecordRef {
    number: u64,
    offset: u64,
    len: u64,
}

/// An addressable path record: every commit index that touched the path (as
/// the new or old path) plus the paths it was renamed from.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryPathRecord {
    commits: Vec<u32>,
    old_paths: Vec<String>,
}

/// Sorted path lookup entry pointing at one addressable path record.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryPathDirectoryEntry {
    path: String,
    offset: u64,
    len: u64,
}

/// The compact directory written at the end of the history file. Readers use
/// it to find candidate commits and PRs without decoding unrelated records.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct HistoryFileDirectory {
    commit_locations: Vec<HistoryCommitLocation>,
    paths: Vec<HistoryPathDirectoryEntry>,
    prs: Vec<HistoryPullRequestRecordRef>,
    commit_directory_offset: u64,
    commit_directory_len: u64,
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn short_oid(oid: &str) -> String {
    oid.chars().take(10).collect()
}

fn ref_kind(name: &str) -> Option<&'static str> {
    if name.starts_with("refs/heads/") {
        Some("branch")
    } else if name.starts_with("refs/remotes/") {
        Some("remote")
    } else if name.starts_with("refs/tags/") {
        Some("tag")
    } else if name.starts_with("refs/pull/") {
        Some("pull")
    } else {
        None
    }
}

fn list_refs(root: &Path) -> Result<Vec<HistoryRef>> {
    let output = git::run_git(
        root,
        &[
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(objecttype)%00%(*objecttype)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
            "refs/pull",
        ],
    )?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut refs = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\0');
        let (Some(name), Some(object), Some(peeled), Some(object_type), Some(peeled_type)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        if name.ends_with("/HEAD") {
            continue;
        }
        let Some(kind) = ref_kind(name) else {
            continue;
        };
        let oid = if object_type == "commit" {
            object
        } else if object_type == "tag" && peeled_type == "commit" {
            peeled
        } else {
            continue;
        };
        if oid.is_empty() {
            continue;
        }
        refs.push(HistoryRef {
            name: name.to_string(),
            oid: oid.to_string(),
            kind: kind.to_string(),
        });
    }
    Ok(refs)
}

fn pr_number_from_ref(name: &str) -> Option<u64> {
    for prefix in [
        "refs/pull/",
        "refs/remotes/origin/pr/",
        "refs/remotes/origin/pull/",
    ] {
        if let Some(rest) = name.strip_prefix(prefix) {
            let digits = rest.split('/').next()?;
            if prefix == "refs/pull/" && !rest.contains("/head") {
                return None;
            }
            if prefix == "refs/remotes/origin/pull/" && !rest.contains("/head") {
                return None;
            }
            return digits.parse().ok();
        }
    }
    None
}

fn local_prs(refs: &[HistoryRef]) -> Vec<HistoryPullRequest> {
    let mut by_number: BTreeMap<u64, HistoryPullRequest> = BTreeMap::new();
    for reference in refs {
        if !matches!(reference.kind.as_str(), "pull" | "remote") {
            continue;
        }
        let Some(number) = pr_number_from_ref(&reference.name) else {
            continue;
        };
        by_number
            .entry(number)
            .or_insert_with(|| HistoryPullRequest::from_local_ref(number, reference.oid.clone()));
    }
    by_number.into_values().collect()
}

fn parse_squash_subject(subject: &str) -> Option<(String, u64)> {
    let subject = subject.trim_end();
    if !subject.ends_with(')') {
        return None;
    }
    let open = subject.rfind(" (#")?;
    let number = &subject[open + 3..subject.len() - 1];
    if number.is_empty() || !number.chars().all(|character| character.is_ascii_digit()) {
        return None;
    }
    let title = subject[..open].trim();
    if title.is_empty() {
        return None;
    }
    Some((title.to_string(), number.parse().ok()?))
}

/// Extract the pull-request number from a merge or squash commit subject.
pub(crate) fn pr_number_from_subject(subject: &str) -> Option<u64> {
    if let Some(rest) = subject.strip_prefix("Merge pull request #") {
        let digits: String = rest
            .chars()
            .take_while(|character| character.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            return digits.parse().ok();
        }
    }
    parse_squash_subject(subject).map(|(_, number)| number)
}

fn infer_pr_from_commit(
    commit: &HistoryCommit,
    slug: Option<&str>,
) -> Option<(u8, HistoryPullRequest)> {
    if let Some(rest) = commit.subject.strip_prefix("Merge pull request #") {
        let digits: String = rest
            .chars()
            .take_while(|character| character.is_ascii_digit())
            .collect();
        if !digits.is_empty() {
            let number = digits.parse::<u64>().ok()?;
            let after = &rest[digits.len()..];
            let head_ref = after
                .strip_prefix(" from ")
                .map(str::trim)
                .filter(|head| !head.is_empty())
                .map(|head| {
                    head.split_once('/')
                        .map(|(_, branch)| branch)
                        .unwrap_or(head)
                        .to_string()
                });
            let title = commit
                .body
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .map(str::to_string);
            return Some((
                2,
                HistoryPullRequest {
                    number,
                    title,
                    state: Some("merged".to_string()),
                    author: None,
                    base_ref: None,
                    head_ref,
                    base_oid: commit.parents.first().cloned(),
                    head_oid: commit.parents.get(1).cloned(),
                    url: slug.map(|slug| format!("https://github.com/{slug}/pull/{number}")),
                    created_at: None,
                    updated_at: Some(commit.committed_at.clone()),
                    merged_at: Some(commit.committed_at.clone()),
                    body: None,
                    discussions: Vec::new(),
                    discussions_truncated: false,
                    source: "inferred-merge".to_string(),
                },
            ));
        }
    }
    if commit.parents.len() == 1 {
        if let Some((title, number)) = parse_squash_subject(&commit.subject) {
            return Some((
                1,
                HistoryPullRequest {
                    number,
                    title: Some(title),
                    state: Some("merged".to_string()),
                    author: Some(commit.author_name.clone()),
                    base_ref: None,
                    head_ref: None,
                    base_oid: commit.parents.first().cloned(),
                    head_oid: None,
                    url: slug.map(|slug| format!("https://github.com/{slug}/pull/{number}")),
                    created_at: None,
                    updated_at: Some(commit.committed_at.clone()),
                    merged_at: Some(commit.committed_at.clone()),
                    body: if commit.body.trim().is_empty() {
                        None
                    } else {
                        Some(commit.body.clone())
                    },
                    discussions: Vec::new(),
                    discussions_truncated: false,
                    source: "inferred-squash".to_string(),
                },
            ));
        }
    }
    None
}

fn infer_prs(commits: &[HistoryCommit], slug: Option<&str>) -> BTreeMap<u64, HistoryPullRequest> {
    let mut by_number: BTreeMap<u64, (u8, HistoryPullRequest)> = BTreeMap::new();
    for commit in commits {
        let Some((confidence, pr)) = infer_pr_from_commit(commit, slug) else {
            continue;
        };
        let replace = by_number
            .get(&pr.number)
            .map(|(existing, _)| confidence >= *existing)
            .unwrap_or(true);
        if replace {
            by_number.insert(pr.number, (confidence, pr));
        }
    }
    by_number
        .into_iter()
        .map(|(number, (_, pr))| (number, pr))
        .collect()
}

fn github_slug(root: &Path) -> Option<String> {
    let url = git::git_stdout(root, &["remote", "get-url", "origin"]).ok()?;
    let url = url.trim();
    let path = if let Some(rest) = url.strip_prefix("git@github.com:") {
        rest
    } else if let Some(rest) = url.strip_prefix("ssh://git@github.com/") {
        rest
    } else if let Some(rest) = url.strip_prefix("https://github.com/") {
        rest
    } else if let Some(rest) = url.strip_prefix("http://github.com/") {
        rest
    } else if let Some(rest) = url.strip_prefix("git://github.com/") {
        rest
    } else {
        return None;
    };
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = path.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// Check many object ids in one `git cat-file --batch-check` process.
fn missing_objects(root: &Path, oids: &[String]) -> Result<std::collections::BTreeSet<String>> {
    let unique: std::collections::BTreeSet<&str> = oids.iter().map(String::as_str).collect();
    if unique.is_empty() {
        return Ok(std::collections::BTreeSet::new());
    }
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "--batch-check"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to start git cat-file --batch-check")?;
    if let Some(mut stdin) = child.stdin.take() {
        for oid in &unique {
            writeln!(stdin, "{oid}")?;
        }
    }
    let output = child
        .wait_with_output()
        .context("failed to finish git cat-file --batch-check")?;
    if !output.status.success() {
        bail!(
            "git cat-file --batch-check failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let mut missing = std::collections::BTreeSet::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut fields = line.split_whitespace();
        let (Some(oid), Some(kind)) = (fields.next(), fields.next()) else {
            continue;
        };
        if kind != "commit" {
            missing.insert(oid.to_string());
        }
    }
    Ok(missing)
}

fn gh(root: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("gh")
        .current_dir(root)
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .output()
        .with_context(|| format!("failed to run gh {}", args.join(" ")))?;
    if !output.status.success() {
        bail!(
            "gh {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

fn github_prs(root: &Path) -> Result<Vec<HistoryPullRequest>> {
    let slug = if let Some(slug) = github_slug(root) {
        slug
    } else {
        let slug = gh(
            root,
            &[
                "repo",
                "view",
                "--json",
                "nameWithOwner",
                "-q",
                ".nameWithOwner",
            ],
        )?;
        String::from_utf8_lossy(&slug).trim().to_string()
    };
    if slug.is_empty() {
        bail!(
            "gh could not determine the GitHub repository for {}",
            root.display()
        );
    }
    let path = format!("repos/{slug}/pulls?state=all&per_page=100");
    let output = gh(root, &["api", "--paginate", "--slurp", &path])?;
    let pages: serde_json::Value = serde_json::from_slice(&output)
        .with_context(|| format!("failed to parse GitHub pull-request list for {slug}"))?;
    let mut prs = Vec::new();
    let pages = pages.as_array().cloned().unwrap_or_default();
    for page in pages {
        let Some(items) = page.as_array() else {
            continue;
        };
        for item in items {
            let Some(number) = item.get("number").and_then(serde_json::Value::as_u64) else {
                continue;
            };
            let text = |key: &str| {
                item.get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            };
            let nested = |parent: &str, key: &str| {
                item.get(parent)
                    .and_then(|value| value.get(key))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            };
            let merged_at = text("merged_at");
            // The REST API reports merged PRs as "closed" with a merged_at
            // timestamp; normalize to the GitHub CLI's "merged" vocabulary.
            let state = if merged_at.is_some() {
                Some("merged".to_string())
            } else {
                text("state")
            };
            prs.push(HistoryPullRequest {
                number,
                title: text("title"),
                state,
                author: nested("user", "login"),
                base_ref: nested("base", "ref"),
                head_ref: nested("head", "ref"),
                base_oid: nested("base", "sha"),
                head_oid: nested("head", "sha"),
                url: text("html_url"),
                created_at: text("created_at"),
                updated_at: text("updated_at"),
                merged_at,
                body: text("body"),
                discussions: Vec::new(),
                discussions_truncated: false,
                source: "github".to_string(),
            });
        }
    }
    Ok(prs)
}

const DISCUSSION_LIMIT: usize = 20;
const DISCUSSION_BODY_LIMIT: usize = 2000;

fn truncated_discussion_body(body: &str) -> (String, bool) {
    let mut chars = body.chars();
    let text: String = chars.by_ref().take(DISCUSSION_BODY_LIMIT).collect();
    (text, chars.next().is_some())
}

fn pr_number_from_url(url: &str) -> Option<u64> {
    url.rsplit('/').next()?.parse().ok()
}

fn parse_discussions(
    pages: &serde_json::Value,
    kind: &str,
    known_prs: &BTreeSet<u64>,
    url_key: &str,
    by_pr: &mut BTreeMap<u64, Vec<HistoryDiscussion>>,
) -> usize {
    let mut count = 0;
    let Some(pages) = pages.as_array() else {
        return 0;
    };
    for page in pages {
        let Some(items) = page.as_array() else {
            continue;
        };
        for item in items {
            let Some(number) = item
                .get(url_key)
                .and_then(serde_json::Value::as_str)
                .and_then(pr_number_from_url)
            else {
                continue;
            };
            if !known_prs.contains(&number) {
                continue;
            }
            let text = |key: &str| {
                item.get(key)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            };
            let nested = |parent: &str, key: &str| {
                item.get(parent)
                    .and_then(|value| value.get(key))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            };
            let body = text("body").unwrap_or_default();
            if body.trim().is_empty() {
                continue;
            }
            let (body, body_truncated) = truncated_discussion_body(&body);
            by_pr.entry(number).or_default().push(HistoryDiscussion {
                kind: kind.to_string(),
                author: nested("user", "login"),
                body,
                body_truncated,
                path: text("path"),
                line: item
                    .get("line")
                    .and_then(serde_json::Value::as_u64)
                    .or_else(|| {
                        item.get("original_line")
                            .and_then(serde_json::Value::as_u64)
                    })
                    .map(|line| line as u32),
                created_at: text("created_at"),
                url: text("html_url"),
                evidence: alain_core::EvidenceStrength::Confirmed,
            });
            count += 1;
        }
    }
    count
}

/// Fetch review and conversation comments for the known pull requests.
fn github_discussions(
    root: &Path,
    known_prs: &BTreeSet<u64>,
) -> Result<BTreeMap<u64, (Vec<HistoryDiscussion>, bool)>> {
    if known_prs.is_empty() {
        return Ok(BTreeMap::new());
    }
    let slug = if let Some(slug) = github_slug(root) {
        slug
    } else {
        let slug = gh(
            root,
            &[
                "repo",
                "view",
                "--json",
                "nameWithOwner",
                "-q",
                ".nameWithOwner",
            ],
        )?;
        String::from_utf8_lossy(&slug).trim().to_string()
    };
    let review_path = format!("repos/{slug}/pulls/comments?per_page=100");
    let conversation_path = format!("repos/{slug}/issues/comments?per_page=100");
    let review: serde_json::Value =
        serde_json::from_slice(&gh(root, &["api", "--paginate", "--slurp", &review_path])?)
            .with_context(|| format!("failed to parse review comments for {slug}"))?;
    let conversation: serde_json::Value = serde_json::from_slice(&gh(
        root,
        &["api", "--paginate", "--slurp", &conversation_path],
    )?)
    .with_context(|| format!("failed to parse PR conversation comments for {slug}"))?;
    let mut by_pr: BTreeMap<u64, Vec<HistoryDiscussion>> = BTreeMap::new();
    parse_discussions(&review, "review", known_prs, "pull_request_url", &mut by_pr);
    parse_discussions(
        &conversation,
        "conversation",
        known_prs,
        "issue_url",
        &mut by_pr,
    );
    let mut bounded = BTreeMap::new();
    for (number, mut comments) in by_pr {
        comments.sort_by(|left, right| left.created_at.cmp(&right.created_at));
        let truncated = comments.len() > DISCUSSION_LIMIT;
        comments.truncate(DISCUSSION_LIMIT);
        bounded.insert(number, (comments, truncated));
    }
    Ok(bounded)
}

fn fetch_missing_pr_objects(
    root: &Path,
    prs: &[HistoryPullRequest],
    warnings: &mut Vec<String>,
) -> std::collections::BTreeSet<String> {
    let mut all_oids = Vec::new();
    let mut head_oids = Vec::new();
    for pr in prs {
        if let Some(head) = &pr.head_oid {
            all_oids.push(head.clone());
            head_oids.push(head.clone());
        }
        if let Some(base) = &pr.base_oid {
            all_oids.push(base.clone());
        }
    }
    let mut missing = missing_objects(root, &all_oids).unwrap_or_else(|error| {
        warnings.push(format!("could not check PR objects: {error:#}"));
        std::collections::BTreeSet::new()
    });
    for pr in prs {
        if let Some(head) = &pr.head_oid {
            if missing.contains(head) {
                let refspec = format!("pull/{}/head", pr.number);
                match git::run_git(root, &["fetch", "origin", &refspec]) {
                    Ok(_) => {
                        missing.remove(head);
                    }
                    Err(error) => warnings.push(format!(
                        "PR #{} head {} could not be fetched: {error:#}",
                        pr.number, head
                    )),
                }
            }
        }
        if let Some(base) = &pr.base_oid {
            if missing.contains(base) {
                if let Some(base_ref) = &pr.base_ref {
                    match git::run_git(root, &["fetch", "origin", base_ref]) {
                        Ok(_) => {
                            missing.remove(base);
                        }
                        Err(error) => warnings.push(format!(
                            "PR #{} base {} could not be fetched: {error:#}",
                            pr.number, base
                        )),
                    }
                }
            }
        }
    }
    let mut remaining = missing_objects(root, &head_oids).unwrap_or_else(|error| {
        warnings.push(format!("could not re-check PR heads: {error:#}"));
        head_oids.iter().cloned().collect()
    });
    remaining.retain(|oid| head_oids.contains(oid));
    remaining
}

fn merge_pr(local: Option<HistoryPullRequest>, github: HistoryPullRequest) -> HistoryPullRequest {
    let Some(local) = local else {
        return github;
    };
    HistoryPullRequest {
        title: github.title.or(local.title),
        state: github.state.or(local.state),
        author: github.author.or(local.author),
        base_ref: github.base_ref.or(local.base_ref),
        head_ref: github.head_ref.or(local.head_ref),
        base_oid: github.base_oid.or(local.base_oid),
        head_oid: github.head_oid.or(local.head_oid),
        url: github.url.or(local.url),
        created_at: github.created_at.or(local.created_at),
        updated_at: github.updated_at.or(local.updated_at),
        merged_at: github.merged_at.or(local.merged_at),
        body: github.body.or(local.body),
        discussions: if github.discussions.is_empty() {
            local.discussions
        } else {
            github.discussions
        },
        discussions_truncated: github.discussions_truncated || local.discussions_truncated,
        source: github.source,
        number: github.number,
    }
}

fn parse_record(record: &str, warnings: &mut Vec<String>) -> Option<HistoryCommit> {
    if record.trim().is_empty() {
        return None;
    }
    let end = record.find('\x1d')?;
    let header = &record[..end];
    let rest = &record[end + 1..];
    let mut fields = header.splitn(8, '\x1f');
    let (
        Some(oid),
        Some(parents),
        Some(author_name),
        Some(author_email),
        Some(authored_at),
        Some(committed_at),
        Some(subject),
        Some(body),
    ) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    )
    else {
        warnings.push("skipped a commit with a malformed history record".to_string());
        return None;
    };
    let parents: Vec<String> = parents.split_whitespace().map(str::to_string).collect();
    let mut files = Vec::new();
    for line in rest.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, '\t');
        let (Some(status), Some(first), third) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if let Some(new_path) = third {
            files.push(HistoryFileChange {
                status: status.to_string(),
                path: new_path.to_string(),
                old_path: Some(first.to_string()),
            });
        } else {
            files.push(HistoryFileChange {
                status: status.to_string(),
                path: first.to_string(),
                old_path: None,
            });
        }
    }
    Some(HistoryCommit {
        oid: oid.to_string(),
        short: short_oid(oid),
        parents,
        author_name: author_name.to_string(),
        author_email: author_email.to_string(),
        authored_at: authored_at.to_string(),
        committed_at: committed_at.to_string(),
        subject: subject.to_string(),
        body: body.trim_end().to_string(),
        files,
        refs: Vec::new(),
    })
}

fn parse_log(output: &[u8], warnings: &mut Vec<String>) -> Vec<HistoryCommit> {
    let text = String::from_utf8_lossy(output);
    text.split('\x1e')
        .filter_map(|record| parse_record(record, warnings))
        .collect()
}

/// Stream `git log` record by record so the CLI can show commit progress and a
/// live ETA. The log format starts every record with RS (0x1e), so `read_until`
/// gives us one complete commit at a time without buffering the whole history.
fn read_log_streaming(
    root: &Path,
    args: &[&str],
    total: usize,
    progress: &dyn ProgressSink,
    warnings: &mut Vec<String>,
) -> Result<Vec<HistoryCommit>> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to run git log")?;
    let stdout = child
        .stdout
        .take()
        .context("git log did not expose stdout")?;
    let stderr = child
        .stderr
        .take()
        .context("git log did not expose stderr")?;
    let stderr_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut stderr = stderr;
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let mut reader = BufReader::new(stdout);
    let mut record = Vec::new();
    let mut commits = Vec::new();
    let mut done = 0usize;
    let report_every = (total / 100).max(1);
    loop {
        record.clear();
        let read = reader.read_until(0x1e, &mut record)?;
        if read == 0 {
            break;
        }
        if record.last() == Some(&0x1e) {
            record.pop();
        }
        if record.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(&record);
        if let Some(commit) = parse_record(&text, warnings) {
            commits.push(commit);
            done += 1;
            if done == total || done % report_every == 0 {
                progress.emit(ProgressEvent::CommitsProcessed { done, total });
            }
        }
    }
    let status = child.wait().context("failed to finish git log")?;
    let stderr = stderr_reader.join().unwrap_or_default();
    if !status.success() {
        bail!(
            "git log failed: {}",
            String::from_utf8_lossy(&stderr).trim()
        );
    }
    Ok(commits)
}

fn read_log_chunk(
    root: &Path,
    base_args: &[&str],
    oids: &[String],
    warnings: &mut Vec<String>,
) -> Result<Vec<HistoryCommit>> {
    if oids.is_empty() {
        return Ok(Vec::new());
    }
    let mut args: Vec<&str> = base_args.to_vec();
    args.push("--no-walk=unsorted");
    args.push("--stdin");
    let mut child = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("failed to run chunked git log")?;
    let mut stdin = child
        .stdin
        .take()
        .context("chunked git log did not expose stdin")?;
    let mut input = oids.join("\n");
    input.push('\n');
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
        let _ = stdin.flush();
    });
    let output = child
        .wait_with_output()
        .context("failed to finish chunked git log")?;
    let _ = writer.join();
    if !output.status.success() {
        bail!(
            "git log chunk failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(parse_log(&output.stdout, warnings))
}

fn load_commits_chunked(
    root: &Path,
    base_args: &[&str],
    oids: &[String],
    chunk_size: usize,
    total: usize,
    progress: Option<&dyn ProgressSink>,
    warnings: &mut Vec<String>,
) -> Result<Vec<HistoryCommit>> {
    let done = AtomicUsize::new(0);
    // Use a dedicated pool: chunk workers block on git subprocesses, so using
    // the global Rayon pool would starve the tree reference scan that overlaps
    // this history build.
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(rayon::current_num_threads())
        .build()
        .context("failed to build history worker pool")?;
    let results: Vec<Result<(Vec<HistoryCommit>, Vec<String>)>> = pool.install(|| {
        oids.par_chunks(chunk_size)
            .map(|chunk| {
                let mut local_warnings = Vec::new();
                let commits = read_log_chunk(root, base_args, chunk, &mut local_warnings)?;
                if let Some(progress) = progress {
                    let completed =
                        done.fetch_add(commits.len(), Ordering::Relaxed) + commits.len();
                    progress.emit(ProgressEvent::CommitsProcessed {
                        done: completed,
                        total,
                    });
                }
                Ok((commits, local_warnings))
            })
            .collect()
    });
    let mut commits = Vec::new();
    for result in results {
        let (chunk, mut local_warnings) = result?;
        commits.extend(chunk);
        warnings.append(&mut local_warnings);
    }
    Ok(commits)
}

fn attach_refs(commits: &mut [HistoryCommit], refs: &[HistoryRef]) {
    let by_oid: BTreeMap<String, usize> = commits
        .iter()
        .enumerate()
        .map(|(index, commit)| (commit.oid.clone(), index))
        .collect();
    for reference in refs {
        if let Some(index) = by_oid.get(&reference.oid) {
            commits[*index].refs.push(reference.name.clone());
        }
    }
}

/// Build and persist the complete history index with optional progress events.
pub fn build_with_progress(
    root: &Path,
    fetch_prs: bool,
    progress: Option<&dyn ProgressSink>,
) -> Result<HistoryIndex> {
    let started = Instant::now();
    let head = git::current_head(root)?;
    let refs = list_refs(root)?;
    if let Some(progress) = progress {
        progress.emit(ProgressEvent::HistoryRefs { count: refs.len() });
    }
    let local = local_prs(&refs);
    let mut warnings = Vec::new();

    let mut pr_map: BTreeMap<u64, HistoryPullRequest> =
        local.into_iter().map(|pr| (pr.number, pr)).collect();
    let mut extra_heads: Vec<String> = Vec::new();

    if fetch_prs {
        if let Some(progress) = progress {
            progress.emit(ProgressEvent::PullRequestsFinding);
        }
        let mut github = github_prs(root)?;
        let known_prs: BTreeSet<u64> = github.iter().map(|pr| pr.number).collect();
        let mut discussions = github_discussions(root, &known_prs)?;
        for pr in &mut github {
            if let Some((comments, truncated)) = discussions.remove(&pr.number) {
                pr.discussions = comments;
                pr.discussions_truncated = truncated;
            }
        }
        let remaining_missing = fetch_missing_pr_objects(root, &github, &mut warnings);
        for pr in github {
            if let Some(head) = &pr.head_oid {
                if !remaining_missing.contains(head) {
                    extra_heads.push(head.clone());
                }
            }
            let merged = merge_pr(pr_map.remove(&pr.number), pr);
            pr_map.insert(merged.number, merged);
        }
        if let Some(progress) = progress {
            progress.emit(ProgressEvent::PullRequestsFound {
                count: pr_map.len(),
            });
        }
    }

    let format_arg = format!("--format={LOG_FORMAT}");
    let mut roots: Vec<&str> = refs
        .iter()
        .map(|reference| reference.oid.as_str())
        .chain(extra_heads.iter().map(String::as_str))
        .collect();
    roots.push(head.as_str());

    if let Some(progress) = progress {
        progress.emit(ProgressEvent::CommitsCounting);
    }
    let mut rev_args: Vec<&str> = vec!["rev-list", "--date-order"];
    rev_args.extend(roots.iter().copied());
    let rev_output = git::run_git(root, &rev_args)?;
    let oids: Vec<String> = String::from_utf8_lossy(&rev_output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    let total = oids.len();
    if let Some(progress) = progress {
        progress.emit(ProgressEvent::CommitsFound { count: total });
    }

    let base_args: Vec<&str> = vec![
        "-c",
        "core.quotePath=false",
        "log",
        "--date-order",
        "--no-color",
        &format_arg,
        "--name-status",
        "-M",
        "--diff-merges=first-parent",
        "--root",
    ];
    if git::run_git(root, &["rev-parse", "--is-shallow-repository"])
        .map(|output| String::from_utf8_lossy(&output.stdout).trim() == "true")
        .unwrap_or(false)
    {
        warnings.push(
            "repository is shallow; history before the shallow boundary is unavailable".to_string(),
        );
    }
    let mut commits = if total >= HISTORY_CHUNK_THRESHOLD {
        load_commits_chunked(
            root,
            &base_args,
            &oids,
            HISTORY_CHUNK_SIZE,
            total,
            progress,
            &mut warnings,
        )?
    } else if let Some(progress) = progress {
        let mut args = base_args.clone();
        args.extend(roots.iter().copied());
        read_log_streaming(root, &args, total, progress, &mut warnings)?
    } else {
        let mut args = base_args;
        args.extend(roots.iter().copied());
        let output = git::run_git(root, &args)?;
        parse_log(&output.stdout, &mut warnings)
    };
    // `rev-list --date-order` and `log --date-order` are newest-first; restore the
    // oldest-first index order that the rest of the API expects.
    commits.reverse();
    attach_refs(&mut commits, &refs);

    if !fetch_prs {
        let slug = github_slug(root);
        for (number, pr) in infer_prs(&commits, slug.as_deref()) {
            let merged = merge_pr(pr_map.remove(&number), pr);
            pr_map.insert(merged.number, merged);
        }
        if let Some(progress) = progress {
            progress.emit(ProgressEvent::PullRequestsFound {
                count: pr_map.len(),
            });
        }
    }

    let mut prs: Vec<HistoryPullRequest> = pr_map.into_values().collect();
    prs.sort_by_key(|pr| pr.number);

    let index = HistoryIndex {
        version: alain_core::HISTORY_VERSION,
        root: root.to_string_lossy().to_string(),
        head,
        built_unix_ms: unix_ms(),
        build_ms: started.elapsed().as_millis() as u64,
        commits,
        refs,
        prs,
        warnings,
    };
    save(root, &index)?;
    Ok(index)
}

pub fn load(root: &Path) -> Result<HistoryIndex> {
    let mut reader = match HistoryReader::open(root) {
        Ok(reader) => reader,
        Err(reader_error) => match load_legacy_bincode(root)? {
            Some(index) => return Ok(index),
            None => return Err(reader_error),
        },
    };
    let header = reader.header.clone();
    let commits = reader.load_all_commits()?;
    let prs = reader.load_all_prs()?;
    Ok(HistoryIndex {
        version: header.history_version,
        root: header.root,
        head: header.head,
        built_unix_ms: header.built_unix_ms,
        build_ms: header.build_ms,
        commits,
        refs: header.refs,
        prs,
        warnings: header.warnings,
    })
}

/// Load a `HistoryIndex` written directly with bincode by older code or a test.
/// Only the current history version is accepted here; an actual older version
/// still gets the rebuild instruction instead of being treated as current.
fn load_legacy_bincode(root: &Path) -> Result<Option<HistoryIndex>> {
    let path = root.join(HISTORY_FILE);
    let Ok(bytes) = fs::read(&path) else {
        return Ok(None);
    };
    let Ok(index) = bincode::deserialize::<HistoryIndex>(&bytes) else {
        return Ok(None);
    };
    if index.version != alain_core::HISTORY_VERSION {
        bail!(
            "history format {} is not supported by this version (expected {}); run `alain history index`",
            index.version,
            alain_core::HISTORY_VERSION
        );
    }
    Ok(Some(index))
}

pub(crate) fn open_reader(root: &Path) -> Result<HistoryReader> {
    HistoryReader::open(root)
}

fn push_path_commit(
    path_records: &mut HashMap<String, HistoryPathRecord>,
    path: &str,
    commit: u32,
) {
    let record = path_records
        .entry(path.to_string())
        .or_insert_with(|| HistoryPathRecord {
            commits: Vec::new(),
            old_paths: Vec::new(),
        });
    if record.commits.last().copied() != Some(commit) {
        record.commits.push(commit);
    }
}

fn build_history_path_records(
    commits: &[HistoryCommit],
) -> Result<Vec<(String, HistoryPathRecord)>> {
    let mut path_records: HashMap<String, HistoryPathRecord> = HashMap::new();
    for (position, commit) in commits.iter().enumerate() {
        let position = u32::try_from(position)
            .context("history has more commits than the path index can address")?;
        for file in &commit.files {
            push_path_commit(&mut path_records, &file.path, position);
            if let Some(old_path) = &file.old_path {
                push_path_commit(&mut path_records, old_path, position);
                let record = path_records
                    .get_mut(&file.path)
                    .expect("the changed path was just inserted");
                if !record.old_paths.contains(old_path) {
                    record.old_paths.push(old_path.clone());
                }
            }
        }
    }
    let mut records: Vec<(String, HistoryPathRecord)> = path_records.into_iter().collect();
    records.sort_by(|left, right| left.0.cmp(&right.0));
    for (_, record) in &mut records {
        record.old_paths.sort();
    }
    Ok(records)
}

pub fn save(root: &Path, index: &HistoryIndex) -> Result<()> {
    let dir = root.join(INDEX_DIR);
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let final_path = root.join(HISTORY_FILE);
    let temp_path = dir.join("history.bin.tmp");
    let path_records = build_history_path_records(&index.commits)?;
    {
        let file = fs::File::create(&temp_path)
            .with_context(|| format!("failed to create {}", temp_path.display()))?;
        let mut writer = BufWriter::new(file);
        let serialize_error = |error: bincode::Error| {
            anyhow::anyhow!(error).context(format!(
                "failed to serialize history to {}",
                temp_path.display()
            ))
        };
        writer.write_all(&HISTORY_FILE_MAGIC)?;
        writer.write_all(&HISTORY_FILE_FRAMING.to_le_bytes())?;
        let header = HistoryFileHeader {
            history_version: index.version,
            root: index.root.clone(),
            head: index.head.clone(),
            built_unix_ms: index.built_unix_ms,
            build_ms: index.build_ms,
            refs: index.refs.clone(),
            warnings: index.warnings.clone(),
        };
        let header_bytes = bincode::serialize(&header).map_err(serialize_error)?;
        writer.write_all(&(header_bytes.len() as u64).to_le_bytes())?;
        writer.write_all(&header_bytes)?;
        let mut position = HISTORY_PREFIX_LEN + header_bytes.len() as u64;
        let mut commit_locations = Vec::with_capacity(index.commits.len());
        let mut commit_refs = Vec::with_capacity(index.commits.len());
        for commit in &index.commits {
            let metadata = HistoryCommitMetadataRef {
                oid: &commit.oid,
                short: &commit.short,
                parents: &commit.parents,
                author_name: &commit.author_name,
                author_email: &commit.author_email,
                authored_at: &commit.authored_at,
                committed_at: &commit.committed_at,
                subject: &commit.subject,
                body: &commit.body,
                refs: &commit.refs,
            };
            let metadata_bytes = bincode::serialize(&metadata).map_err(serialize_error)?;
            let metadata_len = metadata_bytes.len() as u64;
            writer.write_all(&metadata_bytes)?;
            commit_locations.push(HistoryCommitLocation {
                offset: position,
                len: metadata_len,
            });
            position += metadata_len;
            let files_bytes = bincode::serialize(&commit.files).map_err(serialize_error)?;
            let files_len = files_bytes.len() as u64;
            writer.write_all(&files_bytes)?;
            commit_refs.push(HistoryCommitRecordRef {
                oid: commit.oid.clone(),
                files_offset: position,
                files_len,
            });
            position += files_len;
        }
        let mut pr_refs = Vec::with_capacity(index.prs.len());
        for pr in &index.prs {
            let bytes = bincode::serialize(pr).map_err(serialize_error)?;
            let len = bytes.len() as u64;
            writer.write_all(&bytes)?;
            pr_refs.push(HistoryPullRequestRecordRef {
                number: pr.number,
                offset: position,
                len,
            });
            position += len;
        }
        let mut path_directory = Vec::with_capacity(path_records.len());
        for (path, record) in &path_records {
            let bytes = bincode::serialize(record).map_err(serialize_error)?;
            let len = bytes.len() as u64;
            writer.write_all(&bytes)?;
            path_directory.push(HistoryPathDirectoryEntry {
                path: path.clone(),
                offset: position,
                len,
            });
            position += len;
        }
        let commit_directory_bytes = bincode::serialize(&commit_refs).map_err(serialize_error)?;
        let commit_directory_offset = position;
        let commit_directory_len = commit_directory_bytes.len() as u64;
        writer.write_all(&commit_directory_bytes)?;
        position += commit_directory_len;
        let directory = HistoryFileDirectory {
            commit_locations,
            paths: path_directory,
            prs: pr_refs,
            commit_directory_offset,
            commit_directory_len,
        };
        let dir_bytes = bincode::serialize(&directory).map_err(serialize_error)?;
        let dir_offset = position;
        writer.write_all(&dir_bytes)?;
        writer.write_all(&dir_offset.to_le_bytes())?;
        writer.write_all(&(dir_bytes.len() as u64).to_le_bytes())?;
        writer.write_all(&HISTORY_FILE_MAGIC)?;
        writer.flush()?;
    }
    fs::rename(&temp_path, &final_path)
        .with_context(|| format!("failed to move history index into {}", final_path.display()))?;
    Ok(())
}

/// Read-only directory-backed view over `.alain/history.bin`.
///
/// `when` uses this view directly: it decodes the compact header and directory,
/// then seeks to only the commit and PR records its query needs. `load` still
/// materializes the full `HistoryIndex` for callers that need every record.
pub(crate) struct HistoryReader {
    file: fs::File,
    header: HistoryFileHeader,
    directory: HistoryFileDirectory,
    data_start: u64,
    data_end: u64,
    commit_refs: Option<Vec<HistoryCommitRecordRef>>,
    oid_index: Option<HashMap<String, usize>>,
    pr_index: Option<HashMap<u64, usize>>,
}

fn read_history_record(file: &mut fs::File, offset: u64, len: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))
        .context("failed to seek in history index")?;
    let mut bytes =
        vec![0u8; usize::try_from(len).context("history record is too large for this platform")?];
    file.read_exact(&mut bytes)
        .context("failed to read history index record")?;
    Ok(bytes)
}

impl HistoryReader {
    pub(crate) fn open(root: &Path) -> Result<Self> {
        let path = root.join(HISTORY_FILE);
        let mut file = fs::File::open(&path).with_context(|| {
            format!(
                "no history index at {}; run `alain history index` first",
                path.display()
            )
        })?;
        let file_len = file
            .metadata()
            .with_context(|| format!("failed to read history index {}", path.display()))?
            .len();
        let decode_error = |message: &str| {
            anyhow::anyhow!(
                "failed to decode history index {}: {message}",
                path.display()
            )
        };
        if file_len < HISTORY_PREFIX_LEN + HISTORY_FOOTER_LEN {
            return Err(decode_error("file is too small; run `alain history index`"));
        }
        let mut prefix = [0u8; HISTORY_PREFIX_LEN as usize];
        file.read_exact(&mut prefix)
            .with_context(|| format!("failed to decode history index {}", path.display()))?;
        if &prefix[..8] != HISTORY_FILE_MAGIC.as_slice()
            || u32::from_le_bytes(prefix[8..12].try_into().expect("framing version"))
                != HISTORY_FILE_FRAMING
        {
            return Err(decode_error(
                "unsupported file layout; run `alain history index`",
            ));
        }
        let header_len = u64::from_le_bytes(prefix[12..20].try_into().expect("header length"));
        if header_len > file_len - HISTORY_FOOTER_LEN {
            return Err(decode_error(
                "header length is out of range; run `alain history index`",
            ));
        }
        let mut header_bytes = vec![
            0u8;
            usize::try_from(header_len)
                .map_err(|_| decode_error("header is too large"))?
        ];
        file.read_exact(&mut header_bytes)
            .with_context(|| format!("failed to decode history index {}", path.display()))?;
        let header: HistoryFileHeader = bincode::deserialize(&header_bytes)
            .with_context(|| format!("failed to decode history index {}", path.display()))?;
        if header.history_version != alain_core::HISTORY_VERSION {
            bail!(
                "history format {} is not supported by this version (expected {}); run `alain history index`",
                header.history_version,
                alain_core::HISTORY_VERSION
            );
        }
        let mut footer = [0u8; HISTORY_FOOTER_LEN as usize];
        file.seek(SeekFrom::Start(file_len - HISTORY_FOOTER_LEN))
            .with_context(|| format!("failed to seek in history index {}", path.display()))?;
        file.read_exact(&mut footer)
            .with_context(|| format!("failed to decode history index {}", path.display()))?;
        if &footer[16..] != HISTORY_FILE_MAGIC.as_slice() {
            return Err(decode_error(
                "missing directory footer; run `alain history index`",
            ));
        }
        let dir_offset = u64::from_le_bytes(footer[0..8].try_into().expect("directory offset"));
        let dir_len = u64::from_le_bytes(footer[8..16].try_into().expect("directory length"));
        let dir_end = dir_offset
            .checked_add(dir_len)
            .ok_or_else(|| decode_error("directory length is out of range"))?;
        let data_start = HISTORY_PREFIX_LEN + header_len;
        if dir_offset < data_start || dir_end != file_len - HISTORY_FOOTER_LEN {
            return Err(decode_error(
                "directory bounds are invalid; run `alain history index`",
            ));
        }
        let mut dir_bytes = vec![
            0u8;
            usize::try_from(dir_len)
                .map_err(|_| decode_error("directory is too large"))?
        ];
        file.seek(SeekFrom::Start(dir_offset))
            .with_context(|| format!("failed to seek in history index {}", path.display()))?;
        file.read_exact(&mut dir_bytes)
            .with_context(|| format!("failed to decode history index {}", path.display()))?;
        let directory: HistoryFileDirectory = bincode::deserialize(&dir_bytes)
            .with_context(|| format!("failed to decode history index {}", path.display()))?;
        let check_record = |offset: u64, len: u64| -> Result<()> {
            let end = offset
                .checked_add(len)
                .ok_or_else(|| decode_error("record length is out of range"))?;
            if offset < data_start || end > dir_offset {
                return Err(decode_error(
                    "record bounds are invalid; run `alain history index`",
                ));
            }
            Ok(())
        };
        for record in &directory.commit_locations {
            check_record(record.offset, record.len)?;
        }
        for record in &directory.paths {
            check_record(record.offset, record.len)?;
        }
        for record in &directory.prs {
            check_record(record.offset, record.len)?;
        }
        check_record(
            directory.commit_directory_offset,
            directory.commit_directory_len,
        )?;
        Ok(Self {
            file,
            header,
            directory,
            data_start,
            data_end: dir_offset,
            commit_refs: None,
            oid_index: None,
            pr_index: None,
        })
    }

    pub(crate) fn warnings(&self) -> &[String] {
        &self.header.warnings
    }

    pub(crate) fn commit_count(&self) -> usize {
        self.directory.commit_locations.len()
    }

    fn ensure_commit_refs(&mut self) -> Result<()> {
        if self.commit_refs.is_some() {
            return Ok(());
        }
        let offset = self.directory.commit_directory_offset;
        let len = self.directory.commit_directory_len;
        let bytes = read_history_record(&mut self.file, offset, len)?;
        let refs: Vec<HistoryCommitRecordRef> =
            bincode::deserialize(&bytes).context("failed to decode history commit directory")?;
        if refs.len() != self.directory.commit_locations.len() {
            bail!("history commit directory has the wrong number of records");
        }
        for record in &refs {
            let end = record
                .files_offset
                .checked_add(record.files_len)
                .context("history commit file record length is out of range")?;
            if record.files_offset < self.data_start || end > self.data_end {
                bail!("history commit file record bounds are invalid");
            }
        }
        self.commit_refs = Some(refs);
        Ok(())
    }

    pub(crate) fn index_of(&mut self, oid: &str) -> Result<Option<usize>> {
        self.ensure_commit_refs()?;
        if self.oid_index.is_none() {
            let refs = self.commit_refs.as_ref().expect("commit refs just loaded");
            let mut index = HashMap::with_capacity(refs.len());
            for (position, record) in refs.iter().enumerate() {
                if index.insert(record.oid.clone(), position).is_some() {
                    bail!("duplicate commit records; run `alain history index`");
                }
            }
            self.oid_index = Some(index);
        }
        Ok(self
            .oid_index
            .as_ref()
            .and_then(|index| index.get(oid).copied()))
    }

    fn path_record(&mut self, path: &str) -> Result<Option<HistoryPathRecord>> {
        let Ok(position) = self
            .directory
            .paths
            .binary_search_by(|entry| entry.path.as_str().cmp(path))
        else {
            return Ok(None);
        };
        let offset = self.directory.paths[position].offset;
        let len = self.directory.paths[position].len;
        let bytes = read_history_record(&mut self.file, offset, len)?;
        let record: HistoryPathRecord = bincode::deserialize(&bytes)
            .with_context(|| format!("failed to decode history path record for {path}"))?;
        if let Some(index) = record
            .commits
            .iter()
            .find(|index| **index as usize >= self.directory.commit_locations.len())
        {
            bail!("history path record for {path} references missing commit {index}");
        }
        Ok(Some(record))
    }

    pub(crate) fn candidates_for_paths(&mut self, paths: &BTreeSet<String>) -> Result<Vec<usize>> {
        let mut indices = Vec::new();
        for path in paths {
            if let Some(record) = self.path_record(path)? {
                indices.extend(record.commits.into_iter().map(|commit| commit as usize));
            }
        }
        indices.sort_unstable();
        indices.dedup();
        Ok(indices)
    }

    pub(crate) fn path_aliases(&mut self, start: &str) -> Result<BTreeSet<String>> {
        let mut aliases = BTreeSet::new();
        let mut stack = vec![start.to_string()];
        while let Some(path) = stack.pop() {
            if !aliases.insert(path.clone()) {
                continue;
            }
            if let Some(record) = self.path_record(&path)? {
                for old_path in record.old_paths {
                    if !aliases.contains(&old_path) {
                        stack.push(old_path);
                    }
                }
            }
        }
        Ok(aliases)
    }

    pub(crate) fn load_commits(
        &mut self,
        indices: &[usize],
    ) -> Result<BTreeMap<usize, HistoryCommit>> {
        let mut sorted = indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut commits = BTreeMap::new();
        for index in sorted {
            let location = self
                .directory
                .commit_locations
                .get(index)
                .with_context(|| format!("history commit index {index} is out of range"))?;
            let offset = location.offset;
            let len = location.len;
            let bytes = read_history_record(&mut self.file, offset, len)?;
            let metadata: HistoryCommitMetadata = bincode::deserialize(&bytes)
                .with_context(|| format!("failed to decode history commit {index}"))?;
            commits.insert(index, metadata.with_files(Vec::new()));
        }
        Ok(commits)
    }

    pub(crate) fn load_all_commits(&mut self) -> Result<Vec<HistoryCommit>> {
        self.ensure_commit_refs()?;
        if self.directory.commit_locations.is_empty() {
            return Ok(Vec::new());
        }
        let first_offset = self.directory.commit_locations[0].offset;
        let last_ref = self
            .commit_refs
            .as_ref()
            .expect("commit refs loaded")
            .last()
            .expect("non-empty commit directory");
        let end = last_ref
            .files_offset
            .checked_add(last_ref.files_len)
            .context("history commit section is out of range")?;
        let len = end
            .checked_sub(first_offset)
            .context("history commit section is out of range")?;
        let bytes = read_history_record(&mut self.file, first_offset, len)?;
        let refs = self.commit_refs.as_ref().expect("commit refs loaded");
        let mut commits = Vec::with_capacity(self.directory.commit_locations.len());
        for (index, location) in self.directory.commit_locations.iter().enumerate() {
            let record = &refs[index];
            let metadata_start = usize::try_from(location.offset - first_offset)
                .context("history commit offset is too large")?;
            let metadata_end = usize::try_from(location.offset + location.len - first_offset)
                .context("history commit end is too large")?;
            let files_start = usize::try_from(record.files_offset - first_offset)
                .context("history files offset is too large")?;
            let files_end = usize::try_from(record.files_offset + record.files_len - first_offset)
                .context("history files end is too large")?;
            let metadata_bytes = bytes
                .get(metadata_start..metadata_end)
                .context("history commit metadata range is invalid")?;
            let files_bytes = bytes
                .get(files_start..files_end)
                .context("history file range is invalid")?;
            let metadata: HistoryCommitMetadata = bincode::deserialize(metadata_bytes)
                .with_context(|| format!("failed to decode history commit {}", record.oid))?;
            let files: Vec<HistoryFileChange> = bincode::deserialize(files_bytes)
                .with_context(|| format!("failed to decode history files {}", record.oid))?;
            if metadata.oid != record.oid {
                bail!("history commit record does not match its directory entry");
            }
            commits.push(metadata.with_files(files));
        }
        Ok(commits)
    }

    fn ensure_pr_index(&mut self) {
        if self.pr_index.is_none() {
            let index = self
                .directory
                .prs
                .iter()
                .enumerate()
                .map(|(position, record)| (record.number, position))
                .collect();
            self.pr_index = Some(index);
        }
    }

    pub(crate) fn load_prs(
        &mut self,
        numbers: &BTreeSet<u64>,
    ) -> Result<BTreeMap<u64, HistoryPullRequest>> {
        self.ensure_pr_index();
        let mut prs = BTreeMap::new();
        for number in numbers {
            let Some(index) = self
                .pr_index
                .as_ref()
                .and_then(|index| index.get(number).copied())
            else {
                continue;
            };
            let offset = self.directory.prs[index].offset;
            let len = self.directory.prs[index].len;
            let record_number = self.directory.prs[index].number;
            let bytes = read_history_record(&mut self.file, offset, len)?;
            let pr: HistoryPullRequest = bincode::deserialize(&bytes)
                .with_context(|| format!("failed to decode pull request {record_number}"))?;
            if pr.number != record_number {
                bail!("pull request record {number} does not match its directory entry");
            }
            prs.insert(record_number, pr);
        }
        Ok(prs)
    }

    pub(crate) fn load_all_prs(&mut self) -> Result<Vec<HistoryPullRequest>> {
        let Some(first) = self.directory.prs.first() else {
            return Ok(Vec::new());
        };
        let last = self
            .directory
            .prs
            .last()
            .expect("non-empty pull-request directory");
        let start = first.offset;
        let end = last
            .offset
            .checked_add(last.len)
            .context("history pull-request section is out of range")?;
        let bytes = read_history_record(&mut self.file, start, end - start)?;
        let mut prs = Vec::with_capacity(self.directory.prs.len());
        for record in &self.directory.prs {
            let record_start = usize::try_from(record.offset - start)
                .context("history pull-request offset is too large")?;
            let record_end = usize::try_from(record.offset + record.len - start)
                .context("history pull-request end is too large")?;
            let pr: HistoryPullRequest = bincode::deserialize(&bytes[record_start..record_end])
                .with_context(|| format!("failed to decode pull request {}", record.number))?;
            if pr.number != record.number {
                bail!("pull request record does not match its directory entry");
            }
            prs.push(pr);
        }
        Ok(prs)
    }
}

fn score_text(text_lower: &str, query_lower: &str, terms: &[String]) -> u32 {
    if query_lower.is_empty() {
        return 0;
    }
    let mut score = 0u32;
    if text_lower == query_lower {
        score += 200;
    } else if text_lower.contains(query_lower) {
        score += 90;
    }
    for term in terms {
        if text_lower.contains(term) {
            score += 20;
        }
    }
    score
}

fn score_files(files: &[HistoryFileChange], query_lower: &str, terms: &[String]) -> u32 {
    let mut best = 0u32;
    for file in files {
        let path = file.path.to_ascii_lowercase();
        let mut score = 0u32;
        if !query_lower.is_empty() && path.contains(query_lower) {
            score += 80;
        }
        for term in terms {
            if path.contains(term) {
                score += 15;
            }
        }
        best = best.max(score);
    }
    best
}

fn score_commit(commit: &HistoryCommit, query_lower: &str, terms: &[String]) -> Option<u32> {
    let score = score_text(&commit.subject.to_ascii_lowercase(), query_lower, terms)
        + score_text(&commit.body.to_ascii_lowercase(), query_lower, terms) / 2
        + score_text(&commit.author_name.to_ascii_lowercase(), query_lower, terms) / 3
        + score_files(&commit.files, query_lower, terms)
        + score_text(
            &commit.refs.join(" ").to_ascii_lowercase(),
            query_lower,
            terms,
        ) / 2;
    if !query_lower.is_empty() && score == 0 {
        None
    } else {
        Some(score)
    }
}

fn sort_commit_hits(hits: &mut [HistoryCommitHit]) {
    hits.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| right.commit.committed_at.cmp(&left.commit.committed_at))
            .then_with(|| left.commit.oid.cmp(&right.commit.oid))
    });
}

fn score_pr(pr: &HistoryPullRequest, query_lower: &str, terms: &[String]) -> Option<u32> {
    let mut score = 0;
    if let Some(title) = &pr.title {
        score += score_text(&title.to_ascii_lowercase(), query_lower, terms);
    }
    if let Some(body) = &pr.body {
        score += score_text(&body.to_ascii_lowercase(), query_lower, terms) / 4;
    }
    for discussion in &pr.discussions {
        score += score_text(&discussion.body.to_ascii_lowercase(), query_lower, terms) / 8;
    }
    if let Some(author) = &pr.author {
        score += score_text(&author.to_ascii_lowercase(), query_lower, terms) / 3;
    }
    if let Some(head) = &pr.head_ref {
        score += score_text(&head.to_ascii_lowercase(), query_lower, terms) / 2;
    }
    if let Some(base) = &pr.base_ref {
        score += score_text(&base.to_ascii_lowercase(), query_lower, terms) / 2;
    }
    if let Some(state) = &pr.state {
        score += score_text(&state.to_ascii_lowercase(), query_lower, terms) / 2;
    }
    if !query_lower.is_empty() && score == 0 {
        None
    } else {
        Some(score)
    }
}

fn sort_pr_hits(hits: &mut [HistoryPullRequestHit]) {
    hits.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| right.pr.updated_at.cmp(&left.pr.updated_at))
            .then_with(|| right.pr.number.cmp(&left.pr.number))
    });
}

fn commit_shard(
    commits: &[HistoryCommit],
    query_lower: &str,
    terms: &[String],
    limit: usize,
) -> (Vec<HistoryCommitHit>, usize) {
    let mut hits = Vec::new();
    let mut total = 0usize;
    for commit in commits {
        if let Some(score) = score_commit(commit, query_lower, terms) {
            total += 1;
            hits.push(HistoryCommitHit {
                score,
                commit: commit.clone(),
            });
        }
    }
    sort_commit_hits(&mut hits);
    if limit > 0 {
        hits.truncate(limit);
    }
    (hits, total)
}

fn pr_shard(
    prs: &[HistoryPullRequest],
    query_lower: &str,
    terms: &[String],
    limit: usize,
) -> (Vec<HistoryPullRequestHit>, usize) {
    let mut hits = Vec::new();
    let mut total = 0usize;
    for pr in prs {
        if let Some(score) = score_pr(pr, query_lower, terms) {
            total += 1;
            hits.push(HistoryPullRequestHit {
                score,
                pr: pr.clone(),
            });
        }
    }
    sort_pr_hits(&mut hits);
    if limit > 0 {
        hits.truncate(limit);
    }
    (hits, total)
}

/// Search commit subjects/bodies/authors/files and PR metadata.
///
/// Both collections are processed in fixed-size shards. Each shard returns its
/// local top-K and match count; the global merge is exact and deterministic.
pub fn search(index: &HistoryIndex, query: &str, limit: usize) -> HistorySearchResponse {
    let terms = search_terms(query);
    let query_lower = query.trim().to_ascii_lowercase();
    let unlimited = limit == 0;
    const SHARD_SIZE: usize = 1_024;

    let commit_shards: Vec<(Vec<HistoryCommitHit>, usize)> = if index.commits.len() >= SHARD_SIZE {
        index
            .commits
            .par_chunks(SHARD_SIZE)
            .map(|shard| commit_shard(shard, &query_lower, &terms, limit))
            .collect()
    } else {
        vec![commit_shard(&index.commits, &query_lower, &terms, limit)]
    };
    let mut total_commits = 0usize;
    let mut commit_hits: Vec<HistoryCommitHit> = Vec::new();
    for (mut hits, total) in commit_shards {
        total_commits += total;
        commit_hits.append(&mut hits);
    }
    sort_commit_hits(&mut commit_hits);
    if !unlimited {
        commit_hits.truncate(limit);
    }

    let pr_shards: Vec<(Vec<HistoryPullRequestHit>, usize)> = if index.prs.len() >= SHARD_SIZE {
        index
            .prs
            .par_chunks(SHARD_SIZE)
            .map(|shard| pr_shard(shard, &query_lower, &terms, limit))
            .collect()
    } else {
        vec![pr_shard(&index.prs, &query_lower, &terms, limit)]
    };
    let mut total_prs = 0usize;
    let mut pr_hits: Vec<HistoryPullRequestHit> = Vec::new();
    for (mut hits, total) in pr_shards {
        total_prs += total;
        pr_hits.append(&mut hits);
    }
    sort_pr_hits(&mut pr_hits);
    if !unlimited {
        pr_hits.truncate(limit);
    }

    HistorySearchResponse {
        query: query.to_string(),
        total_commits,
        total_prs,
        commits: commit_hits,
        prs: pr_hits,
        hits_truncated: !unlimited && (total_commits > limit || total_prs > limit),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{Seek, SeekFrom, Write};
    use tempfile::TempDir;

    fn git(repo: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    #[test]
    fn review_and_conversation_comments_attach_to_known_prs() {
        let review = serde_json::json!([[
            {
                "pull_request_url": "https://api.github.com/repos/o/r/pulls/7",
                "user": {"login": "alice"},
                "body": "Please keep the retry guard.",
                "path": "src/retry.ts",
                "line": 12,
                "created_at": "2026-01-01T00:00:00Z",
                "html_url": "https://github.com/o/r/pull/7#discussion_r1"
            },
            {
                "pull_request_url": "https://api.github.com/repos/o/r/pulls/99",
                "user": {"login": "bob"},
                "body": "Not a known PR in this index.",
                "path": "src/other.ts",
                "line": 2
            }
        ]]);
        let conversation = serde_json::json!([[
            {
                "issue_url": "https://api.github.com/repos/o/r/issues/7",
                "user": {"login": "carol"},
                "body": "This is the merge conversation.",
                "created_at": "2026-01-02T00:00:00Z",
                "html_url": "https://github.com/o/r/pull/7#issuecomment-1"
            },
            {
                "issue_url": "https://api.github.com/repos/o/r/issues/8",
                "user": {"login": "dave"},
                "body": "An issue, not a pull request."
            }
        ]]);
        let known: BTreeSet<u64> = [7].into_iter().collect();
        let mut by_pr = BTreeMap::new();
        parse_discussions(&review, "review", &known, "pull_request_url", &mut by_pr);
        parse_discussions(
            &conversation,
            "conversation",
            &known,
            "issue_url",
            &mut by_pr,
        );
        assert_eq!(by_pr.len(), 1);
        let comments = by_pr.get(&7).unwrap();
        assert_eq!(comments.len(), 2);
        assert_eq!(
            comments[0].evidence,
            alain_core::EvidenceStrength::Confirmed
        );
        assert_eq!(comments[0].path.as_deref(), Some("src/retry.ts"));
        assert_eq!(comments[0].line, Some(12));
        assert_eq!(comments[1].kind, "conversation");
        assert!(comments[1].path.is_none());
        assert!(!by_pr.contains_key(&8));
    }

    #[test]
    fn chunked_log_preserves_rev_list_order() {
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "chunk@example.test"]);
        git(root, &["config", "user.name", "Chunk Test"]);
        git(root, &["config", "commit.gpgsign", "false"]);
        for index in 0..5 {
            fs::write(root.join(format!("f{index}.txt")), format!("{index}\n")).unwrap();
            git(root, &["add", "-A"]);
            git(root, &["commit", "-q", "-m", &format!("commit {index}")]);
        }
        let oids: Vec<String> = git(root, &["rev-list", "--date-order", "HEAD"])
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(oids.len(), 5);
        let format_arg = format!("--format={LOG_FORMAT}");
        let base_args: Vec<&str> = vec![
            "-c",
            "core.quotePath=false",
            "log",
            "--date-order",
            "--no-color",
            &format_arg,
            "--name-status",
            "-M",
            "--diff-merges=first-parent",
            "--root",
        ];
        let mut warnings = Vec::new();
        let commits =
            load_commits_chunked(root, &base_args, &oids, 2, oids.len(), None, &mut warnings)
                .unwrap();
        let actual: Vec<String> = commits.iter().map(|commit| commit.oid.clone()).collect();
        assert_eq!(actual, oids);
    }

    fn test_commit(oid: String, subject: &str, path: &str) -> HistoryCommit {
        HistoryCommit {
            short: short_oid(&oid),
            oid,
            parents: Vec::new(),
            author_name: "Directory Test".to_string(),
            author_email: "directory@example.test".to_string(),
            authored_at: "2026-01-01T00:00:00Z".to_string(),
            committed_at: "2026-01-01T00:00:00Z".to_string(),
            subject: subject.to_string(),
            body: String::new(),
            files: vec![HistoryFileChange {
                status: "M".to_string(),
                path: path.to_string(),
                old_path: None,
            }],
            refs: Vec::new(),
        }
    }

    #[test]
    fn reader_loads_only_requested_records() {
        let temp = TempDir::new().unwrap();
        let root = temp.path();
        let first = "a".repeat(40);
        let second = "b".repeat(40);
        let index = HistoryIndex {
            version: alain_core::HISTORY_VERSION,
            root: root.to_string_lossy().to_string(),
            head: second.clone(),
            built_unix_ms: 1,
            build_ms: 1,
            commits: vec![
                test_commit(first.clone(), "base", "src/a.ts"),
                test_commit(second.clone(), "unrelated", "src/b.ts"),
            ],
            refs: Vec::new(),
            prs: vec![
                HistoryPullRequest::from_local_ref(7, first.clone()),
                HistoryPullRequest::from_local_ref(8, second.clone()),
            ],
            warnings: vec!["repository is shallow".to_string()],
        };
        save(root, &index).unwrap();
        let mut reader = HistoryReader::open(root).unwrap();
        assert_eq!(reader.commit_count(), 2);
        assert_eq!(reader.index_of(&first).unwrap(), Some(0));
        assert_eq!(reader.index_of(&second).unwrap(), Some(1));
        assert!(reader.warnings()[0].contains("shallow"));
        let paths = BTreeSet::from(["src/a.ts".to_string()]);
        assert_eq!(reader.candidates_for_paths(&paths).unwrap(), vec![0]);
        let prs = reader.load_prs(&BTreeSet::from([7])).unwrap();
        assert_eq!(prs.len(), 1);
        assert_eq!(prs[&7].head_oid.as_deref(), Some(first.as_str()));

        let unrelated_commit = reader.directory.commit_locations[1].clone();
        let unrelated_pr = reader.directory.prs[1].clone();
        drop(reader);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(root.join(HISTORY_FILE))
            .unwrap();
        file.seek(SeekFrom::Start(unrelated_commit.offset)).unwrap();
        file.write_all(&vec![0xff; unrelated_commit.len as usize])
            .unwrap();
        file.seek(SeekFrom::Start(unrelated_pr.offset)).unwrap();
        file.write_all(&vec![0xff; unrelated_pr.len as usize])
            .unwrap();
        file.flush().unwrap();

        let mut reader = HistoryReader::open(root).unwrap();
        let commits = reader.load_commits(&[0]).unwrap();
        assert_eq!(commits[&0].subject, "base");
        let prs = reader.load_prs(&BTreeSet::from([7])).unwrap();
        assert_eq!(prs[&7].number, 7);
        assert!(
            load(root).is_err(),
            "a full load should still decode the corrupted unrelated record"
        );

        // Metadata-only queries also skip the file-change records.
        save(root, &index).unwrap();
        let mut reader = HistoryReader::open(root).unwrap();
        reader.ensure_commit_refs().unwrap();
        let unrelated_files = reader.commit_refs.as_ref().unwrap()[1].clone();
        drop(reader);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(root.join(HISTORY_FILE))
            .unwrap();
        file.seek(SeekFrom::Start(unrelated_files.files_offset))
            .unwrap();
        file.write_all(&vec![0xff; unrelated_files.files_len as usize])
            .unwrap();
        file.flush().unwrap();

        let mut reader = HistoryReader::open(root).unwrap();
        let commits = reader.load_commits(&[0, 1]).unwrap();
        assert_eq!(commits[&1].subject, "unrelated");
        assert!(commits[&1].files.is_empty());
        assert!(
            load(root).is_err(),
            "a full load should still decode the corrupted file changes"
        );
    }
}
