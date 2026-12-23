//! Alain's projection of cdiff condition deltas.
//!
//! The condition layer is additive: symbols still change as before, while
//! `conditions` carries runtime predicates with honest evidence labels and
//! `condition_coverage` says which languages were scanned.

use std::fs;
use std::path::Path;
use std::process::Command;

use alain_core::{ContextRequest, EvidenceStrength, RevisionSpec};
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
    git(root, &["config", "user.email", "conditions@example.test"]);
    git(root, &["config", "user.name", "Alain Conditions"]);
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

const TWO_BRANCHES_OLD: &str = r#"export function f(a: number, x: number) {
  if (a > 0) {
    if (x > 0) {
      return 1;
    } else {
      return 2;
    }
  } else {
    if (x > 0) {
      return 3;
    } else {
      return 4;
    }
  }
  return 0;
}
"#;

const TWO_BRANCHES_NEW: &str = r#"export function f(a: number, x: number) {
  if (a > 0) {
    if (x > 1) {
      return 1;
    } else {
      return 2;
    }
  } else {
    if (x > 0) {
      return 3;
    } else {
      return 4;
    }
  }
  return 0;
}
"#;

#[test]
fn identical_conditions_in_different_branches_change_only_the_edited_branch() {
    let temp = init_repo();
    let root = temp.path();
    write(root, "src/retry.ts", TWO_BRANCHES_OLD);
    commit(root, "two branches");
    write(root, "src/retry.ts", TWO_BRANCHES_NEW);

    let repo = Repo::open(root).unwrap();
    let summary = repo.changed(&RevisionSpec::Worktree).unwrap();
    assert_eq!(summary.condition_count, 1);
    let condition = &summary.conditions[0];
    assert_eq!(condition.change, "modify");
    assert_eq!(condition.condition_kind, "if");
    assert_eq!(condition.evidence, EvidenceStrength::Confirmed);
    assert_eq!(condition.old.as_ref().unwrap().expression, "x > 0");
    assert_eq!(condition.new.as_ref().unwrap().expression, "x > 1");
    assert_eq!(
        condition.new.as_ref().unwrap().branch_path,
        vec!["if:then".to_string()]
    );
    assert_eq!(
        condition.new.as_ref().unwrap().enclosing.as_deref(),
        Some("f")
    );
    assert!(condition
        .match_evidence
        .iter()
        .any(|token| token == "expression_changed"));
    let coverage = summary.condition_coverage.as_ref().unwrap();
    assert!(coverage.nodes_old >= 3);
    assert!(coverage.nodes_new >= 3);
    assert_eq!(coverage.files_unsupported, 0);
}

#[test]
fn inserting_a_condition_above_does_not_relabel_existing_conditions() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        "export function f(a: number, b: number) {\n  if (a > 1) {\n    return 1;\n  } else {\n    return 0;\n  }\n  if (b > 2) {\n    return 2;\n  } else {\n    return 0;\n  }\n}\n",
    );
    commit(root, "base");
    write(
        root,
        "src/retry.ts",
        "export function f(a: number, b: number) {\n  if (a > 0) {\n    return 0;\n  } else {\n    return 0;\n  }\n  if (a > 1) {\n    return 1;\n  } else {\n    return 0;\n  }\n  if (b > 2) {\n    return 2;\n  } else {\n    return 0;\n  }\n}\n",
    );

    let repo = Repo::open(root).unwrap();
    let summary = repo.changed(&RevisionSpec::Worktree).unwrap();
    assert_eq!(summary.condition_count, 1);
    let condition = &summary.conditions[0];
    assert_eq!(condition.change, "add");
    assert_eq!(condition.expression, "a > 0");
    assert!(summary.conditions.iter().all(|item| item.change == "add"));
}

#[test]
fn a_moved_condition_is_inferred_not_confirmed() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        "export function f(a: number) {\n  if (a > 0) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\nexport function g(a: number) {\n  return a;\n}\n",
    );
    commit(root, "base");
    write(
        root,
        "src/retry.ts",
        "export function f(a: number) {\n  return a;\n}\nexport function g(a: number) {\n  if (a > 0) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\n",
    );

    let repo = Repo::open(root).unwrap();
    let summary = repo.changed(&RevisionSpec::Worktree).unwrap();
    let condition = summary
        .conditions
        .iter()
        .find(|condition| condition.change == "move")
        .expect("condition move");
    assert_eq!(condition.evidence, EvidenceStrength::Inferred);
    assert!(condition
        .match_evidence
        .iter()
        .any(|token| token == "different_scope"));
    assert_eq!(
        condition.old.as_ref().unwrap().enclosing.as_deref(),
        Some("f")
    );
    assert_eq!(
        condition.new.as_ref().unwrap().enclosing.as_deref(),
        Some("g")
    );
}

#[test]
fn an_ambiguous_condition_delta_is_unknown() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        "export function f(a: number) {\n  if (a > 0) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\n",
    );
    commit(root, "base");
    write(
        root,
        "src/retry.ts",
        "export function f(a: number) {\n  if (a > 0) {\n    return 0;\n  } else {\n    return 0;\n  }\n  if (a > 0) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\n",
    );

    let repo = Repo::open(root).unwrap();
    let summary = repo.changed(&RevisionSpec::Worktree).unwrap();
    assert_eq!(summary.condition_count, 1);
    let condition = &summary.conditions[0];
    assert_eq!(condition.change, "add");
    assert!(condition.ambiguous);
    assert_eq!(
        condition.ambiguous_reason.as_deref(),
        Some("duplicate_signature")
    );
    assert_eq!(condition.evidence, EvidenceStrength::Unknown);
    assert!(condition
        .match_evidence
        .iter()
        .any(|token| token == "ambiguous_candidates"));
}

#[test]
fn unsupported_language_condition_coverage_is_explicit() {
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

    let repo = Repo::open(root).unwrap();
    let summary = repo.changed(&RevisionSpec::Worktree).unwrap();
    assert_eq!(summary.condition_count, 0);
    assert!(summary.conditions.is_empty());
    let coverage = summary.condition_coverage.as_ref().unwrap();
    assert_eq!(coverage.files_unsupported, 1);
    assert!(coverage
        .supported_languages
        .iter()
        .any(|language| language == "typescript"));
    assert!(!coverage
        .supported_languages
        .iter()
        .any(|language| language == "python"));

    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "retry".into(),
        revision: Some(RevisionSpec::Worktree),
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert!(response
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("not scanned for conditions")));
    assert!(response.evidence.unknown >= 1);
}

#[test]
fn a_removed_condition_is_projected_as_remove() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        "export function f(a: number) {\n  if (a > 0) {\n    return 1;\n  } else {\n    return 0;\n  }\n}\n",
    );
    commit(root, "base");
    write(
        root,
        "src/retry.ts",
        "export function f(a: number) {\n  return 0;\n}\n",
    );

    let repo = Repo::open(root).unwrap();
    let summary = repo.changed(&RevisionSpec::Worktree).unwrap();
    let condition = summary
        .conditions
        .iter()
        .find(|condition| condition.change == "remove")
        .expect("condition removal");
    assert_eq!(condition.expression, "a > 0");
    assert_eq!(condition.condition_kind, "if");
    assert!(condition.new.is_none());
    assert_eq!(condition.evidence, EvidenceStrength::Confirmed);
}
