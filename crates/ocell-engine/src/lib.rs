//! Ocell's engine: index, git-aware queries and context packing.
//!
//! The engine is local-only. It shells out to git for repository plumbing and
//! uses the vendored cdiff adapters for semantic parsing and semantic diffs.
//! It does not call a network, an LLM or an embedding service.

mod config;
mod context;
mod git;
mod indexer;
mod query;
mod refscan;

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use ocell_core::{
    ContextRequest, ContextResponse, ExplainResponse, ImpactResponse, Index, IndexSummary,
    RefsResponse, RevisionSpec, SearchResponse,
};

pub use config::{
    Config, ContextConfig, IndexConfig, CONFIG_FILE, INDEX_DIR, INDEX_FILE, STATUS_FILE,
};
pub use context::changed;
pub use query::REFERENCE_SEMANTICS;

/// A repository rooted at the git top level.
pub struct Repo {
    root: PathBuf,
    config: Config,
}

/// Result of `ocell init`.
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

    /// Create `.ocell.toml`, make sure `.ocell/` is ignored, and report what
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
        indexer::build(&self.root, &self.config)
    }

    /// Build and persist the index.
    pub fn index(&self) -> Result<Index> {
        git::ensure_local_exclude(&self.root, ".ocell/")?;
        let index = self.build_index()?;
        indexer::save(&self.root, &index)?;
        Ok(index)
    }

    pub fn load_index(&self) -> Result<Index> {
        indexer::load(&self.root)
    }

    /// Load the persisted index, building it if this is the first query.
    pub fn ensure_index(&self) -> Result<Index> {
        let path = indexer::index_path(&self.root);
        if path.exists() {
            git::ensure_local_exclude(&self.root, ".ocell/")?;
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

    pub fn context(&self, index: &Index, request: &ContextRequest) -> Result<ContextResponse> {
        context::build(index, &self.root, request)
    }

    /// Semantic changes for a revision. Uses cdiff; returns a compact summary.
    pub fn changed(&self, spec: &RevisionSpec) -> Result<ocell_core::ChangedSummary> {
        context::changed(&self.root, spec)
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
