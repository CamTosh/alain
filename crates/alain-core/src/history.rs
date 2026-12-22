//! Data model for the optional project history index.
//!
//! The history index stores commit metadata, changed files and pull requests
//! for every commit reachable from the project's local refs (plus any PR heads
//! fetched explicitly). It does not replace the current-tree index; semantic
//! diffs are still produced on demand by cdiff.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::model::EvidenceStrength;

/// Bump when the serialized history layout changes.
pub const HISTORY_VERSION: u32 = 2;

/// One file changed by a commit, as reported by git name-status.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryFileChange {
    /// Raw status such as `A`, `M`, `D`, `R100`.
    pub status: String,
    pub path: String,
    pub old_path: Option<String>,
}

/// One commit and the files it touched.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryCommit {
    pub oid: String,
    pub short: String,
    pub parents: Vec<String>,
    pub author_name: String,
    pub author_email: String,
    pub authored_at: String,
    pub committed_at: String,
    pub subject: String,
    pub body: String,
    pub files: Vec<HistoryFileChange>,
    /// Ref labels pointing exactly at this commit.
    pub refs: Vec<String>,
}

impl HistoryCommit {
    pub fn is_root(&self) -> bool {
        self.parents.is_empty()
    }

    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }
}

/// A branch, remote branch, tag or pull-request ref.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryRef {
    pub name: String,
    pub oid: String,
    /// `branch`, `remote`, `tag` or `pull`.
    pub kind: String,
}

/// One PR review or conversation comment from GitHub, bounded for storage.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryDiscussion {
    /// `review` for an inline code-review comment, `conversation` for an issue comment.
    pub kind: String,
    pub author: Option<String>,
    pub body: String,
    pub body_truncated: bool,
    /// File path for an inline review comment.
    pub path: Option<String>,
    pub line: Option<u32>,
    pub created_at: Option<String>,
    pub url: Option<String>,
    /// GitHub is a direct record; comment bodies are not independently verified.
    pub evidence: EvidenceStrength,
}

/// A pull request, either discovered from a local ref or enriched through
/// GitHub CLI (`--fetch-prs`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryPullRequest {
    pub number: u64,
    pub title: Option<String>,
    pub state: Option<String>,
    pub author: Option<String>,
    pub base_ref: Option<String>,
    pub head_ref: Option<String>,
    pub base_oid: Option<String>,
    pub head_oid: Option<String>,
    pub url: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub merged_at: Option<String>,
    pub body: Option<String>,
    /// Review and conversation comments fetched from GitHub.
    pub discussions: Vec<HistoryDiscussion>,
    pub discussions_truncated: bool,
    /// `github`, `inferred-merge`, `inferred-squash`, or `local-ref`.
    pub source: String,
}

impl HistoryPullRequest {
    pub fn from_local_ref(number: u64, head_oid: String) -> Self {
        Self {
            number,
            title: None,
            state: None,
            author: None,
            base_ref: None,
            head_ref: None,
            base_oid: None,
            head_oid: Some(head_oid),
            url: None,
            created_at: None,
            updated_at: None,
            merged_at: None,
            body: None,
            discussions: Vec::new(),
            discussions_truncated: false,
            source: "local-ref".to_string(),
        }
    }
}

/// The persisted history index (`.alain/history.bin`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryIndex {
    pub version: u32,
    pub root: String,
    pub head: String,
    pub built_unix_ms: u64,
    pub build_ms: u64,
    pub commits: Vec<HistoryCommit>,
    pub refs: Vec<HistoryRef>,
    pub prs: Vec<HistoryPullRequest>,
    pub warnings: Vec<String>,
}

impl HistoryIndex {
    pub fn summary(&self) -> HistorySummary {
        let roots = self
            .commits
            .iter()
            .filter(|commit| commit.is_root())
            .count();
        let merges = self
            .commits
            .iter()
            .filter(|commit| commit.is_merge())
            .count();
        let unique_files: BTreeSet<&str> = self
            .commits
            .iter()
            .flat_map(|commit| commit.files.iter().map(|file| file.path.as_str()))
            .collect();
        let mut branches = 0;
        let mut remotes = 0;
        let mut tags = 0;
        let mut pull_refs = 0;
        for reference in &self.refs {
            match reference.kind.as_str() {
                "branch" => branches += 1,
                "remote" => remotes += 1,
                "tag" => tags += 1,
                "pull" => pull_refs += 1,
                _ => {}
            }
        }
        HistorySummary {
            version: self.version,
            root: self.root.clone(),
            head: self.head.clone(),
            built_unix_ms: self.built_unix_ms,
            build_ms: self.build_ms,
            commits: self.commits.len(),
            roots,
            merges,
            refs: self.refs.len(),
            branches,
            remotes,
            tags,
            pull_refs,
            pull_requests: self.prs.len(),
            github_pull_requests: self.prs.iter().filter(|pr| pr.source == "github").count(),
            inferred_pull_requests: self
                .prs
                .iter()
                .filter(|pr| pr.source.starts_with("inferred"))
                .count(),
            local_ref_pull_requests: self
                .prs
                .iter()
                .filter(|pr| pr.source == "local-ref")
                .count(),
            unique_files: unique_files.len(),
            earliest_commit: self
                .commits
                .first()
                .map(|commit| commit.committed_at.clone()),
            latest_commit: self
                .commits
                .last()
                .map(|commit| commit.committed_at.clone()),
        }
    }
}

/// Status output for `alain history status` and MCP history tools.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistorySummary {
    pub version: u32,
    pub root: String,
    pub head: String,
    pub built_unix_ms: u64,
    pub build_ms: u64,
    pub commits: usize,
    pub roots: usize,
    pub merges: usize,
    pub refs: usize,
    pub branches: usize,
    pub remotes: usize,
    pub tags: usize,
    pub pull_refs: usize,
    pub pull_requests: usize,
    /// Pull requests whose metadata came from GitHub CLI.
    pub github_pull_requests: usize,
    /// Pull requests inferred from merge or squash commit messages.
    pub inferred_pull_requests: usize,
    /// Pull requests known only from local `refs/pull/*` refs.
    pub local_ref_pull_requests: usize,
    pub unique_files: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earliest_commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_commit: Option<String>,
}

/// One commit search hit.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryCommitHit {
    pub score: u32,
    pub commit: HistoryCommit,
}

/// One pull-request search hit.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistoryPullRequestHit {
    pub score: u32,
    pub pr: HistoryPullRequest,
}

/// `alain history search` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HistorySearchResponse {
    pub query: String,
    pub total_commits: usize,
    pub total_prs: usize,
    pub commits: Vec<HistoryCommitHit>,
    pub prs: Vec<HistoryPullRequestHit>,
    pub hits_truncated: bool,
}
