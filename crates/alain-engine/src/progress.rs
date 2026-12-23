//! Progress events for long-running index builds.
//!
//! Progress is deliberately a callback instead of a logger: the CLI decides how
//! to render steps to stderr, and library callers can ignore it entirely.

/// A progress event emitted from a worker thread.
#[derive(Clone, Debug)]
pub enum ProgressEvent {
    /// The tree walker found this many candidate files.
    FilesDiscovered { total: usize },
    /// This many files have been processed (parsed, skipped or classified).
    FilesProcessed { done: usize, total: usize },
    /// The tree indexer is starting its identifier/reference scan.
    ReferencesStarted { total: usize },
    /// This many files have had their references scanned.
    ReferencesProcessed { done: usize, total: usize },
    /// The history walker found this many refs.
    HistoryRefs { count: usize },
    /// A GitHub PR metadata request is in flight.
    PullRequestsFinding,
    /// Pull requests were discovered (local refs, GitHub, or both).
    PullRequestsFound { count: usize },
    /// The history walker is counting commits before reading diffs.
    CommitsCounting,
    /// The history walker counted this many commits before reading diffs.
    CommitsFound { count: usize },
    /// This many commit records have been read and parsed.
    CommitsProcessed { done: usize, total: usize },
    /// Semantic history processing is about to start for this many commits.
    SemanticCommitsFound { count: usize },
    /// This many commits have had semantic deltas computed.
    SemanticCommitsProcessed { done: usize, total: usize },
}

/// Thread-safe receiver for progress events.
pub trait ProgressSink: Send + Sync {
    fn emit(&self, event: ProgressEvent);
}
