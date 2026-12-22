//! Combined current-tree + full-history indexing summary.

use serde::{Deserialize, Serialize};

use crate::{HistorySummary, IndexSummary};

/// Returned by `alain index --full` and `Repo::index_project`.
///
/// The nested `current` and `history` objects are the same summaries exposed by
/// `alain status` and `alain history status`. Timing fields are wall-clock (ms)
/// around the complete build, including persistence; throughput is derived from
/// those wall times.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectIndexSummary {
    pub root: String,
    pub head: String,
    pub fetch_prs: bool,
    /// Worker threads active during the build.
    pub threads: usize,
    /// Total wall-clock time for both indexes.
    pub elapsed_ms: u64,
    /// Wall-clock time for the current-tree index (including persistence).
    pub current_index_ms: u64,
    /// Wall-clock time for the full history index (including persistence and
    /// any PR metadata fetch).
    pub history_index_ms: u64,
    pub current: IndexSummary,
    pub history: HistorySummary,
    /// Total lines in the current-tree index.
    pub lines_indexed: u64,
    pub index_bytes: u64,
    pub history_bytes: u64,
    pub files_per_second: f64,
    pub symbols_per_second: f64,
    pub refs_per_second: f64,
    pub commits_per_second: f64,
    #[serde(default)]
    pub warnings: Vec<String>,
}
