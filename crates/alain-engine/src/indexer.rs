//! Build and persist the index in one parallel pass, then index references
//! against the global declaration-name table.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use alain_core::{
    FileRole, Index, IndexedFile, IndexedSymbol, ParseState, RefSite, SkipKind, SkippedFile,
};
use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use rayon::prelude::*;
use sd_core::model::{Language, ParseQuality, Symbol};

use crate::config::{Config, INDEX_DIR, INDEX_FILE};
use crate::git;
use crate::progress::{ProgressEvent, ProgressSink};
use crate::refscan;

struct ParsedFile {
    file: IndexedFile,
    symbols: Vec<Symbol>,
}

struct FileEntry {
    file: IndexedFile,
    symbols: Vec<IndexedSymbol>,
}

fn parsed_entry(parsed: ParsedFile) -> FileEntry {
    let mut source_symbols = parsed.symbols;
    source_symbols.sort_by(|left, right| {
        left.range
            .start_line
            .cmp(&right.range.start_line)
            .then_with(|| left.range.start_column.cmp(&right.range.start_column))
            .then_with(|| left.name.cmp(&right.name))
    });
    let mut symbols = Vec::new();
    for symbol in source_symbols {
        if symbol.name.is_empty() {
            continue;
        }
        symbols.push(IndexedSymbol {
            id: 0,
            uid: symbol.id,
            file_id: 0,
            name: symbol.name.clone(),
            name_lower: symbol.name.to_ascii_lowercase(),
            qualified_name: symbol.qualified_name.clone(),
            qualified_lower: symbol.qualified_name.to_ascii_lowercase(),
            kind: symbol.kind.as_str().to_string(),
            start_line: symbol.range.start_line,
            start_column: symbol.range.start_column,
            end_line: symbol.range.end_line,
            end_column: symbol.range.end_column,
            signature: symbol.signature_text,
            is_public: symbol.is_public,
        });
    }
    FileEntry {
        file: parsed.file,
        symbols,
    }
}

enum FileOutcome {
    Parsed(ParsedFile),
    Skipped(SkippedFile),
}

fn compile_globs(patterns: &[String]) -> Result<Option<GlobSet>> {
    if patterns.is_empty() {
        return Ok(None);
    }
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(Glob::new(pattern).with_context(|| format!("invalid glob `{pattern}`"))?);
    }
    Ok(Some(builder.build()?))
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn mtime_ns(modified: std::io::Result<SystemTime>) -> u64 {
    modified
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0)
}

fn process_file(
    root: &Path,
    path: &str,
    config: &Config,
    include: Option<&GlobSet>,
    exclude: Option<&GlobSet>,
) -> FileOutcome {
    let skipped = |kind, reason: String| {
        FileOutcome::Skipped(SkippedFile {
            path: path.to_string(),
            kind,
            reason,
        })
    };

    let normalized = path.trim_start_matches("./");
    if let Some(include) = include {
        if !include.is_match(normalized) {
            return skipped(SkipKind::Excluded, "does not match index.include".into());
        }
    }
    if let Some(exclude) = exclude {
        if exclude.is_match(normalized) {
            return skipped(SkipKind::Excluded, "matches index.exclude".into());
        }
    }
    if alain_core::is_generated(normalized) || normalized.starts_with(".alain/") {
        return skipped(SkipKind::Generated, "generated or build output".into());
    }
    let Some(language) = Language::from_extension(normalized) else {
        return skipped(
            SkipKind::Unsupported,
            "no parser for this file extension".into(),
        );
    };

    let full = root.join(normalized);
    let metadata = match fs::symlink_metadata(&full) {
        Ok(metadata) => metadata,
        Err(error) => return skipped(SkipKind::Missing, format!("cannot stat file: {error}")),
    };
    if metadata.file_type().is_symlink() {
        return skipped(SkipKind::Symlink, "symlinks are not followed".into());
    }
    if !metadata.is_file() {
        return skipped(SkipKind::ReadError, "not a regular file".into());
    }
    if metadata.len() as usize > config.index.max_file_bytes {
        return skipped(
            SkipKind::TooLarge,
            format!(
                "{} bytes exceeds max_file_bytes {}",
                metadata.len(),
                config.index.max_file_bytes
            ),
        );
    }
    let bytes = match fs::read(&full) {
        Ok(bytes) => bytes,
        Err(error) => return skipped(SkipKind::ReadError, format!("read failed: {error}")),
    };
    if bytes.iter().take(8192).any(|byte| *byte == 0) {
        return skipped(SkipKind::Binary, "contains NUL bytes".into());
    }
    let source = match String::from_utf8(bytes.clone()) {
        Ok(source) => source,
        Err(_) => {
            return skipped(
                SkipKind::NotUtf8,
                "file is not valid UTF-8; parsers need text".into(),
            )
        }
    };
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let unit = sd_lang::parse(language, normalized, &source);
    let parse = if unit.parse_quality == ParseQuality::Degraded {
        ParseState::Degraded
    } else {
        ParseState::Parsed
    };
    let mut warnings = unit.warnings.clone();
    warnings.truncate(8);
    let file = IndexedFile {
        path: normalized.to_string(),
        path_lower: normalized.to_ascii_lowercase(),
        language: language.as_str().to_string(),
        role: FileRole::from_path(normalized),
        parse,
        size: bytes.len() as u64,
        lines: source.lines().count() as u32,
        hash,
        imports: unit.imports,
        warnings,
        source,
        mtime_ns: mtime_ns(metadata.modified()),
    };
    FileOutcome::Parsed(ParsedFile {
        file,
        symbols: unit.symbols,
    })
}

/// Build a cold index and report file-level progress.
pub fn build_with_progress(
    root: &Path,
    config: &Config,
    progress: Option<&dyn ProgressSink>,
) -> Result<Index> {
    let started = Instant::now();
    let files = git::list_files(root)?;
    let include = compile_globs(&config.index.include)?;
    let exclude = compile_globs(&config.index.exclude)?;
    let total = files.len();
    if let Some(progress) = progress {
        progress.emit(ProgressEvent::FilesDiscovered { total });
    }
    let done = AtomicUsize::new(0);
    let report_every = (total / 100).max(1);

    let outcomes: Vec<FileOutcome> = files
        .par_iter()
        .map(|path| {
            let outcome = process_file(root, path, config, include.as_ref(), exclude.as_ref());
            if let Some(progress) = progress {
                let completed = done.fetch_add(1, Ordering::Relaxed) + 1;
                if completed == total || completed % report_every == 0 {
                    progress.emit(ProgressEvent::FilesProcessed {
                        done: completed,
                        total,
                    });
                }
            }
            outcome
        })
        .collect();

    let mut entries = Vec::new();
    let mut skipped: Vec<SkippedFile> = Vec::new();
    for outcome in outcomes {
        match outcome {
            FileOutcome::Parsed(file) => entries.push(parsed_entry(file)),
            FileOutcome::Skipped(skip) => skipped.push(skip),
        }
    }
    assemble_index(root, entries, skipped, progress, started)
}

fn assemble_index(
    root: &Path,
    mut entries: Vec<FileEntry>,
    mut skipped: Vec<SkippedFile>,
    progress: Option<&dyn ProgressSink>,
    started: Instant,
) -> Result<Index> {
    entries.sort_by(|left, right| left.file.path.cmp(&right.file.path));
    skipped.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.kind.as_str().cmp(right.kind.as_str()))
    });

    let mut indexed_files = Vec::with_capacity(entries.len());
    let mut symbols: Vec<IndexedSymbol> = Vec::new();
    for (file_id, entry) in entries.into_iter().enumerate() {
        let mut file_symbols = entry.symbols;
        file_symbols.sort_by(|left, right| {
            left.start_line
                .cmp(&right.start_line)
                .then_with(|| left.start_column.cmp(&right.start_column))
                .then_with(|| left.name.cmp(&right.name))
        });
        for mut symbol in file_symbols {
            if symbol.name.is_empty() {
                continue;
            }
            symbol.id = symbols.len() as u32;
            symbol.file_id = file_id as u32;
            symbols.push(symbol);
        }
        indexed_files.push(entry.file);
    }

    let mut names_set = BTreeSet::new();
    for symbol in &symbols {
        names_set.insert(symbol.name.clone());
    }
    let names: Vec<String> = names_set.into_iter().collect();
    let name_ids: HashMap<String, u32> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (name.clone(), index as u32))
        .collect();

    let reference_total = indexed_files.len();
    if let Some(progress) = progress {
        progress.emit(ProgressEvent::ReferencesStarted {
            total: reference_total,
        });
    }
    let references_done = AtomicUsize::new(0);
    let reference_report_every = (reference_total / 100).max(1);
    let scanned: Vec<Vec<RefSite>> = indexed_files
        .par_iter()
        .enumerate()
        .map(|(file_id, file)| {
            let Some(language) = Language::from_extension(&file.path) else {
                if let Some(progress) = progress {
                    let completed = references_done.fetch_add(1, Ordering::Relaxed) + 1;
                    if completed == reference_total || completed % reference_report_every == 0 {
                        progress.emit(ProgressEvent::ReferencesProcessed {
                            done: completed,
                            total: reference_total,
                        });
                    }
                }
                return Vec::new();
            };
            let sites = refscan::scan(language, &file.source, &name_ids, file_id as u32);
            if let Some(progress) = progress {
                let completed = references_done.fetch_add(1, Ordering::Relaxed) + 1;
                if completed == reference_total || completed % reference_report_every == 0 {
                    progress.emit(ProgressEvent::ReferencesProcessed {
                        done: completed,
                        total: reference_total,
                    });
                }
            }
            sites
        })
        .collect();
    let refs: Vec<RefSite> = scanned.into_iter().flatten().collect();

    let build_ms = started.elapsed().as_millis() as u64;
    let head = git::current_head_or_empty(root);
    let index = Index::from_parts(
        root.to_string_lossy().to_string(),
        head,
        unix_ms(),
        build_ms,
        indexed_files,
        symbols,
        refs,
        names,
        skipped,
        Vec::new(),
    );
    Ok(index)
}

/// Update an existing index. Unchanged files are reused; only dirty or
/// newly discovered files are parsed. References and the name table are rebuilt
/// because a declaration change can alter references from every file.
pub fn update_with_progress(
    root: &Path,
    config: &Config,
    previous: &Index,
    dirty: &BTreeSet<String>,
    progress: Option<&dyn ProgressSink>,
) -> Result<Index> {
    if dirty.contains(".alain.toml") {
        return build_with_progress(root, config, progress);
    }
    let started = Instant::now();
    let files = git::list_files(root)?;
    let include = compile_globs(&config.index.include)?;
    let exclude = compile_globs(&config.index.exclude)?;

    let mut previous_symbols: HashMap<u32, Vec<IndexedSymbol>> = HashMap::new();
    for symbol in &previous.symbols {
        previous_symbols
            .entry(symbol.file_id)
            .or_default()
            .push(symbol.clone());
    }
    let previous_by_path: HashMap<&str, (u32, &IndexedFile)> = previous
        .files
        .iter()
        .enumerate()
        .map(|(file_id, file)| (file.path.as_str(), (file_id as u32, file)))
        .collect();

    let mut entries: Vec<FileEntry> = Vec::new();
    let mut to_process: Vec<&String> = Vec::new();
    for path in &files {
        let mut reused = false;
        if !dirty.contains(path) {
            if let Some(&(file_id, old)) = previous_by_path.get(path.as_str()) {
                if let Ok(metadata) = fs::symlink_metadata(root.join(path)) {
                    if metadata.file_type().is_file()
                        && metadata.len() == old.size
                        && mtime_ns(metadata.modified()) == old.mtime_ns
                    {
                        entries.push(FileEntry {
                            file: old.clone(),
                            symbols: previous_symbols.get(&file_id).cloned().unwrap_or_default(),
                        });
                        reused = true;
                    }
                }
            }
        }
        if !reused {
            to_process.push(path);
        }
    }

    let outcomes: Vec<FileOutcome> = to_process
        .par_iter()
        .map(|path| process_file(root, path, config, include.as_ref(), exclude.as_ref()))
        .collect();
    let mut skipped: Vec<SkippedFile> = Vec::new();
    for outcome in outcomes {
        match outcome {
            FileOutcome::Parsed(file) => entries.push(parsed_entry(file)),
            FileOutcome::Skipped(skip) => skipped.push(skip),
        }
    }
    assemble_index(root, entries, skipped, progress, started)
}

pub fn index_path(root: &Path) -> std::path::PathBuf {
    root.join(INDEX_FILE)
}

pub fn save(root: &Path, index: &Index) -> Result<()> {
    let dir = root.join(INDEX_DIR);
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    let final_path = index_path(root);
    let temp_path = dir.join("index.bin.tmp");
    {
        let file = fs::File::create(&temp_path)
            .with_context(|| format!("failed to create {}", temp_path.display()))?;
        let mut writer = BufWriter::new(file);
        bincode::serialize_into(&mut writer, index)
            .with_context(|| format!("failed to serialize index to {}", temp_path.display()))?;
        writer.flush()?;
    }
    fs::rename(&temp_path, &final_path)
        .with_context(|| format!("failed to move index into {}", final_path.display()))?;
    let status_path = root.join(crate::config::STATUS_FILE);
    let status = serde_json::to_vec_pretty(&index.summary())?;
    fs::write(&status_path, status)
        .with_context(|| format!("failed to write {}", status_path.display()))?;
    Ok(())
}

pub fn load(root: &Path) -> Result<Index> {
    let path = index_path(root);
    let bytes = fs::read(&path)
        .with_context(|| format!("no index at {}; run `alain index`", path.display()))?;
    let mut index: Index = bincode::deserialize(&bytes)
        .with_context(|| format!("failed to decode index {}", path.display()))?;
    if index.version != alain_core::INDEX_VERSION {
        anyhow::bail!(
            "index format {} is not supported by this version (expected {}); run `alain index`",
            index.version,
            alain_core::INDEX_VERSION
        );
    }
    index.finish();
    Ok(index)
}
