//! Adversarial evidence cases.
//!
//! These are product requirements, not just parser checks: Alain must say when
//! a relation is lexical, inferred or unknown, and must not turn relevance into
//! certainty.

use std::fs;
use std::path::Path;
use std::process::Command;

use alain_core::{ContextRequest, EvidenceStrength, RevisionSpec};
use alain_engine::Repo;
use tempfile::TempDir;

fn git(repo: &Path, name: &str, email: &str, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo() -> TempDir {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(
        root,
        "Test",
        "test@example.test",
        &["init", "-q", "-b", "main"],
    );
    git(
        root,
        "Test",
        "test@example.test",
        &["config", "commit.gpgsign", "false"],
    );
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
    git(root, "Test", "test@example.test", &["add", "-A"]);
    git(
        root,
        "Test",
        "test@example.test",
        &["commit", "-q", "-m", message],
    );
}

fn retry_repo() -> TempDir {
    let temp = init_repo();
    write(
        temp.path(),
        "src/retry.ts",
        "export function retryBilling(amount: number) {\n  return amount;\n}\n",
    );
    write(
        temp.path(),
        "src/use.ts",
        "import { retryBilling } from \"./retry\";\nexport const value = retryBilling(10);\n",
    );
    commit(temp.path(), "initial retry billing");
    temp
}

#[test]
fn same_named_declarations_are_lexical_collisions_not_resolved_edges() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/a.ts",
        "export function getUser() { return 1; }\n",
    );
    write(
        root,
        "src/b.ts",
        "export function getUser() { return 2; }\n",
    );
    write(
        root,
        "src/use.ts",
        "import { getUser } from \"./a\";\nexport const x = getUser();\n",
    );
    commit(root, "two getUser declarations");
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();

    let refs = repo.refs(&index, "getUser", 50).unwrap();
    assert_eq!(refs.definitions.len(), 2);
    assert!(refs
        .definitions
        .iter()
        .all(|definition| definition.evidence == EvidenceStrength::Confirmed));
    assert!(refs
        .sites
        .iter()
        .all(|site| site.evidence == EvidenceStrength::Lexical));
    assert!(refs
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("same-named declarations share sites")));
    assert!(refs.evidence.confirmed >= 2);
    assert!(refs.evidence.lexical >= 2);

    let impact = repo.impact(&index, "getUser").unwrap();
    assert!(impact
        .consumers
        .iter()
        .any(|file| file.path == "src/use.ts"));
    assert!(impact
        .consumers
        .iter()
        .all(|file| file.evidence == EvidenceStrength::Lexical));
}

#[test]
fn comment_and_string_hits_remain_lexical() {
    let temp = retry_repo();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let _ = repo.index().unwrap();
    write(
        root,
        "src/notes.ts",
        "// retryBilling is mentioned here only.\nexport const label = \"retryBilling\";\n",
    );
    let index = repo.index().unwrap();

    let refs = repo.refs(&index, "retryBilling", 50).unwrap();
    let lexical_kinds: Vec<String> = refs
        .sites
        .iter()
        .filter(|site| site.evidence == EvidenceStrength::Lexical)
        .map(|site| site.kind.as_str().to_string())
        .collect();
    assert!(lexical_kinds.iter().any(|kind| kind == "comment"));
    assert!(lexical_kinds.iter().any(|kind| kind == "string"));
}

#[test]
fn high_relevance_task_matches_are_still_inferred() {
    let temp = retry_repo();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "retry billing".into(),
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();

    assert!(!response.items.is_empty());
    assert_eq!(response.evidence.confirmed, 0);
    let task_item = response
        .items
        .iter()
        .find(|item| {
            item.reasons
                .iter()
                .any(|reason| reason.starts_with("matches task"))
        })
        .expect("task match should be present");
    assert!(task_item.score > 0);
    assert!(task_item
        .reasons
        .iter()
        .zip(task_item.reason_evidence.iter())
        .filter(|(reason, _)| reason.starts_with("matches task"))
        .all(|(_, evidence)| *evidence == EvidenceStrength::Inferred));
}

#[test]
fn raw_diff_overlap_is_lexical_evidence() {
    let temp = retry_repo();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let diff = r#"diff --git a/src/retry.ts b/src/retry.ts
index 0000000..1111111 100644
--- a/src/retry.ts
+++ b/src/retry.ts
@@ -1,3 +1,3 @@
 export function retryBilling(amount: number) {
-  return amount;
+  return amount + 1;
 }
"#;
    let request = ContextRequest {
        task: "retry".into(),
        diff: Some(diff.into()),
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert_eq!(response.changed.source, "diff");
    assert!(response
        .items
        .iter()
        .filter(|item| item.is_changed)
        .flat_map(|item| item.reasons.iter().zip(item.reason_evidence.iter()))
        .filter(|(reason, _)| reason.starts_with("diff hunk"))
        .all(|(_, evidence)| *evidence == EvidenceStrength::Lexical));
}

#[test]
fn an_unparsed_changed_file_is_explicit_unknown_coverage() {
    let temp = retry_repo();
    let root = temp.path();
    write(root, "src/legacy.xyz", "unsupported parser input\n");
    commit(root, "add unsupported file");
    write(root, "src/legacy.xyz", "changed unsupported parser input\n");
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "legacy parser".into(),
        revision: Some(RevisionSpec::Worktree),
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert!(response
        .coverage
        .unparsed_changed_files
        .iter()
        .any(|path| path == "src/legacy.xyz"));
    assert!(response.coverage.changed_files_unparsed >= 1);
    assert!(response.evidence.unknown >= 1);
}

#[test]
fn a_pr_inferred_from_a_commit_subject_is_inferred() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        "export function retry() { return 1; }\n",
    );
    commit(root, "base");
    write(
        root,
        "src/retry.ts",
        "export function retry() { return 2; }\n",
    );
    commit(root, "retry fix (#7)");
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    repo.build_history_index(false).unwrap();

    let why = repo.why(&index, "src/retry.ts", 5).unwrap();
    let pr = why.commits[0].pull_request.as_ref().unwrap();
    assert_eq!(pr.source, "inferred-squash");
    assert_eq!(pr.evidence, EvidenceStrength::Inferred);
    assert!(why
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("inferred") || note.contains("inferred PRs")));
}

#[test]
fn no_history_index_is_explicitly_reported() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        "export function retry() { return 1; }\n",
    );
    commit(root, "base");
    write(
        root,
        "src/retry.ts",
        "export function retry() { return 2; }\n",
    );
    commit(root, "retry fix (#7)");
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();

    let why = repo.why(&index, "src/retry.ts", 5).unwrap();
    assert!(!why.coverage.history_index_used);
    assert!(why
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("No local history index found")));
    assert_eq!(
        why.commits[0].pull_request.as_ref().map(|pr| pr.evidence),
        Some(EvidenceStrength::Inferred)
    );
}

#[test]
fn an_unreadable_history_index_is_not_silently_treated_as_current() {
    let temp = retry_repo();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    fs::write(
        root.join(alain_engine::HISTORY_FILE),
        b"not a history index",
    )
    .unwrap();

    let why = repo.why(&index, "src/retry.ts", 5).unwrap();
    assert!(!why.coverage.history_index_used);
    assert!(why
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("could not be loaded")));
}

#[test]
fn missing_codeowners_is_unknown_ownership() {
    let temp = retry_repo();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let owners = repo.owners("src/retry.ts").unwrap();
    assert!(owners.codeowners_file.is_none());
    assert!(owners.codeowners.is_empty());
    assert!(owners.evidence.unknown >= 1);
    assert!(owners
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("No CODEOWNERS file found")));
}

#[test]
fn a_path_with_no_git_history_has_unknown_authorship() {
    let temp = retry_repo();
    let root = temp.path();
    write(root, "CODEOWNERS", "* @team\n");
    commit(root, "add codeowners");
    write(
        root,
        "src/new.ts",
        "export function fresh() { return 1; }\n",
    );
    let repo = Repo::open(root).unwrap();

    let owners = repo.owners("src/new.ts").unwrap();
    assert!(owners.authors.is_empty());
    assert!(owners.evidence.unknown >= 1);
    assert!(owners
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("authorship is unknown")));
}

#[test]
fn missing_symbol_does_not_fabricate_a_definition() {
    let temp = retry_repo();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();

    let refs = repo.refs(&index, "definitelyMissingSymbol", 20).unwrap();
    assert!(refs.definitions.is_empty());
    assert!(refs.sites.is_empty());
    assert_eq!(refs.evidence.confirmed, 0);
    assert_eq!(refs.evidence.lexical, 0);
    assert!(refs
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("lexical")));

    let error = repo
        .why(&index, "definitelyMissingSymbol", 5)
        .expect_err("a missing symbol must not resolve");
    assert!(error.to_string().contains("no path or declaration matched"));
}

#[test]
fn a_confirmed_definition_can_have_no_known_callers() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/unused.ts",
        "export function confirmedButUnused() { return 1; }\n",
    );
    commit(root, "unused definition");
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();

    let refs = repo.refs(&index, "confirmedButUnused", 20).unwrap();
    assert_eq!(refs.definitions.len(), 1);
    assert_eq!(refs.definitions[0].evidence, EvidenceStrength::Confirmed);
    let impact = repo.impact(&index, "confirmedButUnused").unwrap();
    assert_eq!(impact.definitions[0].evidence, EvidenceStrength::Confirmed);
    assert!(impact.consumers.is_empty());
    assert!(impact.tests.is_empty());
    assert!(impact.no_references);
    assert_eq!(impact.counts.code, 0);
    assert_eq!(impact.evidence.lexical, 0);
}

#[test]
fn two_identical_conditions_are_not_merged_into_a_condition_entity() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        r#"export function retryBilling(amount: number) {
  if (amount > 100) {
    return 1;
  }
  if (amount > 100) {
    return 2;
  }
  return 0;
}
"#,
    );
    commit(root, "two identical conditions");
    write(
        root,
        "src/retry.ts",
        r#"export function retryBilling(amount: number) {
  if (amount > 100) {
    return 1;
  }
  if (amount > 50) {
    return 2;
  }
  return 0;
}
"#,
    );

    let repo = Repo::open(root).unwrap();
    let summary = repo.changed(&RevisionSpec::Worktree).unwrap();
    // Only the enclosing function is a changed entity. The two identical
    // conditions are not merged or split into condition symbols, and no
    // condition identity is claimed.
    assert!(summary
        .symbols
        .iter()
        .all(|symbol| symbol.kind != "condition"));
    let function = summary
        .symbols
        .iter()
        .find(|symbol| symbol.name == "retryBilling")
        .expect("enclosing function change");
    assert!(function.aspects.iter().any(|aspect| aspect == "body"));
    assert!(function
        .match_evidence
        .iter()
        .any(|token| token == "body_changed"));

    let removed: Vec<&String> = function
        .hunks
        .iter()
        .flat_map(|hunk| hunk.removed.iter())
        .collect();
    let added: Vec<&String> = function
        .hunks
        .iter()
        .flat_map(|hunk| hunk.added.iter())
        .collect();
    assert!(removed.iter().any(|line| line.contains("amount > 100")));
    assert!(added.iter().any(|line| line.contains("amount > 50")));
    assert!(
        !added.iter().any(|line| line.contains("amount > 100")),
        "the untouched identical condition must not be reported as edited: {added:?}"
    );
}

#[test]
fn two_identical_conditions_are_distinct_branch_entities() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        r#"export function f(a: number, x: number) {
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
"#,
    );
    commit(root, "two identical conditions");
    write(
        root,
        "src/retry.ts",
        r#"export function f(a: number, x: number) {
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
"#,
    );

    let repo = Repo::open(root).unwrap();
    let summary = repo.changed(&RevisionSpec::Worktree).unwrap();
    assert_eq!(summary.condition_count, 1);
    let condition = &summary.conditions[0];
    assert_eq!(condition.change, "modify");
    assert_eq!(condition.evidence, EvidenceStrength::Confirmed);
    assert_eq!(
        condition.new.as_ref().unwrap().branch_path,
        vec!["if:then".to_string()]
    );
    assert_eq!(condition.old.as_ref().unwrap().expression, "x > 0");
    assert_eq!(condition.new.as_ref().unwrap().expression, "x > 1");
}

#[test]
fn condition_insertion_above_does_not_relabel_later_conditions() {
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
    assert_eq!(summary.conditions[0].change, "add");
    assert_eq!(summary.conditions[0].expression, "a > 0");
    assert!(summary
        .conditions
        .iter()
        .all(|condition| condition.change == "add"));
}

#[test]
fn a_condition_move_is_inferred_not_confirmed() {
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
        .expect("moved condition");
    assert_eq!(condition.evidence, EvidenceStrength::Inferred);
    assert!(condition
        .match_evidence
        .iter()
        .any(|token| token == "different_scope"));
}

#[test]
fn an_ambiguous_condition_change_is_unknown() {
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
    let condition = &summary.conditions[0];
    assert_eq!(condition.change, "add");
    assert!(condition.ambiguous);
    assert_eq!(
        condition.ambiguous_reason.as_deref(),
        Some("duplicate_signature")
    );
    assert_eq!(condition.evidence, EvidenceStrength::Unknown);
}

#[test]
fn unsupported_language_conditions_are_explicit_unknown_coverage() {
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
fn truncated_semantic_lists_are_explicit_in_when_coverage() {
    let temp = init_repo();
    let root = temp.path();
    let mut old = String::from("export function many(v: number) {\n");
    let mut new = String::from("export function many(v: number) {\n");
    for i in 0..120 {
        old.push_str(&format!("  if (v === {i}) {{ return {i}; }}\n"));
        new.push_str(&format!("  if (v === {}) {{ return {i}; }}\n", i + 1000));
    }
    old.push_str("  return -1;\n}\n");
    new.push_str("  return -1;\n}\n");
    write(root, "src/many.ts", &old);
    commit(root, "many conditions");
    write(root, "src/many.ts", &new);
    commit(root, "change many conditions");

    let repo = Repo::open(root).unwrap();
    repo.build_history_index(false).unwrap();
    let response = repo
        .when("v === 1000", Some("src/many.ts"), 0, false)
        .unwrap();
    assert_eq!(response.coverage.commits_processed, 2);
    assert!(
        response.coverage.truncated_commits_considered >= 1,
        "a capped semantic delta must be counted in when coverage: {:#?}",
        response.coverage
    );
    assert!(response
        .coverage
        .notes
        .iter()
        .any(|note| note.contains("truncated cached change lists")));
}
