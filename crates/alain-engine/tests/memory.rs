use std::fs;
use std::process::Command;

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
        &["commit", "-q", "-m", "change hello (#42)"],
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
