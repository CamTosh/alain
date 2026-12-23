//! Alain's engine: index, git-aware queries and context packing.
//!
//! The engine is local-only. It shells out to git for repository plumbing and
//! uses the upstream cdiff crates from crates.io for semantic parsing and semantic diffs.
//! It does not call a network, an LLM or an embedding service.

mod config;
mod context;
mod git;
mod history;
mod indexer;
mod memory;
mod progress;
mod query;
mod refscan;
mod semantic;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use std::time::Instant;

use alain_core::{
    ContextRequest, ContextResponse, ExplainResponse, HistoryIndex, HistorySearchResponse,
    HistorySummary, ImpactResponse, Index, IndexSummary, ProjectIndexSummary, RefsResponse,
    RevisionSpec, SearchResponse, WhenResponse,
};

pub use config::{
    Config, ContextConfig, IndexConfig, CONFIG_FILE, HISTORY_FILE, INDEX_DIR, INDEX_FILE,
    SEMANTIC_FILE, STATUS_FILE,
};
pub use context::changed;
pub use progress::{ProgressEvent, ProgressSink};
pub use query::REFERENCE_SEMANTICS;

/// A repository rooted at the git top level.
pub struct Repo {
    root: PathBuf,
    config: Config,
}

/// Result of `alain init`.
pub struct InitOutcome {
    pub root: PathBuf,
    pub config: Config,
    pub config_written: bool,
    pub gitignore_updated: bool,
}

impl Repo {
    /// Discover the repository containing `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let root = git::find_root(path.as_ref())?;
        let config = config::load(&root)?;
        Ok(Self { root, config })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Create `.alain.toml`, make sure `.alain/` is ignored, and report what
    /// changed. Existing configuration is preserved unless `force` is true.
    pub fn init(&self, force: bool) -> Result<InitOutcome> {
        let config_written = config::write_starter(&self.root, force)?;
        let gitignore_updated = config::ensure_gitignore(&self.root)?;
        let config = config::load(&self.root)?;
        Ok(InitOutcome {
            root: self.root.clone(),
            config,
            config_written,
            gitignore_updated,
        })
    }

    /// Build a cold index without writing it to disk.
    pub fn build_index(&self) -> Result<Index> {
        self.build_index_with_progress(None)
    }

    /// Build the current-tree index with optional file progress.
    pub fn build_index_with_progress(&self, progress: Option<&dyn ProgressSink>) -> Result<Index> {
        indexer::build_with_progress(&self.root, &self.config, progress)
    }

    /// Build and persist the index.
    pub fn index(&self) -> Result<Index> {
        self.index_with_progress(None)
    }

    /// Build and persist the current-tree index with optional file progress.
    pub fn index_with_progress(&self, progress: Option<&dyn ProgressSink>) -> Result<Index> {
        git::ensure_local_exclude(&self.root, ".alain/")?;
        let index = self.build_index_with_progress(progress)?;
        indexer::save(&self.root, &index)?;
        Ok(index)
    }

    pub fn load_index(&self) -> Result<Index> {
        indexer::load(&self.root)
    }

    /// Incrementally update the tree index after a set of changed paths. Only
    /// changed/new files are parsed; references are rebuilt for correctness.
    pub fn update_index_with_changes(
        &self,
        previous: &Index,
        changed: &BTreeSet<String>,
        progress: Option<&dyn ProgressSink>,
    ) -> Result<Index> {
        git::ensure_local_exclude(&self.root, ".alain/")?;
        let index =
            indexer::update_with_progress(&self.root, &self.config, previous, changed, progress)?;
        indexer::save(&self.root, &index)?;
        Ok(index)
    }

    /// Load the persisted index, building it if this is the first query.
    pub fn ensure_index(&self) -> Result<Index> {
        let path = indexer::index_path(&self.root);
        if path.exists() {
            git::ensure_local_exclude(&self.root, ".alain/")?;
            self.load_index()
        } else {
            self.index()
        }
    }

    pub fn index_exists(&self) -> bool {
        indexer::index_path(&self.root).exists()
    }

    pub fn index_summary(&self) -> Result<IndexSummary> {
        Ok(self.ensure_index()?.summary())
    }

    pub fn search(&self, index: &Index, query: &str, limit: usize) -> Result<SearchResponse> {
        query::search(index, query, limit)
    }

    pub fn refs(&self, index: &Index, symbol: &str, limit: usize) -> Result<RefsResponse> {
        query::refs(index, symbol, limit)
    }

    pub fn impact(&self, index: &Index, symbol: &str) -> Result<ImpactResponse> {
        query::impact(index, symbol)
    }

    pub fn explain(&self, index: &Index, symbol: &str) -> Result<ExplainResponse> {
        query::explain(index, &self.root, symbol)
    }

    pub fn owners(&self, path: &str) -> Result<alain_core::OwnersResponse> {
        memory::owners(&self.root, path)
    }

    pub fn why(
        &self,
        index: &Index,
        target: &str,
        limit: usize,
    ) -> Result<alain_core::WhyResponse> {
        memory::why(index, &self.root, target, limit)
    }

    pub fn context(&self, index: &Index, request: &ContextRequest) -> Result<ContextResponse> {
        context::build(index, &self.root, request)
    }

    /// Semantic changes for a revision. Uses cdiff; returns a compact summary.
    pub fn changed(&self, spec: &RevisionSpec) -> Result<alain_core::ChangedSummary> {
        context::changed(&self.root, spec)
    }

    /// Build and persist the full history index. This indexes every commit
    /// reachable from every local ref. `fetch_prs` explicitly opts into GitHub
    /// CLI metadata and fetching missing PR head objects.
    pub fn build_history_index(&self, fetch_prs: bool) -> Result<HistoryIndex> {
        self.build_history_index_with_progress(fetch_prs, None)
    }

    /// History build with optional progress events for CLI rendering.
    pub fn build_history_index_with_progress(
        &self,
        fetch_prs: bool,
        progress: Option<&dyn ProgressSink>,
    ) -> Result<HistoryIndex> {
        git::ensure_local_exclude(&self.root, ".alain/")?;
        history::build_with_progress(&self.root, fetch_prs, progress)
    }

    pub fn load_history_index(&self) -> Result<HistoryIndex> {
        history::load(&self.root)
    }

    pub fn history_summary(&self) -> Result<HistorySummary> {
        Ok(self.load_history_index()?.summary())
    }

    pub fn history_search(&self, query: &str, limit: usize) -> Result<HistorySearchResponse> {
        let index = self.load_history_index()?;
        Ok(history::search(&index, query, limit))
    }

    /// Answer "when did this condition or field change?" from the local history
    /// index and the incremental semantic cache.
    pub fn when(
        &self,
        query: &str,
        path: Option<&str>,
        limit: usize,
        build_all: bool,
    ) -> Result<WhenResponse> {
        self.when_with_progress(query, path, limit, build_all, None)
    }

    /// `when` with optional progress events for the semantic commit pass.
    pub fn when_with_progress(
        &self,
        query: &str,
        path: Option<&str>,
        limit: usize,
        build_all: bool,
        progress: Option<&dyn ProgressSink>,
    ) -> Result<WhenResponse> {
        let mut history = history::open_reader(&self.root)?;
        semantic::when(
            &self.root,
            &mut history,
            query,
            path,
            limit,
            build_all,
            progress,
        )
    }

    /// Build the current-tree index and the full history index in one call.
    ///
    /// `fetch_prs` explicitly opts into GitHub PR metadata and missing PR head
    /// objects. The returned summary is the one printed by `alain index --full`.
    pub fn index_project(&self, fetch_prs: bool) -> Result<ProjectIndexSummary> {
        self.index_project_with_progress(fetch_prs, None)
    }

    /// Full project build with optional progress events from both workers.
    pub fn index_project_with_progress(
        &self,
        fetch_prs: bool,
        progress: Option<&dyn ProgressSink>,
    ) -> Result<ProjectIndexSummary> {
        let started = Instant::now();
        git::ensure_local_exclude(&self.root, ".alain/")?;
        // The tree build is Rayon-parallel and the history build is dominated by
        // git/gh subprocesses; overlapping them uses otherwise idle cores while
        // the history process runs. The two writes target different files.
        let (current, history) =
            std::thread::scope(|scope| -> Result<((u64, Index), (u64, HistoryIndex))> {
                let root = &self.root;
                let config = &self.config;
                let current = scope.spawn(move || -> Result<(u64, Index)> {
                    let started = Instant::now();
                    let index = indexer::build_with_progress(root, config, progress)?;
                    indexer::save(root, &index)?;
                    Ok((started.elapsed().as_millis() as u64, index))
                });
                let history = scope.spawn(move || -> Result<(u64, HistoryIndex)> {
                    let started = Instant::now();
                    let index = history::build_with_progress(root, fetch_prs, progress)?;
                    Ok((started.elapsed().as_millis() as u64, index))
                });
                let current = current
                    .join()
                    .map_err(|_| anyhow::anyhow!("current-tree worker thread panicked"))??;
                let history = history
                    .join()
                    .map_err(|_| anyhow::anyhow!("history worker thread panicked"))??;
                Ok((current, history))
            })?;
        let (current_index_ms, current_index) = current;
        let (history_index_ms, history_index) = history;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let current = current_index.summary();
        let history = history_index.summary();
        let lines_indexed: u64 = current_index
            .files
            .iter()
            .map(|file| file.lines as u64)
            .sum();
        let rate = |count: usize, ms: u64| -> f64 {
            if ms == 0 {
                0.0
            } else {
                count as f64 * 1000.0 / ms as f64
            }
        };
        Ok(ProjectIndexSummary {
            root: current_index.root.clone(),
            head: current_index.head.clone(),
            fetch_prs,
            threads: rayon::current_num_threads(),
            elapsed_ms,
            current_index_ms,
            history_index_ms,
            lines_indexed,
            index_bytes: file_size(&crate::indexer::index_path(&self.root)),
            history_bytes: file_size(&self.root.join(crate::config::HISTORY_FILE)),
            files_per_second: rate(current.files_indexed, current_index_ms),
            symbols_per_second: rate(current.symbols, current_index_ms),
            refs_per_second: rate(current.refs, current_index_ms),
            commits_per_second: rate(history.commits, history_index_ms),
            warnings: history_index.warnings.clone(),
            current,
            history,
        })
    }

    /// Return the current persisted project index summary without rebuilding.
    pub fn project_index_summary(&self) -> Result<ProjectIndexSummary> {
        let index = self.ensure_index()?;
        let history_index = self.load_history_index()?;
        let current = index.summary();
        let history = history_index.summary();
        let current_index_ms = current.build_ms;
        let history_index_ms = history.build_ms;
        let lines_indexed: u64 = index.files.iter().map(|file| file.lines as u64).sum();
        let rate = |count: usize, ms: u64| -> f64 {
            if ms == 0 {
                0.0
            } else {
                count as f64 * 1000.0 / ms as f64
            }
        };
        Ok(ProjectIndexSummary {
            root: current.root.clone(),
            head: current.head.clone(),
            fetch_prs: history_index.prs.iter().any(|pr| pr.source == "github"),
            threads: rayon::current_num_threads(),
            elapsed_ms: current_index_ms.saturating_add(history_index_ms),
            current_index_ms,
            history_index_ms,
            lines_indexed,
            index_bytes: file_size(
                &self
                    .root
                    .join(crate::indexer::index_path(self.root.as_path())),
            ),
            history_bytes: file_size(&self.root.join(crate::config::HISTORY_FILE)),
            files_per_second: rate(current.files_indexed, current_index_ms),
            symbols_per_second: rate(current.symbols, current_index_ms),
            refs_per_second: rate(current.refs, current_index_ms),
            commits_per_second: rate(history.commits, history_index_ms),
            warnings: history_index.warnings.clone(),
            current,
            history,
        })
    }

    pub fn has_head(&self) -> bool {
        !git::current_head_or_empty(&self.root).is_empty()
    }

    pub fn current_head(&self) -> String {
        git::current_head_or_empty(&self.root)
    }

    /// Default comparison for interactive/agent context queries.
    pub fn default_revision(&self) -> Option<RevisionSpec> {
        if self.has_head() {
            Some(RevisionSpec::Worktree)
        } else {
            None
        }
    }

    pub fn root_string(&self) -> String {
        self.root.to_string_lossy().to_string()
    }
}

/// Open a repo while preserving the original context.
pub fn open(path: impl AsRef<Path>) -> Result<Repo> {
    Repo::open(&path).with_context(|| format!("failed to open {}", path.as_ref().display()))
}

/// A convenience alias used by tests and the CLI.
pub fn build_context(
    root: &Path,
    index: &Index,
    request: &ContextRequest,
) -> Result<ContextResponse> {
    let repo = Repo::open(root)?;
    repo.context(index, request)
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path)
        .map(|metadata| metadata.len())
        .unwrap_or(0)
}
