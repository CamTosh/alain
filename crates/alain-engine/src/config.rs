//! Repository configuration. The file is intentionally small and local.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub const CONFIG_FILE: &str = ".alain.toml";
pub const INDEX_DIR: &str = ".alain";
pub const INDEX_FILE: &str = ".alain/index.bin";
pub const STATUS_FILE: &str = ".alain/status.json";
pub const HISTORY_FILE: &str = ".alain/history.bin";
pub const SEMANTIC_FILE: &str = ".alain/semantics.json";

pub const DEFAULT_CONFIG_TOML: &str = r#"# Alain configuration. Everything is local.
#
# `alain index` reads the files git knows about (tracked plus untracked,
# non-ignored). Use these globs to narrow that set further.

[index]
# Include only matching paths. Empty means every indexed file.
include = []
# Exclude matching paths. Generated build output and lockfiles are always
# skipped before parsing and reported in the coverage ledger.
exclude = []
# Files larger than this are skipped and reported, never silently dropped.
max_file_bytes = 2097152

[context]
# Estimated token ceiling for a context pack.
budget = 8000
# Maximum number of items in a pack.
max_items = 24
# Maximum lines from one declaration or file-level snippet.
max_snippet_lines = 80
# Include test declarations that reference changed or matched symbols.
include_tests = true
"#;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub index: IndexConfig,
    pub context: ContextConfig,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct IndexConfig {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub max_file_bytes: usize,
}

impl Default for IndexConfig {
    fn default() -> Self {
        Self {
            include: Vec::new(),
            exclude: Vec::new(),
            max_file_bytes: 2 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    pub budget: usize,
    pub max_items: usize,
    pub max_snippet_lines: usize,
    pub include_tests: bool,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            budget: 8_000,
            max_items: 24,
            max_snippet_lines: 80,
            include_tests: true,
        }
    }
}

pub fn load(root: &Path) -> Result<Config> {
    let path = root.join(CONFIG_FILE);
    if !path.exists() {
        return Ok(Config::default());
    }
    let source =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    toml::from_str(&source).with_context(|| format!("failed to parse {}", path.display()))
}

/// Write the starter config. `force` replaces an existing file.
/// Returns whether it was written.
pub fn write_starter(root: &Path, force: bool) -> Result<bool> {
    let path = root.join(CONFIG_FILE);
    if path.exists() && !force {
        return Ok(false);
    }
    fs::write(&path, DEFAULT_CONFIG_TOML)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(true)
}

/// Add `.alain/` to `.gitignore` once. The index itself must never be committed.
pub fn ensure_gitignore(root: &Path) -> Result<bool> {
    let path = root.join(".gitignore");
    let current = fs::read_to_string(&path).unwrap_or_default();
    if current.lines().any(|line| line.trim() == ".alain/") {
        return Ok(false);
    }
    let mut next = current;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    next.push_str(".alain/\n");
    fs::write(&path, next).with_context(|| format!("failed to write {}", path.display()))?;
    Ok(true)
}
