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

fn write(root: &Path, path: &str, source: &str) {
    let full = root.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, source).unwrap();
}

fn init_empty_repo() -> TempDir {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "alain@example.test"]);
    git(root, &["config", "user.name", "Alain Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    temp
}

fn commit_all(root: &Path, message: &str) {
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", message]);
}

fn init_repo() -> TempDir {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "alain@example.test"]);
    git(root, &["config", "user.name", "Alain Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    write(
        root,
        "src/retry.ts",
        r#"export function retryPayment(amount: number, attempts: number) {
  return amount + attempts;
}

export function chargeCard(amount: number) {
  return retryPayment(amount, 3);
}
"#,
    );
    write(
        root,
        "src/billing.ts",
        r#"import { retryPayment } from "./retry";

export function bill(amount: number) {
  return retryPayment(amount, 4);
}
"#,
    );
    write(
        root,
        "tests/retry.test.ts",
        r#"import { retryPayment } from "../src/retry";

test("retries a payment", () => {
  retryPayment(10, 2);
});
"#,
    );
    write(root, "README.md", "# Retry billing\n");
    write(root, "unsupported.xyz", "no parser for this\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "initial billing"]);
    temp
}

#[test]
fn index_search_refs_and_impact_work_on_a_real_repo() {
    let temp = init_repo();
    let repo = Repo::open(temp.path()).unwrap();
    let index = repo.index().unwrap();

    assert!(index
        .symbols
        .iter()
        .any(|symbol| symbol.name == "retryPayment"));
    assert!(index
        .files
        .iter()
        .any(|file| file.path == "tests/retry.test.ts" && file.role.is_test()));

    let search = repo.search(&index, "retryPayment", 10).unwrap();
    assert!(search.hits.iter().any(|hit| hit
        .symbol
        .as_ref()
        .is_some_and(|s| s.name == "retryPayment")));

    let refs = repo.refs(&index, "retryPayment", 50).unwrap();
    assert!(!refs.definitions.is_empty());
    assert!(refs.counts.code >= 3, "{:?}", refs.counts);
    assert!(refs
        .sites
        .iter()
        .any(|site| site.path == "tests/retry.test.ts"));
    assert!(refs
        .definitions
        .iter()
        .all(|definition| definition.evidence == EvidenceStrength::Confirmed));
    assert!(refs
        .sites
        .iter()
        .all(|site| site.evidence == EvidenceStrength::Lexical));
    assert!(refs.evidence.lexical >= refs.counts.code);
    assert!(refs.coverage.files_skipped >= 1);

    let impact = repo.impact(&index, "retryPayment").unwrap();
    assert!(impact
        .definitions
        .iter()
        .all(|definition| definition.evidence == EvidenceStrength::Confirmed));
    assert!(impact
        .consumers
        .iter()
        .all(|file| file.evidence == EvidenceStrength::Lexical));
    assert!(impact
        .consumers
        .iter()
        .any(|file| file.path == "src/billing.ts"));
    assert!(impact
        .tests
        .iter()
        .any(|file| file.path == "tests/retry.test.ts"));
    assert!(!impact.no_references);
}

#[test]
fn context_is_diff_aware_deterministic_and_budgeted() {
    let temp = init_repo();
    let root = temp.path();
    write(
        root,
        "src/retry.ts",
        r#"export function retryPayment(amount: number, attempts: number, currency: string) {
  return amount + attempts;
}

export function chargeCard(amount: number) {
  return retryPayment(amount, 3);
}
"#,
    );
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "fix retry billing".into(),
        revision: Some(RevisionSpec::Worktree),
        budget: 8_000,
        ..ContextRequest::default()
    };
    let first = repo.context(&index, &request).unwrap();
    let second = repo.context(&index, &request).unwrap();
    assert!(first
        .items
        .iter()
        .all(|item| item.reasons.len() == item.reason_evidence.len()));
    assert!(
        first.evidence.lexical > 0 || first.evidence.confirmed > 0 || first.evidence.inferred > 0
    );

    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
    assert!(first.tokens <= first.budget);
    assert_eq!(first.changed.file_count, 1);
    assert_eq!(first.coverage.changed_files, 1);
    assert_eq!(first.coverage.changed_files_in_index, 1);
    assert_eq!(first.coverage.changed_files_unparsed, 0);
    assert!(first
        .changed
        .files
        .iter()
        .any(|file| file.path == "src/retry.ts" && file.change == "modify"));
    assert!(first.items.iter().any(|item| item.is_changed
        && item
            .symbol
            .as_ref()
            .is_some_and(|s| s.name == "retryPayment")));
    assert!(first.items.iter().any(|item| item.is_test));
    assert!(first
        .changed
        .symbols
        .iter()
        .any(|symbol| symbol.name == "retryPayment"));
    assert!(first
        .items
        .iter()
        .any(|item| item.path == "tests/retry.test.ts"));
    assert!(first
        .coverage
        .skipped_examples
        .iter()
        .any(|skip| skip.path == "unsupported.xyz"));
    // Every item is there for a stated reason.
    assert!(first.items.iter().all(|item| !item.reasons.is_empty()));
}

#[test]
fn small_budgets_are_respected_and_omitted_work_is_reported() {
    let temp = init_repo();
    let repo = Repo::open(temp.path()).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "retry payment".into(),
        budget: 250,
        max_items: 3,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert!(response.tokens <= response.budget);
    assert!(response.items.len() <= 3);
    assert!(
        !response.omitted.is_empty(),
        "small budget should omit candidates"
    );
}

#[test]
fn raw_diff_is_accepted_as_labelled_lexical_evidence() {
    let temp = init_repo();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let diff = r#"diff --git a/src/retry.ts b/src/retry.ts
index 0000000..1111111 100644
--- a/src/retry.ts
+++ b/src/retry.ts
@@ -1,3 +1,3 @@
 export function retryPayment(amount: number, attempts: number) {
-  return amount + attempts;
+  return amount + attempts + 1;
 }
"#;
    let request = ContextRequest {
        task: "retry".into(),
        diff: Some(diff.into()),
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert_eq!(response.changed.source, "diff");
    assert_eq!(response.changed.file_count, 1);
    assert!(response
        .items
        .iter()
        .any(|item| item.path == "src/retry.ts" && item.is_changed));
}

#[test]
fn revisions_resolve_for_commits_branches_dates_and_pr_refs() {
    let temp = init_repo();
    let root = temp.path();
    // A second commit on a feature branch.
    git(root, &["checkout", "-q", "-b", "feature/retry"]);
    write(
        root,
        "src/retry.ts",
        r#"export function retryPayment(amount: number, attempts: number, currency: string) {
  return amount + attempts;
}

export function chargeCard(amount: number) {
  return retryPayment(amount, 3);
}
"#,
    );
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "add currency"]);
    // Make the feature commit reachable as a local PR ref.
    let head = String::from_utf8(
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    git(root, &["update-ref", "refs/pull/1/head", head.trim()]);
    git(root, &["checkout", "-q", "main"]);

    let repo = Repo::open(root).unwrap();
    let single = repo
        .changed(&RevisionSpec::Single { rev: "HEAD".into() })
        .unwrap();
    assert_eq!(single.source, "cdiff");
    assert!(single
        .symbols
        .iter()
        .any(|symbol| symbol.name == "retryPayment"));

    let branch = repo
        .changed(&RevisionSpec::Branch {
            branch: "feature/retry".into(),
            base: Some("main".into()),
        })
        .unwrap();
    assert!(branch
        .symbols
        .iter()
        .any(|symbol| symbol.name == "retryPayment"));

    let pr = repo
        .changed(&RevisionSpec::Pr {
            number: 1,
            base: Some("main".into()),
        })
        .unwrap();
    assert!(pr
        .symbols
        .iter()
        .any(|symbol| symbol.name == "retryPayment"));

    let dates = repo
        .changed(&RevisionSpec::Dates {
            since: Some("2000-01-01".into()),
            until: Some("2030-01-01".into()),
        })
        .unwrap();
    assert!(!dates.files.is_empty());
}

#[test]
fn context_auto_detects_only_the_requested_comparison_and_leaves_tests_out() {
    let temp = init_repo();
    let repo = Repo::open(temp.path()).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "retry payment".into(),
        include_tests: false,
        revision: None,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert!(response.items.iter().all(|item| !item.is_test));
}

#[test]
fn file_rename_is_reported_and_keeps_the_moved_file_in_context() {
    let temp = init_repo();
    let root = temp.path();
    git(root, &["mv", "src/retry.ts", "src/retry_moved.ts"]);

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let changes = repo
        .changed(&RevisionSpec::Worktree)
        .expect("git move should be readable");
    assert_eq!(changes.file_count, 1);
    assert!(changes.files.iter().any(|file| {
        file.change == "rename"
            && file.path == "src/retry_moved.ts"
            && file.old_path.as_deref() == Some("src/retry.ts")
    }));

    let request = ContextRequest {
        task: "retry payment".into(),
        revision: Some(RevisionSpec::Worktree),
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert_eq!(response.coverage.changed_files_in_index, 1);
    let moved = response
        .items
        .iter()
        .find(|item| item.path == "src/retry_moved.ts" && item.symbol.is_none())
        .expect("a moved file with unchanged declarations should still be surfaced");
    assert!(moved.is_changed);
    assert!(
        moved.reasons.iter().any(|reason| reason.contains("rename")),
        "{:?}",
        moved.reasons
    );
    assert!(!moved
        .reasons
        .iter()
        .any(|reason| reason.contains("no parsed declaration")));
}

#[test]
fn sharded_task_matching_is_deterministic_for_large_indexes() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "parallel@example.test"]);
    git(root, &["config", "user.name", "Parallel Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    let mut source = String::new();
    for index in 0..5_000 {
        source.push_str(&format!(
            "export function handle_{index}(value: number) {{ return value + {index}; }}\n"
        ));
    }
    write(root, "src/many.ts", &source);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "many declarations"]);

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    assert!(
        index.symbols.len() >= 4_096,
        "the sharded path needs at least one full shard, got {}",
        index.symbols.len()
    );
    let request = ContextRequest {
        task: "handle".into(),
        max_items: 8,
        ..ContextRequest::default()
    };
    let first = repo.context(&index, &request).unwrap();
    let second = repo.context(&index, &request).unwrap();
    assert!(first
        .items
        .iter()
        .all(|item| item.reasons.len() == item.reason_evidence.len()));
    assert!(
        first.evidence.lexical > 0 || first.evidence.confirmed > 0 || first.evidence.inferred > 0
    );
    assert!(!first.items.is_empty());
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
}

#[test]
fn task_only_pack_keeps_locale_and_changelog_noise_out_of_code_ranking() {
    let temp = init_empty_repo();
    let root = temp.path();
    write(
        root,
        "src/command_palette.ts",
        "export function alpha() { return 1; }\n",
    );
    write(
        root,
        "locales/en.json",
        "{\n  \"commandPalette\": {\n    \"recents\": \"Recent commands\"\n  }\n}\n",
    );
    write(
        root,
        "CHANGELOG.md",
        "# Command palette\n\n- show recently used commands\n",
    );
    write(root, "docs/guide.md", "# Recents\n");
    commit_all(root, "ranking fixture");

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    assert!(
        index
            .symbols
            .iter()
            .any(|symbol| symbol.qualified_lower.contains("recents")),
        "the locale fixture must index the noisy key"
    );

    let request = ContextRequest {
        task: "command palette recents".into(),
        budget: 8_000,
        max_items: 24,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    let paths: Vec<&str> = response
        .items
        .iter()
        .map(|item| item.path.as_str())
        .collect();
    assert!(
        paths.contains(&"src/command_palette.ts"),
        "the source path should be found through the file stem: {paths:?}"
    );
    assert!(
        paths.iter().all(|path| !path.starts_with("locales/")
            && !path.starts_with("docs/")
            && !path.ends_with("CHANGELOG.md")),
        "config and docs noise leaked into the code pack: {paths:?}"
    );
    let source = response
        .items
        .iter()
        .find(|item| item.path == "src/command_palette.ts")
        .unwrap();
    assert!(
        source
            .reasons
            .iter()
            .any(|reason| reason.starts_with("matches task file name:")),
        "{:?}",
        source.reasons
    );
}

#[test]
fn task_only_pack_matches_a_file_stem_without_a_declaration_match() {
    let temp = init_empty_repo();
    let root = temp.path();
    write(
        root,
        "src/viewport.ts",
        "export function alpha() { return 1; }\n",
    );
    commit_all(root, "stem fixture");

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "viewport".into(),
        budget: 8_000,
        max_items: 24,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert!(
        response
            .items
            .iter()
            .any(|item| item.path == "src/viewport.ts"),
        "{:?}",
        response
            .items
            .iter()
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn task_only_pack_includes_readme_when_the_task_targets_it() {
    let temp = init_empty_repo();
    let root = temp.path();
    write(
        root,
        "src/app.ts",
        "export function render() { return 1; }\n",
    );
    write(root, "README.md", "# Installation\n\nRun the app.\n");
    commit_all(root, "docs fixture");

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "update README installation".into(),
        budget: 8_000,
        max_items: 24,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert!(
        response.items.iter().any(|item| item.path == "README.md"),
        "a docs-targeted task should still retrieve docs: {:?}",
        response
            .items
            .iter()
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn task_only_pack_keeps_docs_out_when_the_task_does_not_target_them() {
    let temp = init_repo();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "retry payment".into(),
        include_tests: false,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert!(
        response.items.iter().all(|item| item.path != "README.md"),
        "the docs fixture should not outrank source for a code task: {:?}",
        response
            .items
            .iter()
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn task_only_pack_weights_summary_terms_above_body_terms() {
    let temp = init_empty_repo();
    let root = temp.path();
    write(
        root,
        "src/zeta.ts",
        "export function paletteHandler() { return 1; }\n",
    );
    write(
        root,
        "src/alpha.ts",
        "export function detailsHandler() { return 1; }\n",
    );
    commit_all(root, "title weight fixture");

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "palette\n\ndetails".into(),
        budget: 8_000,
        max_items: 24,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    let first = response
        .items
        .iter()
        .find(|item| item.symbol.is_some())
        .expect("symbol item");
    assert_eq!(
        first.path,
        "src/zeta.ts",
        "the summary term should outrank the body term: {:?}",
        response
            .items
            .iter()
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn task_only_pack_falls_back_to_docs_when_no_code_matches() {
    let temp = init_empty_repo();
    let root = temp.path();
    write(
        root,
        "src/app.ts",
        "export function render() { return 1; }\n",
    );
    write(root, "README.md", "# Themes\n\nBuilt-in themes.\n");
    commit_all(root, "fallback fixture");

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "inbuilt themes".into(),
        budget: 8_000,
        max_items: 24,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert!(
        response.items.iter().any(|item| item.path == "README.md"),
        "a context pack must not be empty when docs match: {:?}",
        response
            .items
            .iter()
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>()
    );
}

#[test]
fn task_only_pack_prefers_title_paths_over_body_paths() {
    let temp = init_empty_repo();
    let root = temp.path();
    write(
        root,
        "src/widget.ts",
        "export function alpha() { return 1; }\n",
    );
    write(
        root,
        "src/panel.ts",
        "export function beta() { return 1; }\n",
    );
    commit_all(root, "path weight fixture");

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "widget\n\npanel".into(),
        budget: 8_000,
        max_items: 24,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    let paths: Vec<&str> = response
        .items
        .iter()
        .map(|item| item.path.as_str())
        .collect();
    assert!(
        paths.contains(&"src/widget.ts") && paths.contains(&"src/panel.ts"),
        "{paths:?}"
    );
    assert_eq!(
        paths[0], "src/widget.ts",
        "title path should rank first: {paths:?}"
    );
}

#[test]
fn task_only_pack_prefers_rare_title_terms_over_common_ones() {
    let temp = init_empty_repo();
    let root = temp.path();
    write(
        root,
        "src/a.ts",
        "export function commonOne() {}\nexport function commonTwo() {}\nexport function commonThree() {}\nexport function commonFour() {}\n",
    );
    write(root, "src/b.ts", "export function rareHandler() {}\n");
    commit_all(root, "rarity fixture");

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "common rare".into(),
        budget: 8_000,
        max_items: 24,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    assert_eq!(
        response.items.first().map(|item| item.path.as_str()),
        Some("src/b.ts")
    );
}

#[test]
fn task_only_pack_keeps_declarations_from_other_files_beyond_a_noisy_file() {
    let temp = init_empty_repo();
    let root = temp.path();
    let mut common = String::new();
    for index in 0..20 {
        common.push_str(&format!("export function commonHandler{index}() {{}}\n"));
    }
    write(root, "src/common.ts", &common);
    write(
        root,
        "src/unique.ts",
        "export function uniqueHandler() {}\n",
    );
    commit_all(root, "diversity fixture");

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let request = ContextRequest {
        task: "handler alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron".into(),
        budget: 8_000,
        max_items: 24,
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    let paths: Vec<&str> = response
        .items
        .iter()
        .map(|item| item.path.as_str())
        .collect();
    assert!(paths.contains(&"src/unique.ts"), "{paths:?}");
}
