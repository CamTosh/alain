//! Semantic history store and the `when` query response.
//!
//! The store keeps bounded per-commit deltas from cdiff. It never stores a
//! complete symbol/condition graph per commit: a record is the changed
//! declarations, fields and conditions for one commit, with exact counts and a
//! truncation flag. Commits that could not be compared are stored explicitly
//! as unavailable instead of being treated as "no change".

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::memory::{OwnersResponse, WhyPullRequest};
use crate::model::{
    ChangedConditionSummary, ChangedHunk, ChangedSymbolSummary, ConditionCoverage, ConditionRange,
    EvidenceStrength, EvidenceSummary,
};

/// Bump when the serialized semantic-history layout changes.
pub const SEMANTIC_VERSION: u32 = 1;

/// One commit's bounded semantic delta.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SemanticCommitDelta {
    pub oid: String,
    /// `ok`, `unavailable` or `merge_skipped`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Exact changed-declaration count before the list cap.
    pub symbol_count: usize,
    /// Exact changed-condition count before the list cap.
    pub condition_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<ChangedSymbolSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditions: Vec<ChangedConditionSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_coverage: Option<ConditionCoverage>,
    pub lists_truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl SemanticCommitDelta {
    pub fn unavailable(oid: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            oid: oid.into(),
            status: "unavailable".to_string(),
            error: Some(error.into()),
            symbol_count: 0,
            condition_count: 0,
            symbols: Vec::new(),
            conditions: Vec::new(),
            condition_coverage: None,
            lists_truncated: false,
            warnings: Vec::new(),
        }
    }

    pub fn merge_skipped(oid: impl Into<String>) -> Self {
        Self {
            oid: oid.into(),
            status: "merge_skipped".to_string(),
            error: None,
            symbol_count: 0,
            condition_count: 0,
            symbols: Vec::new(),
            conditions: Vec::new(),
            condition_coverage: None,
            lists_truncated: false,
            warnings: Vec::new(),
        }
    }
}

/// Persisted incremental semantic history cache (`.alain/semantics.bin`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SemanticHistoryIndex {
    pub version: u32,
    pub root: String,
    pub built_unix_ms: u64,
    pub build_ms: u64,
    pub commits: BTreeMap<String, SemanticCommitDelta>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl SemanticHistoryIndex {
    pub fn new(root: impl Into<String>, built_unix_ms: u64) -> Self {
        Self {
            version: SEMANTIC_VERSION,
            root: root.into(),
            built_unix_ms,
            build_ms: 0,
            commits: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }

    pub fn summary(&self) -> SemanticHistorySummary {
        let mut ok_commits = 0;
        let mut unavailable_commits = 0;
        let mut merge_skipped_commits = 0;
        let mut symbols = 0;
        let mut conditions = 0;
        let mut condition_files_unsupported = 0;
        for commit in self.commits.values() {
            match commit.status.as_str() {
                "ok" => ok_commits += 1,
                "merge_skipped" => merge_skipped_commits += 1,
                _ => unavailable_commits += 1,
            }
            symbols += commit.symbol_count;
            conditions += commit.condition_count;
            if let Some(coverage) = &commit.condition_coverage {
                condition_files_unsupported += coverage.files_unsupported;
            }
        }
        SemanticHistorySummary {
            version: self.version,
            root: self.root.clone(),
            built_unix_ms: self.built_unix_ms,
            build_ms: self.build_ms,
            commits: self.commits.len(),
            ok_commits,
            unavailable_commits,
            merge_skipped_commits,
            symbols,
            conditions,
            condition_files_unsupported,
            warnings: self.warnings.clone(),
        }
    }
}

/// Summary for status/inspection surfaces.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SemanticHistorySummary {
    pub version: u32,
    pub root: String,
    pub built_unix_ms: u64,
    pub build_ms: u64,
    pub commits: usize,
    pub ok_commits: usize,
    pub unavailable_commits: usize,
    pub merge_skipped_commits: usize,
    pub symbols: usize,
    pub conditions: usize,
    pub condition_files_unsupported: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Commit metadata attached to a `when` event.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WhenCommit {
    pub oid: String,
    pub short: String,
    pub author_name: String,
    pub author_email: String,
    pub date: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    pub body_truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
}

/// One condition or declaration/field event in a semantic timeline.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WhenEvent {
    /// `introduced`, `changed` or `removed`.
    pub event: String,
    /// `add`, `remove`, `modify`, `rename` or `move`.
    pub change: String,
    /// `condition` or `symbol`.
    pub entity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qualified_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_qualified_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_enclosing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_enclosing: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_expression: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub old_branch_path: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_branch_path: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_range: Option<ConditionRange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_range: Option<ConditionRange>,
    /// Bounded changed-line hunks from the enclosing declaration or the
    /// expression itself. `hunk_source` says which.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hunks: Vec<ChangedHunk>,
    pub hunk_source: String,
    /// Stable chain identifier within this response.
    pub chain_id: String,
    pub introduced: bool,
    pub commit: WhenCommit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<WhyPullRequest>,
    pub evidence: EvidenceStrength,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub match_evidence: Vec<String>,
    pub ambiguous: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ambiguous_reason: Option<String>,
}

/// Coverage and limits for a `when` answer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WhenCoverage {
    pub history_index_used: bool,
    pub semantic_index_found: bool,
    pub semantic_index_rebuilt: bool,
    pub semantic_index_saved: bool,
    pub commits_in_history: usize,
    pub commits_semantically_indexed: usize,
    pub commits_considered: usize,
    pub commits_processed: usize,
    pub commits_unavailable: usize,
    /// Considered commits whose cached semantic delta was capped. Matching
    /// events can be missing from such a commit; the cap is 100 conditions and
    /// 100 declarations per commit.
    pub truncated_commits_considered: usize,
    pub merge_commits_skipped: usize,
    pub commits_without_pull_request: usize,
    /// The history index came from a shallow repository; an add at the shallow
    /// edge is not proof of the true introduction.
    pub shallow_history: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub condition_languages: Vec<String>,
    pub condition_files_unsupported: usize,
    pub event_limit: usize,
    pub events_truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// `alain when <condition|field>` / MCP `when` response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WhenResponse {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `condition`, `symbol`, `mixed` or `not_found`.
    pub kind: String,
    /// `exact`, `substring` or `none`.
    pub match_mode: String,
    /// Historical path aliases considered for a path query.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Earliest `add` event for each matched condition/symbol chain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub introductions: Vec<WhenEvent>,
    /// Every event in the matched chains, in history order.
    pub events: Vec<WhenEvent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<OwnersResponse>,
    pub evidence: EvidenceSummary,
    pub summary: String,
    pub coverage: WhenCoverage,
}
