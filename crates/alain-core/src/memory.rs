//! Responses for Alain's codebase-memory queries: ownership and history.

use serde::{Deserialize, Serialize};

use crate::history::HistoryDiscussion;
use crate::model::{DefinitionView, EvidenceStrength, EvidenceSummary};

/// A CODEOWNERS rule that matched a path.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeOwnerMatch {
    pub line: u32,
    pub pattern: String,
    pub owners: Vec<String>,
    /// True for the last matching rule, which is the effective owner set.
    pub selected: bool,
    /// A declared CODEOWNERS policy record.
    pub evidence: EvidenceStrength,
}

/// A person who has changed a path, with the evidence from git history.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuthorSummary {
    pub name: String,
    pub email: String,
    pub commits: usize,
    /// ISO author date of the most recent commit by this person.
    pub last_date: String,
    /// A historical git authorship record; not a current team roster.
    pub evidence: EvidenceStrength,
}

/// Coverage and limits for an ownership answer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnersCoverage {
    pub codeowners_file: Option<String>,
    pub commits_scanned: usize,
    pub authors_total: usize,
    pub authors_shown: usize,
    pub notes: Vec<String>,
}

/// `alain owners <path>` / MCP `owners` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnersResponse {
    pub path: String,
    pub codeowners_file: Option<String>,
    /// Every matching rule, in file order.
    pub codeowners_matches: Vec<CodeOwnerMatch>,
    /// The effective owners from the last matching rule.
    pub codeowners: Vec<String>,
    /// Historical authors, most frequent first. This is not a current team roster.
    pub authors: Vec<AuthorSummary>,
    pub evidence: EvidenceSummary,
    pub summary: String,
    pub coverage: OwnersCoverage,
}

/// A pull request connected to a commit by its message.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WhyPullRequest {
    pub number: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// PR description from the local history index, when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub body_truncated: bool,
    /// Review and conversation comments, filtered to the resolved paths when available.
    pub discussions: Vec<HistoryDiscussion>,
    pub discussions_truncated: bool,
    /// `github`, `inferred-merge`, `inferred-squash` or `subject`.
    pub source: String,
    /// `confirmed` for GitHub metadata; `inferred` for subject-derived links.
    pub evidence: EvidenceStrength,
}

/// One commit in a `why` answer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WhyCommit {
    pub oid: String,
    pub short: String,
    pub author_name: String,
    pub author_email: String,
    pub date: String,
    pub subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub body_truncated: bool,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<WhyPullRequest>,
    /// A git commit that touched this path.
    pub evidence: EvidenceStrength,
}

/// Coverage and limits for a why answer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WhyCoverage {
    /// `file` or `path`; history is file/path-level, not line-level.
    pub history_scope: String,
    pub commit_limit: usize,
    pub history_index_used: bool,
    pub notes: Vec<String>,
}

/// `alain why <path|symbol>` / MCP `why` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WhyResponse {
    pub target: String,
    /// `path` or `symbol`.
    pub kind: String,
    pub paths: Vec<String>,
    pub definitions: Vec<DefinitionView>,
    pub commits: Vec<WhyCommit>,
    /// Ownership evidence for each resolved path.
    pub owners: Vec<OwnersResponse>,
    pub evidence: EvidenceSummary,
    pub summary: String,
    pub coverage: WhyCoverage,
}
