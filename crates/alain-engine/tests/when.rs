//! End-to-end semantic history (`alain when`) tests.
//!
//! These call the real history index and the incremental semantic store. They
//! are deliberately about identity and missing evidence, not about token size.

use std::fs;
use std::path::Path;
use std::process::Command;

use alain_core::{EvidenceStrength, WhenResponse};
use alain_engine::Repo;
use tempfile::TempDir;

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "History Test")
        .env("GIT_AUTHOR_EMAIL", "history@example.test")
        .env("GIT_COMMITTER_NAME", "History Test")
        .env("GIT_COMMITTER_EMAIL", "history@example.test")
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

fn history_repo(root: &Path) -> Repo {
    let repo = Repo::open(root).unwrap();
    repo.build_history_index(false).unwrap();
    repo
}

fn find_event<'a>(
    response: &'a WhenResponse,
    change: &str,
    expression: &str,
) -> &'a alain_core::WhenEvent {
    response
        .events
        .iter()
        .find(|event| {
            event.change == change
                && (event.new_expression.as_deref() == Some(expression)
                    || event.old_expression.as_deref() == Some(expression))
        })
        .unwrap_or_else(|| panic!("missing {change} event for {expression}: {response:#?}"))
}

const CONDITION_OLD: &str = "export function f(a: number) {\n  if (a > 1) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\n";
const CONDITION_NEW: &str = "export function f(a: number) {\n  if (a > 2) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\n";

#[test]
fn condition_history_links_introduction_and_expression_change() {
    let temp = init_repo();
    let root = temp.path();
    write(root, "src/retry.ts", CONDITION_OLD);
    commit(root, "base condition");
    write(root, "src/retry.ts", CONDITION_NEW);
    commit(root, "change threshold");
    let repo = history_repo(root);

    let response = repo
        .when("a > 1", Some("src/retry.ts"), 100, false)
        .unwrap();
    assert_eq!(response.kind, "condition");
    assert_eq!(response.match_mode, "exact");
    assert_eq!(response.introductions.len(), 1);
    let introduction = &response.introductions[0];
    assert_eq!(introduction.event, "introduced");
    assert_eq!(introduction.commit.subject, "base condition");
    assert_eq!(introduction.new_expression.as_deref(), Some("a > 1"));
    assert_eq!(introduction.new_enclosing.as_deref(), Some("f"));
    assert_eq!(introduction.evidence, EvidenceStrength::Confirmed);

    let modified = find_event(&response, "modify", "a > 2");
    assert_eq!(modified.commit.subject, "change threshold");
    assert_eq!(modified.old_expression.as_deref(), Some("a > 1"));
    assert_eq!(modified.new_expression.as_deref(), Some("a > 2"));
    assert_eq!(modified.evidence, EvidenceStrength::Confirmed);
    assert!(
        !modified.hunks.is_empty(),
        "condition change should carry a bounded hunk"
    );
    assert!(modified.hunks.iter().any(|hunk| {
        hunk.removed.iter().any(|line| line.contains("a > 1"))
            && hunk.added.iter().any(|line| line.contains("a > 2"))
    }));
    assert!(!modified.commit.author_name.is_empty());
    assert!(!modified.commit.date.is_empty());
    assert_eq!(response.coverage.commits_processed, 2);
    assert!(response.coverage.semantic_index_saved);

    // The second query reuses the incremental cache.
    let second = repo
        .when("a > 2", Some("src/retry.ts"), 100, false)
        .unwrap();
    assert_eq!(second.coverage.commits_processed, 0);
    assert!(second.coverage.semantic_index_found);
    assert_eq!(second.introductions.len(), 1);
    assert_eq!(second.introductions[0].commit.subject, "base condition");
}

#[test]
fn identical_conditions_in_different_branches_are_two_histories() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        "export function f(a: number, x: number) {\n  if (a > 0) {\n    if (x > 0) {\n      return 1;\n    } else {\n      return 2;\n    }\n  } else {\n    if (x > 0) {\n      return 3;\n    } else {\n      return 4;\n    }\n  }\n  return 0;\n}\n",
    );
    commit(root, "two identical conditions");
    write(
        root,
        "src/retry.ts",
        "export function f(a: number, x: number) {\n  if (a > 0) {\n    if (x > 1) {\n      return 1;\n    } else {\n      return 2;\n    }\n  } else {\n    if (x > 0) {\n      return 3;\n    } else {\n      return 4;\n    }\n  }\n  return 0;\n}\n",
    );
    commit(root, "change one branch");
    let repo = history_repo(root);

    let response = repo
        .when("x > 0", Some("src/retry.ts"), 100, false)
        .unwrap();
    assert_eq!(response.kind, "condition");
    assert_eq!(
        response.introductions.len(),
        2,
        "the two branch conditions are distinct histories: {response:#?}"
    );
    let branches: Vec<&[String]> = response
        .introductions
        .iter()
        .map(|event| event.new_branch_path.as_slice())
        .collect();
    assert!(branches.contains(&["if:then".to_string()].as_slice()));
    assert!(branches.contains(&["if:else".to_string()].as_slice()));
    assert!(response
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("matching histories were found")));
    assert_eq!(
        response
            .events
            .iter()
            .filter(|event| event.change == "modify")
            .count(),
        1
    );
}

#[test]
fn inserting_a_condition_above_does_not_relabel_later_history() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        "export function f(a: number, b: number) {\n  if (a > 1) {\n    return 1;\n  } else {\n    return 0;\n  }\n  if (b > 2) {\n    return 2;\n  } else {\n    return 0;\n  }\n}\n",
    );
    commit(root, "base conditions");
    write(
        root,
        "src/retry.ts",
        "export function f(a: number, b: number) {\n  if (a > 0) {\n    return 0;\n  } else {\n    return 0;\n  }\n  if (a > 1) {\n    return 1;\n  } else {\n    return 0;\n  }\n  if (b > 2) {\n    return 2;\n  } else {\n    return 0;\n  }\n}\n",
    );
    commit(root, "insert condition above");
    let repo = history_repo(root);

    let existing = repo
        .when("a > 1", Some("src/retry.ts"), 100, false)
        .unwrap();
    assert_eq!(existing.events.len(), 1, "{existing:#?}");
    assert_eq!(existing.events[0].change, "add");
    assert_eq!(existing.events[0].commit.subject, "base conditions");

    let inserted = repo
        .when("a > 0", Some("src/retry.ts"), 100, false)
        .unwrap();
    assert_eq!(inserted.introductions.len(), 1);
    assert_eq!(
        inserted.introductions[0].commit.subject,
        "insert condition above"
    );
}

#[test]
fn a_moved_condition_keeps_its_history_and_is_inferred() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        "export function f(a: number) {\n  if (a > 0) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\nexport function g(a: number) {\n  return a;\n}\n",
    );
    commit(root, "condition in f");
    write(
        root,
        "src/retry.ts",
        "export function f(a: number) {\n  return a;\n}\nexport function g(a: number) {\n  if (a > 0) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\n",
    );
    commit(root, "move condition to g");
    let repo = history_repo(root);

    let response = repo
        .when("a > 0", Some("src/retry.ts"), 100, false)
        .unwrap();
    assert_eq!(response.introductions.len(), 1, "{response:#?}");
    assert_eq!(response.introductions[0].commit.subject, "condition in f");
    assert_eq!(
        response.introductions[0].new_enclosing.as_deref(),
        Some("f")
    );
    let moved = response
        .events
        .iter()
        .find(|event| event.change == "move")
        .expect("move event");
    assert_eq!(moved.evidence, EvidenceStrength::Inferred);
    assert_eq!(moved.old_enclosing.as_deref(), Some("f"));
    assert_eq!(moved.new_enclosing.as_deref(), Some("g"));
    assert!(
        moved
            .match_evidence
            .iter()
            .any(|token| token == "different_scope")
            || moved.event == "changed"
    );
}

#[test]
fn path_query_follows_file_renames_through_the_history_directory() {
    let temp = init_repo();
    let root = temp.path();
    write(root, "src/old.ts", CONDITION_OLD);
    commit(root, "base condition");
    git(root, &["mv", "src/old.ts", "src/new.ts"]);
    commit(root, "rename retry file");
    let repo = history_repo(root);

    let response = repo.when("a > 1", Some("src/new.ts"), 100, false).unwrap();
    assert_eq!(response.introductions.len(), 1, "{response:#?}");
    assert_eq!(response.introductions[0].commit.subject, "base condition");
    assert!(response.paths.iter().any(|path| path == "src/old.ts"));
    assert!(response.paths.iter().any(|path| path == "src/new.ts"));
}

#[test]
fn merge_commits_are_not_semantically_counted_twice() {
    let temp = init_repo();
    let root = temp.path();
    write(root, "src/retry.ts", CONDITION_OLD);
    commit(root, "base condition");
    git(root, &["checkout", "-qb", "feature"]);
    write(root, "src/retry.ts", CONDITION_NEW);
    commit(root, "feature condition");
    git(root, &["checkout", "-q", "main"]);
    write(root, "README.md", "# Retry\n");
    commit(root, "main readme");
    git(
        root,
        &["merge", "--no-ff", "-m", "merge feature", "feature"],
    );
    let repo = history_repo(root);

    let response = repo
        .when("a > 2", Some("src/retry.ts"), 100, false)
        .unwrap();
    assert!(response
        .events
        .iter()
        .all(|event| event.commit.subject != "merge feature"));
    assert!(response
        .events
        .iter()
        .any(|event| event.commit.subject == "feature condition"));
    assert!(
        response.coverage.merge_commits_skipped >= 1,
        "{:#?}",
        response.coverage
    );
    assert!(response
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("merge commit")));
}

#[test]
fn a_squash_style_commit_links_an_inferred_pull_request() {
    let temp = init_repo();
    let root = temp.path();
    write(root, "src/retry.ts", CONDITION_OLD);
    commit(root, "base condition");
    write(root, "src/retry.ts", CONDITION_NEW);
    commit(root, "retry threshold (#7)");
    let repo = history_repo(root);

    let response = repo
        .when("a > 2", Some("src/retry.ts"), 100, false)
        .unwrap();
    let changed = find_event(&response, "modify", "a > 2");
    let pull_request = changed
        .pull_request
        .as_ref()
        .expect("inferred pull request from squash subject");
    assert_eq!(pull_request.evidence, EvidenceStrength::Inferred);
    assert!(pull_request.source.starts_with("inferred"));
}

#[test]
fn no_history_index_is_an_actionable_error() {
    let temp = init_repo();
    let root = temp.path();
    write(root, "src/retry.ts", CONDITION_OLD);
    commit(root, "base condition");
    let repo = Repo::open(root).unwrap();
    let error = repo
        .when("a > 1", Some("src/retry.ts"), 100, false)
        .expect_err("when needs a history index");
    assert!(
        error.to_string().contains("history index"),
        "unexpected error: {error:#}"
    );
}

#[test]
fn an_unreadable_semantic_cache_is_reported_and_rebuilt() {
    let temp = init_repo();
    let root = temp.path();
    write(root, "src/retry.ts", CONDITION_OLD);
    commit(root, "base condition");
    write(root, "src/retry.ts", CONDITION_NEW);
    commit(root, "change threshold");
    let repo = history_repo(root);
    fs::write(
        root.join(alain_engine::SEMANTIC_FILE),
        b"not a semantic history index",
    )
    .unwrap();

    let response = repo
        .when("a > 2", Some("src/retry.ts"), 100, false)
        .unwrap();
    assert!(response.coverage.semantic_index_rebuilt);
    assert!(!response.coverage.semantic_index_found);
    assert!(response
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("could not be loaded")));
    assert!(response
        .events
        .iter()
        .any(|event| event.commit.subject == "change threshold"));
}

#[test]
fn missing_pr_metadata_is_unknown_not_invented() {
    let temp = init_repo();
    let root = temp.path();
    write(root, "src/retry.ts", CONDITION_OLD);
    commit(root, "base condition");
    write(root, "src/retry.ts", CONDITION_NEW);
    commit(root, "change threshold without a PR");
    let repo = history_repo(root);

    let response = repo
        .when("a > 2", Some("src/retry.ts"), 100, false)
        .unwrap();
    let changed = find_event(&response, "modify", "a > 2");
    assert!(changed.pull_request.is_none());
    assert!(response.coverage.commits_without_pull_request >= 1);
    assert!(response
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("no linked PR metadata")));
}

#[test]
fn unsupported_condition_languages_are_explicit_unknown_coverage() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.py",
        "def retry(amount):\n    if amount > 1:\n        return 1\n    return 0\n",
    );
    commit(root, "python base");
    write(
        root,
        "src/retry.py",
        "def retry(amount):\n    if amount > 2:\n        return 1\n    return 0\n",
    );
    commit(root, "python threshold");
    let repo = history_repo(root);

    let response = repo
        .when("amount > 2", Some("src/retry.py"), 100, false)
        .unwrap();
    assert_eq!(response.kind, "not_found");
    assert!(response.events.is_empty());
    assert!(response.coverage.condition_files_unsupported >= 1);
    assert!(response
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("Condition extraction did not scan")));

    // Symbol history still works for a language without condition extraction.
    let symbol = repo
        .when("retry", Some("src/retry.py"), 100, false)
        .unwrap();
    assert_eq!(symbol.kind, "symbol");
    assert!(symbol.events.iter().any(|event| event.change == "add"));
}

#[test]
fn field_history_follows_add_type_change_and_rename() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/data.rs",
        "pub struct Config {\n    pub retries: u64,\n}\n",
    );
    commit(root, "add config field");
    write(
        root,
        "src/data.rs",
        "pub struct Config {\n    pub retries: u32,\n}\n",
    );
    commit(root, "narrow retry counter");
    write(
        root,
        "src/data.rs",
        "pub struct Config {\n    pub attempts: u32,\n}\n",
    );
    commit(root, "rename retry counter");
    let repo = history_repo(root);

    let response = repo
        .when("retries", Some("src/data.rs"), 100, false)
        .unwrap();
    assert_eq!(response.kind, "symbol");
    assert_eq!(response.introductions.len(), 1);
    assert_eq!(response.introductions[0].commit.subject, "add config field");
    assert!(response
        .events
        .iter()
        .any(|event| event.change == "modify" && event.commit.subject == "narrow retry counter"));
    assert!(response
        .events
        .iter()
        .any(|event| event.change == "rename" && event.commit.subject == "rename retry counter"));

    let renamed = repo
        .when("attempts", Some("src/data.rs"), 100, false)
        .unwrap();
    assert_eq!(renamed.introductions.len(), 1);
    assert_eq!(renamed.introductions[0].commit.subject, "add config field");
}

#[test]
fn no_path_only_searches_the_cache_unless_all_is_requested() {
    let temp = init_repo();
    let root = temp.path();
    write(root, "src/retry.ts", CONDITION_OLD);
    commit(root, "base condition");
    write(root, "src/retry.ts", CONDITION_NEW);
    commit(root, "change threshold");
    let repo = history_repo(root);

    let cached = repo.when("a > 2", None, 100, false).unwrap();
    assert_eq!(cached.kind, "not_found");
    assert!(cached
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("No --path was given")));

    let full = repo.when("a > 2", None, 100, true).unwrap();
    assert_eq!(full.kind, "condition");
    assert_eq!(full.introductions.len(), 1);
    assert!(full
        .events
        .iter()
        .any(|event| event.commit.subject == "change threshold"));
}

#[test]
fn shallow_history_marks_introduction_unknown() {
    let source = init_repo();
    let source_root = source.path();
    write(source_root, "src/retry.ts", CONDITION_OLD);
    commit(source_root, "base condition");
    write(source_root, "src/retry.ts", CONDITION_NEW);
    commit(source_root, "change threshold");

    let clone_parent = TempDir::new().unwrap();
    let clone_path = clone_parent.path().join("shallow");
    let url = format!("file://{}", source_root.display());
    let output = Command::new("git")
        .args(["clone", "-q", "--depth", "1", &url])
        .arg(&clone_path)
        .output()
        .expect("git clone");
    assert!(
        output.status.success(),
        "shallow clone failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let repo = Repo::open(&clone_path).unwrap();
    repo.build_history_index(false).unwrap();
    let response = repo
        .when("a > 2", Some("src/retry.ts"), 100, false)
        .unwrap();
    assert!(response.coverage.shallow_history);
    assert_eq!(response.introductions.len(), 1);
    assert_eq!(
        response.introductions[0].evidence,
        EvidenceStrength::Unknown
    );
    assert!(response.introductions[0]
        .match_evidence
        .iter()
        .any(|token| token == "shallow_history"));
    assert!(response
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("shallow")));
}
