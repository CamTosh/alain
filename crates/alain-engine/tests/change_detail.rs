//! cdiff detail projection: aspects, signatures, match evidence and hunks.
//!
//! These tests use synthetic repositories. They assert what the engine can
//! honestly expose today: the changed enclosing declaration, its before/after
//! signature and the changed lines. They do not assert a condition identity;
//! conditions are not entities until cdiff extracts them.

use std::fs;
use std::path::Path;
use std::process::Command;

use alain_core::{ChangedSummary, ChangedSymbolSummary, RevisionSpec};
use alain_engine::Repo;
use tempfile::TempDir;

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo() -> TempDir {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "detail@example.test"]);
    git(root, &["config", "user.name", "Alain Detail"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    temp
}

fn write(root: &Path, path: &str, source: &str) {
    let full = root.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, source).unwrap();
}

fn commit(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", message]);
}

fn changed(root: &Path) -> ChangedSummary {
    let repo = Repo::open(root).unwrap();
    repo.changed(&RevisionSpec::Worktree).unwrap()
}

fn symbol<'a>(summary: &'a ChangedSummary, name: &str) -> &'a ChangedSymbolSummary {
    summary
        .symbols
        .iter()
        .find(|symbol| symbol.name == name)
        .unwrap_or_else(|| {
            panic!(
                "missing changed symbol `{name}`; have: {:?}",
                summary
                    .symbols
                    .iter()
                    .map(|symbol| symbol.name.as_str())
                    .collect::<Vec<_>>()
            )
        })
}

#[test]
fn field_type_change_exposes_the_signature_before_and_after() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/data.rs",
        "pub struct Config {\n    pub retries: u64,\n}\n",
    );
    commit(root, "base config");
    write(
        root,
        "src/data.rs",
        "pub struct Config {\n    pub retries: u32,\n}\n",
    );

    let summary = changed(root);
    let field = symbol(&summary, "retries");
    assert_eq!(field.kind, "field");
    assert_eq!(field.change, "modify");
    assert!(field.aspects.iter().any(|aspect| aspect == "signature"));
    assert_eq!(field.signature_before.as_deref(), Some("pub retries: u64"));
    assert_eq!(field.signature_after.as_deref(), Some("pub retries: u32"));
    assert!(field
        .match_evidence
        .iter()
        .any(|token| token == "signature_changed"));

    let hunk = field.hunks.first().expect("field change hunk");
    assert!(hunk.removed.iter().any(|line| line.contains("u64")));
    assert!(hunk.added.iter().any(|line| line.contains("u32")));
    assert_eq!(hunk.old.map(|range| range.start_line), Some(2));
    assert_eq!(hunk.new.map(|range| range.start_line), Some(2));
}

#[test]
fn condition_change_exposes_a_body_aspect_evidence_and_hunk() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        r#"export function retryBilling(amount: number) {
  if (amount > 100) {
    return amount;
  }
  return 0;
}
"#,
    );
    commit(root, "base retry");
    write(
        root,
        "src/retry.ts",
        r#"export function retryBilling(amount: number) {
  if (amount > 50) {
    return amount;
  }
  return 0;
}
"#,
    );

    let summary = changed(root);
    let function = symbol(&summary, "retryBilling");
    assert_eq!(function.kind, "function");
    assert_eq!(function.change, "modify");
    assert_eq!(function.aspects, vec!["body".to_string()]);
    assert!(function
        .match_evidence
        .iter()
        .any(|token| token == "body_changed"));

    let hunk = function.hunks.first().expect("condition hunk");
    assert!(
        hunk.removed
            .iter()
            .any(|line| line.contains("amount > 100")),
        "old condition line must be present: {:?}",
        hunk.removed
    );
    assert!(
        hunk.added.iter().any(|line| line.contains("amount > 50")),
        "new condition line must be present: {:?}",
        hunk.added
    );
    assert!(hunk.old.is_some() && hunk.new.is_some());
    assert!(!function.hunks_truncated);
    // The exposure is still declaration-level. No condition entity exists yet.
    assert!(summary
        .symbols
        .iter()
        .all(|symbol| symbol.kind != "condition"));
}

#[test]
fn field_add_remove_and_rename_still_work() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/data.rs",
        "pub struct Config {\n    pub retries: u64,\n    pub timeout: u32,\n    pub legacy: bool,\n}\n",
    );
    commit(root, "base config");
    write(
        root,
        "src/data.rs",
        "pub struct Config {\n    pub retries: u64,\n    pub flush_interval: u32,\n    pub batch_size: usize,\n}\n",
    );

    let summary = changed(root);

    let renamed = symbol(&summary, "flush_interval");
    assert_eq!(renamed.kind, "field");
    assert_eq!(renamed.change, "rename");
    assert_eq!(renamed.renamed_from.as_deref(), Some("timeout"));
    let hunk = renamed.hunks.first().expect("rename hunk");
    assert!(hunk.removed.iter().any(|line| line.contains("timeout")));
    assert!(hunk
        .added
        .iter()
        .any(|line| line.contains("flush_interval")));

    let added = symbol(&summary, "batch_size");
    assert_eq!(added.kind, "field");
    assert_eq!(added.change, "add");
    assert!(added
        .hunks
        .iter()
        .flat_map(|hunk| hunk.added.iter())
        .any(|line| line.contains("batch_size")));

    let removed = symbol(&summary, "legacy");
    assert_eq!(removed.kind, "field");
    assert_eq!(removed.change, "remove");
    assert!(removed
        .hunks
        .iter()
        .flat_map(|hunk| hunk.removed.iter())
        .any(|line| line.contains("legacy")));
}

#[test]
fn enum_variant_changes_are_reported_as_an_enum_modify_only() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/data.rs",
        "pub enum Mode {\n    Fast,\n    Safe,\n}\n",
    );
    commit(root, "base enum");
    write(
        root,
        "src/data.rs",
        "pub enum Mode {\n    Fast,\n    Safe,\n    Turbo,\n}\n",
    );

    let summary = changed(root);
    let enumeration = symbol(&summary, "Mode");
    assert_eq!(enumeration.kind, "enum");
    assert_eq!(enumeration.change, "modify");
    assert!(enumeration.aspects.iter().any(|aspect| aspect == "body"));
    assert!(enumeration
        .hunks
        .iter()
        .flat_map(|hunk| hunk.added.iter())
        .any(|line| line.contains("Turbo")));

    // cdiff 0.3.2 does not report the variant as a separate symbol. Alain must
    // not invent one, and must not claim the variant was added as an entity.
    assert!(summary.symbols.iter().all(|symbol| symbol.name != "Turbo"));
    assert!(summary
        .symbols
        .iter()
        .all(|symbol| symbol.kind != "enum_variant"));
}
