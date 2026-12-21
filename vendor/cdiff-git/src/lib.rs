use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use cdiff_core::schema::{FileChange, FileChangeType};
use rayon::prelude::*;

#[derive(Clone, Debug)]
pub struct GitFilePair {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub old_source: Option<String>,
    pub new_source: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub old_path: Option<String>,
    pub new_path: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct GitDiff {
    pub pairs: Vec<GitFilePair>,
    pub file_changes: Vec<FileChange>,
    pub file_moves: Vec<(String, String)>,
    pub warnings: Vec<String>,
    pub commit: Option<String>,
}

pub struct GitRepo {
    path: PathBuf,
}

impl GitRepo {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            path: path.as_ref().to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Write the current working tree as a tree object without touching refs or
    /// the real index.
    ///
    /// A temporary index is seeded from `HEAD` (or left empty on an unborn
    /// branch), refreshed from the working tree with `git add -A`, and written
    /// with `git write-tree`. The temporary index lives inside the git
    /// directory, so it can never be staged, and is removed on every path.
    ///
    /// The returned tree includes tracked changes and untracked, non-ignored
    /// files, so a later tree-to-tree comparison sees untracked files on the
    /// same footing as tracked ones.
    pub fn snapshot_worktree(&self) -> Result<String> {
        let git_dir = self.git(&["rev-parse", "--absolute-git-dir"])?;
        let git_dir = String::from_utf8_lossy(&git_dir.stdout).trim().to_string();
        if git_dir.is_empty() {
            bail!("git rev-parse returned no git directory");
        }
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let index = Path::new(&git_dir).join(format!(
            "cdiff-baseline-{}-{unique}.index",
            std::process::id()
        ));
        let lock = PathBuf::from(format!("{}.lock", index.display()));

        let result = (|| {
            if self
                .git(&["rev-parse", "--verify", "--quiet", "HEAD"])
                .is_ok()
            {
                self.git_with_index(&index, &["read-tree", "HEAD"])?;
            } else {
                self.git_with_index(&index, &["read-tree", "--empty"])?;
            }
            self.git_with_index(&index, &["add", "-A"])?;
            let output = self.git_with_index(&index, &["write-tree"])?;
            let tree = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if tree.is_empty() {
                bail!("git write-tree returned no tree object");
            }
            Ok(tree)
        })();

        let _ = fs::remove_file(&index);
        let _ = fs::remove_file(&lock);
        result
    }

    pub fn diff(
        &self,
        from: &str,
        to: &str,
        merge_base: bool,
        paths: &[String],
    ) -> Result<GitDiff> {
        let worktree = to.eq_ignore_ascii_case("WORKTREE");
        let index = to.eq_ignore_ascii_case("INDEX");
        let merged_range;
        let merge_base_ref;
        let commit_range;
        let mut args = vec![
            "diff",
            "--raw",
            "-z",
            "--no-abbrev",
            "-M",
            "--diff-filter=ACMRDT",
        ];
        if merge_base {
            if worktree || index {
                merge_base_ref = Some(self.merge_base(from, "HEAD")?);
                merged_range = None;
                commit_range = None;
            } else {
                let base = self.merge_base(from, to)?;
                merge_base_ref = None;
                merged_range = Some(format!("{base}..{to}"));
                commit_range = Some(format!("{base}..{to}"));
            }
        } else {
            merge_base_ref = None;
            merged_range = None;
            commit_range = if worktree || index {
                None
            } else {
                Some(format!("{from}..{to}"))
            };
        }

        if index {
            args.push("--cached");
            args.push(merge_base_ref.as_deref().unwrap_or(from));
        } else if merge_base {
            if let Some(base) = &merge_base_ref {
                args.push(base);
            } else if let Some(range) = &merged_range {
                args.push(range);
            }
        } else {
            args.push(from);
            if !worktree {
                args.push(to);
            }
        }
        if !paths.is_empty() {
            args.push("--");
            for path in paths {
                args.push(path);
            }
        }

        // Start the content and commit-log processes before waiting on the
        // diff process so their startup costs overlap.
        let mut cat = CatFile::new(&self.path)?;
        let log_child = commit_range
            .as_deref()
            .map(|range| self.spawn_git(&["log", "--format=%H", "--max-count=2", range]))
            .transpose()?;
        let output = match self.git(&args) {
            Ok(output) => output,
            Err(error) => {
                if let Some(mut child) = log_child {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err(error);
            }
        };
        let entries = parse_raw_diff(&output.stdout)?;
        let has_entries = !entries.is_empty();

        let mut diff = GitDiff::default();
        for entry in entries {
            let old_path = entry.old_path.clone();
            let new_path = entry.new_path.clone();

            let old_source = if !is_zero_oid(&entry.old_oid) {
                let bytes = cat.read_blob(&entry.old_oid)?;
                String::from_utf8(bytes).ok()
            } else {
                None
            };
            let new_source = if worktree {
                new_path
                    .as_deref()
                    .map(|path| read_worktree(&self.path, path))
                    .transpose()?
                    .flatten()
            } else if !is_zero_oid(&entry.new_oid) {
                let bytes = cat.read_blob(&entry.new_oid)?;
                String::from_utf8(bytes).ok()
            } else {
                None
            };

            if old_path.is_some() && old_source.is_none() {
                diff.warnings.push(format!(
                    "old side of {} is not valid UTF-8 or missing",
                    old_path.as_deref().unwrap_or("?")
                ));
            }
            if new_path.is_some() && new_source.is_none() {
                diff.warnings.push(format!(
                    "new side of {} is not valid UTF-8 or missing",
                    new_path.as_deref().unwrap_or("?")
                ));
            }

            if let Some(change) = entry.file_change() {
                if let FileChangeType::Rename | FileChangeType::Move = change.kind {
                    if let (Some(old), Some(new)) = (&old_path, &new_path) {
                        diff.file_moves.push((old.clone(), new.clone()));
                    }
                }
                diff.file_changes.push(change);
            }

            diff.pairs.push(GitFilePair {
                old_path,
                new_path,
                old_source,
                new_source,
            });
        }

        if worktree {
            for path in self.untracked_files(paths)? {
                let source = read_worktree(&self.path, &path)?;
                if source.is_none() {
                    diff.warnings
                        .push(format!("untracked file {path} is not readable UTF-8"));
                }
                let role = cdiff_core::schema::file_role(&path);
                diff.file_changes.push(FileChange {
                    kind: FileChangeType::Add,
                    old_path: None,
                    new_path: Some(path.clone()),
                    confidence: 1.0,
                    attributes: BTreeMap::new(),
                    insertions: None,
                    deletions: None,
                    role,
                });
                diff.pairs.push(GitFilePair {
                    old_path: None,
                    new_path: Some(path),
                    old_source: None,
                    new_source: source,
                });
            }
        }

        if has_entries || !diff.pairs.is_empty() {
            diff.commit = match log_child {
                Some(child) => parse_commit_log(child)?,
                None => None,
            };
        }

        Ok(diff)
    }

    /// Tracked files that are untracked in the worktree, honor
    /// `.gitignore` and the same pathspecs as `git diff -- <path>`.
    fn untracked_files(&self, paths: &[String]) -> Result<Vec<String>> {
        let mut args = vec![
            "ls-files".to_string(),
            "-z".to_string(),
            "--others".to_string(),
            "--exclude-standard".to_string(),
        ];
        if !paths.is_empty() {
            args.push("--".to_string());
            args.extend(paths.iter().cloned());
        }
        let output = self.git_owned(&args)?;
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|token| !token.is_empty())
            .map(|token| String::from_utf8_lossy(token).to_string())
            .collect())
    }

    fn merge_base(&self, from: &str, to: &str) -> Result<String> {
        let output = self.git(&["merge-base", from, to])?;
        let base = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if base.is_empty() {
            bail!("no merge base between {from} and {to}");
        }
        Ok(base)
    }

    fn spawn_git(&self, args: &[&str]) -> Result<Child> {
        Command::new("git")
            .arg("-C")
            .arg(&self.path)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to run git {}", args.join(" ")))
    }

    fn git(&self, args: &[&str]) -> Result<std::process::Output> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.path)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .with_context(|| format!("failed to run git {}", args.join(" ")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let first_line = stderr
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("unknown git error");
            bail!("{first_line}");
        }
        Ok(output)
    }

    /// Run git against an alternate index file, never the user's real index.
    fn git_with_index(&self, index: &Path, args: &[&str]) -> Result<std::process::Output> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.path)
            .args(args)
            .env("GIT_INDEX_FILE", index)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .with_context(|| format!("failed to run git {}", args.join(" ")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let first_line = stderr
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("unknown git error");
            bail!("{first_line}");
        }
        Ok(output)
    }
}

#[derive(Clone, Debug)]
struct GitEntry {
    status: char,
    old_path: Option<String>,
    new_path: Option<String>,
    old_oid: String,
    new_oid: String,
}

impl GitEntry {
    fn file_change(&self) -> Option<FileChange> {
        let (kind, old_path, new_path) = match self.status {
            'A' => (FileChangeType::Add, None, self.new_path.clone()),
            'D' => (FileChangeType::Remove, self.old_path.clone(), None),
            'R' => (
                if same_parent(self.old_path.as_deref(), self.new_path.as_deref()) {
                    FileChangeType::Rename
                } else {
                    FileChangeType::Move
                },
                self.old_path.clone(),
                self.new_path.clone(),
            ),
            'C' => (FileChangeType::Add, None, self.new_path.clone()),
            _ => return None,
        };
        let role = cdiff_core::schema::file_role(
            new_path.as_deref().or(old_path.as_deref()).unwrap_or(""),
        );
        let mut attributes = BTreeMap::new();
        if let Some(path) = new_path.as_deref().or(old_path.as_deref()) {
            cdiff_core::schema::annotate_migration(&mut attributes, path);
        }
        Some(FileChange {
            kind,
            old_path,
            new_path,
            confidence: 1.0,
            attributes,
            insertions: None,
            deletions: None,
            role,
        })
    }
}

fn parse_raw_diff(bytes: &[u8]) -> Result<Vec<GitEntry>> {
    let tokens: Vec<&[u8]> = bytes
        .split(|byte| *byte == 0)
        .filter(|token| !token.is_empty())
        .collect();
    let mut entries = Vec::new();
    let mut idx = 0;
    while idx < tokens.len() {
        let meta = String::from_utf8_lossy(tokens[idx]);
        idx += 1;
        if !meta.starts_with(':') {
            bail!("malformed git raw diff metadata: {meta:?}");
        }
        let parts: Vec<&str> = meta[1..].split(' ').collect();
        if parts.len() < 5 {
            bail!("malformed git raw diff metadata: {meta:?}");
        }
        let old_oid = parts[2].to_string();
        let new_oid = parts[3].to_string();
        let Some(status) = parts[4].chars().next() else {
            continue;
        };

        if matches!(status, 'R' | 'C') {
            if idx + 1 >= tokens.len() {
                bail!("malformed git rename/copy record");
            }
            let old_path = String::from_utf8_lossy(tokens[idx]).to_string();
            let new_path = String::from_utf8_lossy(tokens[idx + 1]).to_string();
            idx += 2;
            entries.push(GitEntry {
                status,
                old_path: Some(old_path),
                new_path: Some(new_path),
                old_oid,
                new_oid,
            });
        } else {
            if idx >= tokens.len() {
                bail!("malformed git status record");
            }
            let path = String::from_utf8_lossy(tokens[idx]).to_string();
            idx += 1;
            let old_path = if status == 'A' {
                None
            } else {
                Some(path.clone())
            };
            let new_path = if status == 'D' { None } else { Some(path) };
            entries.push(GitEntry {
                status,
                old_path,
                new_path,
                old_oid,
                new_oid,
            });
        }
    }
    Ok(entries)
}

fn is_zero_oid(oid: &str) -> bool {
    oid.chars().all(|c| c == '0')
}

fn same_parent(old: Option<&str>, new: Option<&str>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => Path::new(old).parent() == Path::new(new).parent(),
        _ => false,
    }
}

fn read_worktree(repo: &Path, path: &str) -> Result<Option<String>> {
    let full = repo.join(path);
    if !full.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&full)
        .with_context(|| format!("failed to read worktree file {}", full.display()))?;
    Ok(String::from_utf8(bytes).ok())
}

fn parse_commit_log(child: Child) -> Result<Option<String>> {
    let output = child
        .wait_with_output()
        .context("failed to read git log output")?;
    if !output.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines().filter(|line| !line.is_empty());
    let first = lines.next();
    let second = lines.next();
    if second.is_some() {
        return Ok(None);
    }
    Ok(first.map(|sha| sha.trim().to_string()))
}

struct CatFile {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl CatFile {
    fn new(repo: &Path) -> Result<Self> {
        let mut child = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["cat-file", "--batch"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("failed to start git cat-file --batch")?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("git cat-file stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("git cat-file stdout unavailable"))?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    fn read_blob(&mut self, oid: &str) -> Result<Vec<u8>> {
        writeln!(self.stdin, "{oid}")?;
        self.stdin.flush()?;

        let mut header = String::new();
        self.stdout
            .read_line(&mut header)
            .context("failed to read cat-file header")?;
        let parts: Vec<&str> = header.trim_end().split(' ').collect();
        if parts.len() < 3 || parts[1] == "missing" {
            bail!("git object {oid} is missing");
        }
        let size: usize = parts[2]
            .parse()
            .with_context(|| format!("bad cat-file size in {header:?}"))?;
        let mut data = vec![0u8; size];
        self.stdout
            .read_exact(&mut data)
            .context("failed to read git blob")?;
        let mut newline = [0u8; 1];
        self.stdout
            .read_exact(&mut newline)
            .context("failed to consume cat-file newline")?;
        Ok(data)
    }
}

impl Drop for CatFile {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------------------------------------------------------------------------
// Manifest (`--stat`), scope accounting and reference scanning.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ManifestEntry {
    pub status: char,
    pub old_path: Option<String>,
    pub new_path: Option<String>,
    pub insertions: usize,
    pub deletions: usize,
}

impl ManifestEntry {
    pub fn file_change(&self) -> Option<FileChange> {
        let (kind, old_path, new_path) = match self.status {
            'A' => (FileChangeType::Add, None, self.new_path.clone()),
            'D' => (FileChangeType::Remove, self.old_path.clone(), None),
            'R' => (
                if same_parent(self.old_path.as_deref(), self.new_path.as_deref()) {
                    FileChangeType::Rename
                } else {
                    FileChangeType::Move
                },
                self.old_path.clone(),
                self.new_path.clone(),
            ),
            'C' => (FileChangeType::Add, None, self.new_path.clone()),
            'M' | 'T' => (FileChangeType::Modify, None, self.new_path.clone()),
            _ => return None,
        };
        let role = cdiff_core::schema::file_role(self.display_path());
        let mut attributes = BTreeMap::new();
        if let Some(path) = new_path.as_deref().or(old_path.as_deref()) {
            cdiff_core::schema::annotate_migration(&mut attributes, path);
        }
        Some(FileChange {
            kind,
            old_path,
            new_path,
            confidence: 1.0,
            attributes,
            insertions: Some(self.insertions),
            deletions: Some(self.deletions),
            role,
        })
    }

    pub fn display_path(&self) -> &str {
        self.new_path
            .as_deref()
            .or(self.old_path.as_deref())
            .unwrap_or("")
    }
}

#[derive(Clone, Debug, Default)]
pub struct GitManifest {
    /// Entries after path filters.
    pub entries: Vec<ManifestEntry>,
    /// Changed files in the whole range, before path filters.
    pub total_changed: usize,
    /// Changed files removed by the path filter.
    pub excluded_files: usize,
    /// Paths removed by the path filter.
    pub excluded_paths: Vec<String>,
    pub insertions: usize,
    pub deletions: usize,
    pub commit: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum GrepSide {
    Worktree,
    Index,
    Revision(String),
}

#[derive(Clone, Debug, Default)]
pub struct GrepResult {
    pub hits: Vec<GrepHit>,
    pub files_scanned: usize,
    pub truncated: bool,
}

/// Candidate files from a whole-tree search, without materializing matched
/// lines. Indexed impact reads and lexes these files anyway, so asking git for
/// paths only avoids formatting every matching line (a single minified or
/// generated line can otherwise dominate the search).
#[derive(Clone, Debug, Default)]
pub struct GrepFiles {
    pub files: Vec<String>,
    pub files_scanned: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ReadFiles {
    pub files: Vec<(String, String)>,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub struct GrepHit {
    pub file: String,
    pub line: u32,
    pub text: String,
}

const MAX_GREP_HITS: usize = 100_000;
const MAX_GREP_FILES: usize = 20_000;

impl GitRepo {
    /// Cheap manifest: file list and insertion/deletion counts, no blobs.
    pub fn manifest(
        &self,
        from: &str,
        to: &str,
        merge_base: bool,
        paths: &[String],
    ) -> Result<GitManifest> {
        let (base_args, commit_range) = self.diff_base_args(from, to, merge_base)?;

        let worktree = to.eq_ignore_ascii_case("WORKTREE");
        let mut all_entries = self.manifest_entries(&base_args, &[])?;
        let mut scoped_entries = if paths.is_empty() {
            all_entries.clone()
        } else {
            self.manifest_entries(&base_args, paths)?
        };
        if worktree {
            all_entries.extend(self.manifest_untracked(&[])?);
            scoped_entries.extend(self.manifest_untracked(paths)?);
        }
        let total_changed = all_entries.len();
        let scoped_sides: std::collections::BTreeSet<&str> = scoped_entries
            .iter()
            .flat_map(|entry| [entry.old_path.as_deref(), entry.new_path.as_deref()])
            .flatten()
            .collect();
        let mut excluded_paths: Vec<String> = Vec::new();
        let mut warnings: Vec<String> = Vec::new();
        for entry in &all_entries {
            let old_in = entry
                .old_path
                .as_deref()
                .map(|path| scoped_sides.contains(path))
                .unwrap_or(false);
            let new_in = entry
                .new_path
                .as_deref()
                .map(|path| scoped_sides.contains(path))
                .unwrap_or(false);
            if entry.old_path.is_some() && entry.new_path.is_some() && old_in != new_in {
                warnings.push(format!(
                    "path scope split a rename or move; only one side was analyzed: {}",
                    entry.display_path()
                ));
            }
            let included = entry
                .old_path
                .as_deref()
                .map(|path| scoped_sides.contains(path))
                .unwrap_or(false)
                || entry
                    .new_path
                    .as_deref()
                    .map(|path| scoped_sides.contains(path))
                    .unwrap_or(false);
            if !included {
                excluded_paths.push(entry.display_path().to_string());
            }
        }
        excluded_paths.sort();
        excluded_paths.dedup();
        let excluded_files = excluded_paths.len();
        let insertions = scoped_entries.iter().map(|entry| entry.insertions).sum();
        let deletions = scoped_entries.iter().map(|entry| entry.deletions).sum();
        let commit = match commit_range {
            Some(range) => {
                let child = self.spawn_git(&["log", "--format=%H", "--max-count=2", &range])?;
                parse_commit_log(child)?
            }
            None => None,
        };
        Ok(GitManifest {
            entries: scoped_entries,
            total_changed,
            excluded_files,
            excluded_paths,
            insertions,
            deletions,
            commit,
            warnings,
        })
    }

    /// Changed file entries for the whole range, ignoring path filters.
    ///
    /// Renames keep both sides, so a path scope can tell that a rename crossing
    /// the scope boundary is one changed file, not an excluded second file.
    pub fn changed_file_entries(
        &self,
        from: &str,
        to: &str,
        merge_base: bool,
    ) -> Result<Vec<ChangedFile>> {
        let (mut args, _) = self.diff_base_args(from, to, merge_base)?;
        args.extend([
            "--name-status".to_string(),
            "-z".to_string(),
            "-M".to_string(),
        ]);
        let output = self.git_owned(&args)?;
        let mut entries: Vec<ChangedFile> = parse_name_status(&output.stdout)?
            .into_iter()
            .map(|entry| ChangedFile {
                old_path: entry.old_path,
                new_path: entry.new_path,
            })
            .collect();
        if to.eq_ignore_ascii_case("WORKTREE") {
            entries.extend(
                self.untracked_files(&[])?
                    .into_iter()
                    .map(|path| ChangedFile {
                        old_path: None,
                        new_path: Some(path),
                    }),
            );
        }
        entries.sort_by(|a, b| {
            a.new_path
                .cmp(&b.new_path)
                .then_with(|| a.old_path.cmp(&b.old_path))
        });
        entries.dedup_by(|a, b| a.old_path == b.old_path && a.new_path == b.new_path);
        Ok(entries)
    }

    /// Search the compared tree with one `git grep` process.
    ///
    /// The search is textual: it includes comments, strings and docs. Callers
    /// must report `method: "text_scan"`.
    pub fn grep(&self, patterns: &[String], side: &GrepSide) -> Result<GrepResult> {
        if patterns.is_empty() {
            return Ok(GrepResult::default());
        }
        let files_scanned = self.count_files(side)?;
        let rev_prefix = match side {
            GrepSide::Revision(rev) => Some(format!("{rev}:")),
            _ => None,
        };
        let mut hits = Vec::new();
        let mut truncated = false;
        // Keep the command line bounded; each batch is one process.
        for batch in patterns.chunks(64) {
            let mut args: Vec<String> = vec![
                "grep".to_string(),
                "-n".to_string(),
                "-I".to_string(),
                "-F".to_string(),
                "--no-color".to_string(),
            ];
            if matches!(side, GrepSide::Index) {
                args.push("--cached".to_string());
            } else if matches!(side, GrepSide::Worktree) {
                args.push("--untracked".to_string());
                args.push("--exclude-standard".to_string());
            }
            for pattern in batch {
                args.push("-e".to_string());
                args.push(pattern.clone());
            }
            if let GrepSide::Revision(rev) = side {
                args.push(rev.clone());
            }
            let output = Command::new("git")
                .arg("-C")
                .arg(&self.path)
                .args(&args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .with_context(|| format!("failed to run git {}", args.join(" ")))?;
            // 1 means "no matches", 128 means a real error (bad revision,
            // missing repository, ...).
            if !output.status.success() && output.status.code() != Some(1) {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let first_line = stderr
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("unknown git grep error");
                bail!("{first_line}");
            }
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                // `git grep <tree-ish>` prefixes every record with `<rev>:`.
                let line = match &rev_prefix {
                    Some(prefix) => line.strip_prefix(prefix.as_str()).unwrap_or(line),
                    None => line,
                };
                let mut parts = line.splitn(3, ':');
                let (Some(file), Some(number), Some(text)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                let Ok(line_number) = number.parse::<u32>() else {
                    continue;
                };
                if hits.len() >= MAX_GREP_HITS {
                    truncated = true;
                    break;
                }
                hits.push(GrepHit {
                    file: file.to_string(),
                    line: line_number,
                    text: text.to_string(),
                });
            }
        }
        Ok(GrepResult {
            hits,
            files_scanned,
            truncated,
        })
    }

    /// Discover the files that contain at least one pattern, without reading
    /// or formatting their matching lines.
    ///
    /// This is the same search as [`GitRepo::grep`] (`-F`, `-I`, worktree
    /// untracked files included) but uses `git grep -l -z`. Callers that scan
    /// the returned files themselves get the same candidates at a fraction of
    /// the cost on trees with very long matching lines.
    pub fn grep_files(&self, patterns: &[String], side: &GrepSide) -> Result<GrepFiles> {
        if patterns.is_empty() {
            return Ok(GrepFiles::default());
        }
        // The file count and the grep are independent git processes; overlap
        // their startup cost instead of paying two sequential spawns.
        let (files_scanned, matched) = rayon::join(
            || self.count_files(side),
            || self.grep_file_matches(patterns, side),
        );
        let files_scanned = files_scanned?;
        let (files, truncated) = matched?;
        Ok(GrepFiles {
            files: files.into_iter().collect(),
            files_scanned,
            truncated,
        })
    }

    fn grep_file_matches(
        &self,
        patterns: &[String],
        side: &GrepSide,
    ) -> Result<(std::collections::BTreeSet<String>, bool)> {
        let rev_prefix = match side {
            GrepSide::Revision(rev) => Some(format!("{rev}:")),
            _ => None,
        };
        let mut files = std::collections::BTreeSet::new();
        let mut truncated = false;
        for batch in patterns.chunks(64) {
            let mut args: Vec<String> = vec![
                "grep".to_string(),
                "-l".to_string(),
                "-z".to_string(),
                "-I".to_string(),
                "-F".to_string(),
                "--no-color".to_string(),
            ];
            if matches!(side, GrepSide::Index) {
                args.push("--cached".to_string());
            } else if matches!(side, GrepSide::Worktree) {
                args.push("--untracked".to_string());
                args.push("--exclude-standard".to_string());
            }
            for pattern in batch {
                args.push("-e".to_string());
                args.push(pattern.clone());
            }
            if let GrepSide::Revision(rev) = side {
                args.push(rev.clone());
            }
            let output = Command::new("git")
                .arg("-C")
                .arg(&self.path)
                .args(&args)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .with_context(|| format!("failed to run git {}", args.join(" ")))?;
            if !output.status.success() && output.status.code() != Some(1) {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let first_line = stderr
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("unknown git grep error");
                bail!("{first_line}");
            }
            for token in output.stdout.split(|byte| *byte == 0) {
                if token.is_empty() {
                    continue;
                }
                let path = String::from_utf8_lossy(token);
                // `git grep -l <tree-ish>` prefixes paths with `<rev>:`.
                let path = match &rev_prefix {
                    Some(prefix) => path.strip_prefix(prefix.as_str()).unwrap_or(&path),
                    None => &path,
                };
                files.insert(path.to_string());
                if files.len() >= MAX_GREP_FILES {
                    truncated = true;
                    break;
                }
            }
            if truncated {
                break;
            }
        }
        Ok((files, truncated))
    }

    /// Read the given files from the worktree, index or revision.
    ///
    /// Used by indexed impact checks to lex candidate files; the caller bounds
    /// the candidate list. Non-UTF-8 and missing files are skipped.
    pub fn read_text_files(&self, paths: &[String], side: &GrepSide) -> Result<ReadFiles> {
        if matches!(side, GrepSide::Worktree) {
            return self.read_worktree_text_files(paths);
        }
        let mut out = ReadFiles::default();
        let mut total_bytes = 0usize;
        let mut cat = None;
        for path in paths {
            if total_bytes > 64 * 1024 * 1024 {
                out.truncated = true;
                break;
            }
            if cat.is_none() {
                cat = Some(CatFile::new(&self.path)?);
            }
            let spec = match side {
                GrepSide::Index => format!(":{path}"),
                GrepSide::Revision(rev) => format!("{rev}:{path}"),
                GrepSide::Worktree => unreachable!(),
            };
            let bytes = cat.as_mut().unwrap().read_blob(&spec)?;
            total_bytes += bytes.len();
            if let Ok(source) = String::from_utf8(bytes) {
                out.files.push((path.clone(), source));
            }
        }
        Ok(out)
    }

    /// Worktree reads are independent, so fill the candidate list in parallel.
    /// Collection preserves path order, keeping reference sites deterministic.
    fn read_worktree_text_files(&self, paths: &[String]) -> Result<ReadFiles> {
        let results: Vec<Result<(String, Option<String>, bool)>> = paths
            .par_iter()
            .map(|path| {
                let full = self.path.join(path);
                if fs::metadata(&full)
                    .map(|m| m.len() > 8 * 1024 * 1024)
                    .unwrap_or(true)
                {
                    return Ok((path.clone(), None, true));
                }
                let source = read_worktree(&self.path, path)?;
                Ok((path.clone(), source, false))
            })
            .collect();
        let mut out = ReadFiles::default();
        for result in results {
            let (path, source, truncated) = result?;
            out.truncated |= truncated;
            if let Some(source) = source {
                out.files.push((path, source));
            }
        }
        Ok(out)
    }

    fn count_files(&self, side: &GrepSide) -> Result<usize> {
        let args: Vec<String> = match side {
            // One process lists tracked and untracked files together. The old
            // two-process form cost another git startup per search.
            GrepSide::Worktree => vec![
                "ls-files".to_string(),
                "-z".to_string(),
                "--cached".to_string(),
                "--others".to_string(),
                "--exclude-standard".to_string(),
            ],
            GrepSide::Index => vec![
                "ls-files".to_string(),
                "-z".to_string(),
                "--cached".to_string(),
            ],
            GrepSide::Revision(rev) => vec![
                "ls-tree".to_string(),
                "-r".to_string(),
                "-z".to_string(),
                "--name-only".to_string(),
                rev.clone(),
            ],
        };
        let output = self.git_owned(&args)?;
        Ok(count_nul_tokens(&output.stdout))
    }

    fn manifest_untracked(&self, paths: &[String]) -> Result<Vec<ManifestEntry>> {
        let mut out = Vec::new();
        for path in self.untracked_files(paths)? {
            let full = self.path.join(&path);
            let insertions = match fs::metadata(&full) {
                Ok(metadata) if metadata.len() <= 2 * 1024 * 1024 => {
                    read_worktree(&self.path, &path)?
                        .map(|source| source.lines().count())
                        .unwrap_or(0)
                }
                _ => 0,
            };
            out.push(ManifestEntry {
                status: 'A',
                old_path: None,
                new_path: Some(path),
                insertions,
                deletions: 0,
            });
        }
        Ok(out)
    }

    fn manifest_entries(
        &self,
        base_args: &[String],
        paths: &[String],
    ) -> Result<Vec<ManifestEntry>> {
        let mut name_args = base_args.to_vec();
        name_args.extend([
            "--name-status".to_string(),
            "-z".to_string(),
            "-M".to_string(),
        ]);
        if !paths.is_empty() {
            name_args.push("--".to_string());
            name_args.extend(paths.iter().cloned());
        }
        let name_output = self.git_owned(&name_args)?;

        let mut num_args = base_args.to_vec();
        num_args.extend(["--numstat".to_string(), "-z".to_string(), "-M".to_string()]);
        if !paths.is_empty() {
            num_args.push("--".to_string());
            num_args.extend(paths.iter().cloned());
        }
        let num_output = self.git_owned(&num_args)?;

        let name_entries = parse_name_status(&name_output.stdout)?;
        let counts = parse_numstat(&num_output.stdout);
        let mut out = Vec::with_capacity(name_entries.len());
        for (idx, entry) in name_entries.into_iter().enumerate() {
            let (insertions, deletions) = counts.get(idx).copied().unwrap_or((0, 0));
            out.push(ManifestEntry {
                status: entry.status,
                old_path: entry.old_path,
                new_path: entry.new_path,
                insertions,
                deletions,
            });
        }
        Ok(out)
    }

    /// Shared range construction for manifest/name-only calls.
    fn diff_base_args(
        &self,
        from: &str,
        to: &str,
        merge_base: bool,
    ) -> Result<(Vec<String>, Option<String>)> {
        let worktree = to.eq_ignore_ascii_case("WORKTREE");
        let index = to.eq_ignore_ascii_case("INDEX");
        let mut args: Vec<String> = vec!["diff".to_string()];
        let commit_range;
        if index {
            args.push("--cached".to_string());
            if merge_base {
                args.push(self.merge_base(from, "HEAD")?);
            } else {
                args.push(from.to_string());
            }
            commit_range = None;
        } else if worktree {
            if merge_base {
                args.push(self.merge_base(from, "HEAD")?);
            } else {
                args.push(from.to_string());
            }
            commit_range = None;
        } else if merge_base {
            let base = self.merge_base(from, to)?;
            commit_range = Some(format!("{base}..{to}"));
            args.push(commit_range.clone().unwrap());
        } else {
            commit_range = Some(format!("{from}..{to}"));
            args.push(from.to_string());
            args.push(to.to_string());
        }
        Ok((args, commit_range))
    }

    fn git_owned(&self, args: &[String]) -> Result<std::process::Output> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.path)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .with_context(|| format!("failed to run git {}", args.join(" ")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let first_line = stderr
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("unknown git error");
            bail!("{first_line}");
        }
        Ok(output)
    }
}

struct NameStatusEntry {
    status: char,
    old_path: Option<String>,
    new_path: Option<String>,
}

fn parse_name_status(bytes: &[u8]) -> Result<Vec<NameStatusEntry>> {
    let tokens: Vec<String> = bytes
        .split(|byte| *byte == 0)
        .filter(|token| !token.is_empty())
        .map(|token| String::from_utf8_lossy(token).to_string())
        .collect();
    let mut out = Vec::new();
    let mut idx = 0;
    while idx < tokens.len() {
        let status_text = &tokens[idx];
        idx += 1;
        let Some(status) = status_text.chars().next() else {
            continue;
        };
        if matches!(status, 'R' | 'C') {
            if idx + 1 >= tokens.len() {
                bail!("malformed git name-status rename record");
            }
            out.push(NameStatusEntry {
                status,
                old_path: Some(tokens[idx].clone()),
                new_path: Some(tokens[idx + 1].clone()),
            });
            idx += 2;
        } else {
            let Some(path) = tokens.get(idx).cloned() else {
                bail!("malformed git name-status record");
            };
            idx += 1;
            let old_path = if status == 'A' {
                None
            } else {
                Some(path.clone())
            };
            let new_path = if status == 'D' { None } else { Some(path) };
            out.push(NameStatusEntry {
                status,
                old_path,
                new_path,
            });
        }
    }
    Ok(out)
}

fn parse_numstat(bytes: &[u8]) -> Vec<(usize, usize)> {
    let tokens: Vec<&[u8]> = bytes
        .split(|byte| *byte == 0)
        .filter(|token| !token.is_empty())
        .collect();
    let mut out = Vec::new();
    let mut idx = 0;
    while idx < tokens.len() {
        let token = tokens[idx];
        idx += 1;
        let text = String::from_utf8_lossy(token);
        let mut parts = text.splitn(3, '\t');
        let add = parts.next().unwrap_or("");
        let del = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("");
        // Rename/copy records put an empty path in the first token and the
        // two paths in the following tokens.
        if path.is_empty() && idx + 1 < tokens.len() {
            idx += 2;
        }
        let insertions = add.parse::<usize>().unwrap_or(0);
        let deletions = del.parse::<usize>().unwrap_or(0);
        out.push((insertions, deletions));
    }
    out
}

fn count_nul_tokens(bytes: &[u8]) -> usize {
    bytes
        .split(|byte| *byte == 0)
        .filter(|token| !token.is_empty())
        .count()
}
