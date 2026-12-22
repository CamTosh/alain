use std::fs;
use std::process::Command;

use alain_core::{EvidenceStrength, HistoryDiscussion};
use alain_engine::Repo;
use tempfile::TempDir;

fn git(repo: &std::path::Path, args: &[&str], name: &str, email: &str) {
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

fn fixture() -> TempDir {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(
        root,
        &["init", "-q", "-b", "main"],
        "Test",
        "test@example.test",
    );
    git(
        root,
        &["config", "commit.gpgsign", "false"],
        "Test",
        "test@example.test",
    );
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/foo.rs"), "pub fn hello() -> u32 { 1 }\n").unwrap();
    fs::write(
        root.join("CODEOWNERS"),
        "# default\n* @default\n/src/ @alice\n/src/*.rs @bob\n",
    )
    .unwrap();

    git(root, &["add", "-A"], "Alice", "alice@example.test");
    git(
        root,
        &["commit", "-q", "-m", "initial"],
        "Alice",
        "alice@example.test",
    );
    fs::write(root.join("src/foo.rs"), "pub fn hello() -> u32 { 2 }\n").unwrap();
    git(root, &["add", "-A"], "Bob", "bob@example.test");
    git(
        root,
        &[
            "commit",
            "-q",
            "-m",
            "change hello (#42)",
            "-m",
            "The change was made for retry semantics.",
        ],
        "Bob",
        "bob@example.test",
    );
    temp
}

#[test]
fn owners_resolves_codeowners_and_authors() {
    let temp = fixture();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();

    let file = repo.owners("src/foo.rs").unwrap();
    assert_eq!(file.codeowners_file.as_deref(), Some("CODEOWNERS"));
    assert_eq!(file.codeowners, vec!["@bob"]);
    assert!(file
        .codeowners_matches
        .iter()
        .any(|rule| rule.pattern == "/src/*.rs" && rule.selected));
    assert!(file
        .authors
        .iter()
        .any(|author| author.email == "bob@example.test"));
    assert!(file
        .authors
        .iter()
        .any(|author| author.email == "alice@example.test"));
    assert_eq!(file.coverage.codeowners_file.as_deref(), Some("CODEOWNERS"));
    assert_eq!(file.coverage.authors_total, 2);
    assert_eq!(
        file.codeowners_matches[0].evidence,
        EvidenceStrength::Confirmed
    );
    assert_eq!(file.authors[0].evidence, EvidenceStrength::Confirmed);
    assert!(file.evidence.confirmed > 0);

    let directory = repo.owners("src").unwrap();
    assert_eq!(directory.codeowners, vec!["@alice"]);
    assert!(directory
        .authors
        .iter()
        .any(|author| author.email == "bob@example.test"));
}

#[test]
fn why_returns_file_history_pr_and_owners() {
    let temp = fixture();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let index = repo.ensure_index().unwrap();

    let path = repo.why(&index, "src/foo.rs", 10).unwrap();
    assert_eq!(path.kind, "path");
    assert_eq!(path.commits.len(), 2);
    assert_eq!(path.commits[0].subject, "change hello (#42)");
    assert_eq!(
        path.commits[0].pull_request.as_ref().map(|pr| pr.number),
        Some(42)
    );
    assert_eq!(path.coverage.history_scope, "file");
    assert!(!path.coverage.history_index_used);
    assert_eq!(path.owners[0].codeowners, vec!["@bob"]);

    let symbol = repo.why(&index, "hello", 10).unwrap();
    assert_eq!(symbol.kind, "symbol");
    assert_eq!(symbol.definitions.len(), 1);
    assert_eq!(symbol.paths, vec!["src/foo.rs"]);
    assert_eq!(symbol.definitions[0].name, "hello");
}

#[test]
fn why_exposes_pr_description_and_evidence_strengths() {
    let temp = fixture();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let index = repo.ensure_index().unwrap();
    repo.build_history_index(false).unwrap();

    let path = repo.why(&index, "src/foo.rs", 10).unwrap();
    assert!(path.coverage.history_index_used);
    assert_eq!(
        path.commits[0].evidence,
        EvidenceStrength::Confirmed,
        "the commit touched this path"
    );
    let pr = path.commits[0].pull_request.as_ref().unwrap();
    assert_eq!(pr.number, 42);
    assert_eq!(pr.source, "inferred-squash");
    assert_eq!(pr.evidence, EvidenceStrength::Inferred);
    assert!(pr
        .body
        .as_deref()
        .unwrap_or_default()
        .contains("retry semantics"));
    assert_eq!(path.owners[0].evidence.confirmed, 5);
    assert!(path.evidence.confirmed > 0);
    assert!(path.evidence.inferred > 0);
}

#[test]
fn why_filters_review_comments_to_the_resolved_path() {
    let temp = fixture();
    let root = temp.path();
    let repo = Repo::open(root).unwrap();
    let index = repo.ensure_index().unwrap();
    repo.build_history_index(false).unwrap();

    let mut history = repo.load_history_index().unwrap();
    let pr = history
        .prs
        .iter_mut()
        .find(|pr| pr.number == 42)
        .expect("inferred PR 42");
    pr.source = "github".to_string();
    pr.body = Some("The PR description explains the retry split.".to_string());
    pr.discussions = vec![
        HistoryDiscussion {
            kind: "review".to_string(),
            author: Some("alice".to_string()),
            body: "Keep the retry guard.".to_string(),
            body_truncated: false,
            path: Some("src/foo.rs".to_string()),
            line: Some(3),
            created_at: Some("2026-01-01T00:00:00Z".to_string()),
            url: None,
            evidence: EvidenceStrength::Confirmed,
        },
        HistoryDiscussion {
            kind: "review".to_string(),
            author: Some("bob".to_string()),
            body: "Comment on another file.".to_string(),
            body_truncated: false,
            path: Some("src/other.rs".to_string()),
            line: Some(9),
            created_at: Some("2026-01-02T00:00:00Z".to_string()),
            url: None,
            evidence: EvidenceStrength::Confirmed,
        },
        HistoryDiscussion {
            kind: "conversation".to_string(),
            author: Some("carol".to_string()),
            body: "We agreed to keep the behavior.".to_string(),
            body_truncated: false,
            path: None,
            line: None,
            created_at: Some("2026-01-03T00:00:00Z".to_string()),
            url: None,
            evidence: EvidenceStrength::Confirmed,
        },
    ];
    fs::write(
        root.join(alain_engine::HISTORY_FILE),
        bincode::serialize(&history).unwrap(),
    )
    .unwrap();

    let path = repo.why(&index, "src/foo.rs", 10).unwrap();
    let pr = path.commits[0].pull_request.as_ref().unwrap();
    assert_eq!(pr.evidence, EvidenceStrength::Confirmed);
    assert_eq!(
        pr.body.as_deref(),
        Some("The PR description explains the retry split.")
    );
    assert_eq!(pr.discussions.len(), 2);
    assert_eq!(pr.discussions[0].path.as_deref(), Some("src/foo.rs"));
    assert_eq!(pr.discussions[1].kind, "conversation");
    assert!(pr
        .discussions
        .iter()
        .all(|comment| comment.path.as_deref() != Some("src/other.rs")));
    assert!(path.evidence.confirmed > 0);
}
