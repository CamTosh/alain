use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use alain_engine::{ProgressEvent, ProgressSink, Repo};
use tempfile::TempDir;

fn git(repo: &Path, args: &[&str]) -> String {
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
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn write(root: &Path, path: &str, source: &str) {
    let full = root.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, source).unwrap();
}

fn commit(repo: &Path, message: &str) -> String {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

fn fixture() -> (TempDir, String, String) {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "history@example.test"]);
    git(root, &["config", "user.name", "History Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);

    write(root, "src/a.ts", "export function a() { return 1; }\n");
    write(root, "README.md", "# fixture\n");
    let root_commit = commit(root, "initial root");

    write(root, "src/a.ts", "export function a() { return 2; }\n");
    write(root, "src/b.ts", "export function b() { return 3; }\n");
    let main_commit = commit(root, "modify a and add b");
    git(root, &["tag", "v1", &main_commit]);

    git(root, &["checkout", "-q", "-b", "feature"]);
    write(root, "src/c.ts", "export function c() { return 4; }\n");
    commit(root, "add feature c");
    git(root, &["mv", "src/c.ts", "src/d.ts"]);
    let feature_commit = commit(root, "rename feature file");
    git(root, &["tag", "-d", "v1"]);
    git(root, &["tag", "v1", &main_commit]);
    git(root, &["update-ref", "refs/pull/7/head", &feature_commit]);
    (temp, root_commit, feature_commit)
}

#[test]
fn history_index_reaches_roots_branches_tags_and_local_pr_refs() {
    let (temp, root_commit, feature_commit) = fixture();
    let repo = Repo::open(temp.path()).unwrap();
    let index = repo.build_history_index(false).unwrap();
    let summary = index.summary();

    assert_eq!(summary.commits, 4);
    assert_eq!(summary.roots, 1);
    assert_eq!(summary.branches, 2);
    assert_eq!(summary.tags, 1);
    assert_eq!(summary.pull_requests, 1);
    assert_eq!(summary.pull_refs, 1);
    assert_eq!(index.commits.first().unwrap().subject, "initial root");
    assert!(index.commits.iter().any(|commit| commit.oid == root_commit
        && commit.is_root()
        && commit
            .files
            .iter()
            .any(|file| file.status == "A" && file.path == "src/a.ts")));

    let rename = index
        .commits
        .iter()
        .find(|commit| commit.oid == feature_commit)
        .unwrap();
    assert!(rename.subject.contains("rename"));
    assert!(rename.file("src/d.ts").is_some());
    let renamed = rename
        .files
        .iter()
        .find(|file| file.path == "src/d.ts")
        .unwrap();
    assert!(renamed.status.starts_with('R'));
    assert_eq!(renamed.old_path.as_deref(), Some("src/c.ts"));
    assert!(rename
        .refs
        .iter()
        .any(|reference| reference == "refs/heads/feature"));
    assert!(rename
        .refs
        .iter()
        .any(|reference| reference == "refs/pull/7/head"));

    let tag_target = index
        .commits
        .iter()
        .find(|commit| {
            commit
                .refs
                .iter()
                .any(|reference| reference == "refs/tags/v1")
        })
        .unwrap();
    assert_eq!(tag_target.subject, "modify a and add b");

    let pr = &index.prs[0];
    assert_eq!(pr.number, 7);
    assert_eq!(pr.head_oid.as_deref(), Some(feature_commit.as_str()));
    assert_eq!(pr.source, "local-ref");

    // The saved bincode file must round-trip, including optional PR fields.
    let loaded = repo.load_history_index().unwrap();
    assert_eq!(loaded.summary().commits, 4);
    assert_eq!(loaded.prs.len(), 1);
    assert!(loaded.prs[0].title.is_none());
}

#[test]
fn history_search_matches_messages_files_and_refs() {
    let (temp, _, _) = fixture();
    let repo = Repo::open(temp.path()).unwrap();
    repo.build_history_index(false).unwrap();

    let rename = repo.history_search("rename", 10).unwrap();
    assert!(rename
        .commits
        .iter()
        .any(|hit| hit.commit.subject.contains("rename")));

    let by_file = repo.history_search("src/d.ts", 10).unwrap();
    assert!(by_file
        .commits
        .iter()
        .any(|hit| hit.commit.subject.contains("rename")));

    let by_ref = repo.history_search("refs/tags/v1", 10).unwrap();
    assert!(by_ref
        .commits
        .iter()
        .any(|hit| hit.commit.subject.contains("modify a")));

    let none = repo.history_search("zzzzqqqq", 10).unwrap();
    assert_eq!(none.total_commits, 0);
    assert_eq!(none.total_prs, 0);

    let all = repo.history_search("", 100).unwrap();
    assert_eq!(all.total_commits, 4);
    assert_eq!(all.prs.len(), 1);
}

trait CommitFiles {
    fn file(&self, path: &str) -> Option<&alain_core::HistoryFileChange>;
}

impl CommitFiles for alain_core::HistoryCommit {
    fn file(&self, path: &str) -> Option<&alain_core::HistoryFileChange> {
        self.files.iter().find(|file| file.path == path)
    }
}

#[test]
fn project_index_summary_combines_tree_and_history() {
    let (temp, _, _) = fixture();
    let repo = Repo::open(temp.path()).unwrap();
    let summary = repo.index_project(false).unwrap();
    assert_eq!(summary.history.commits, 4);
    assert_eq!(summary.history.pull_requests, 1);
    assert!(summary.current.files_indexed >= 4);
    assert!(summary.current.symbols >= 4);
    assert!(summary.lines_indexed > 0);
    assert!(summary.index_bytes > 0);
    assert!(summary.history_bytes > 0);
    assert!(summary.threads >= 1);
    assert!(!summary.fetch_prs);
    assert!(summary.files_per_second >= 0.0);
    assert!(summary.symbols_per_second >= 0.0);
}

#[derive(Default)]
struct CollectProgress(Mutex<Vec<ProgressEvent>>);

impl ProgressSink for CollectProgress {
    fn emit(&self, event: ProgressEvent) {
        self.0.lock().unwrap().push(event);
    }
}

#[test]
fn project_index_emits_progress_counts() {
    let (temp, _, _) = fixture();
    let repo = Repo::open(temp.path()).unwrap();
    let sink = CollectProgress::default();
    let summary = repo
        .index_project_with_progress(false, Some(&sink))
        .unwrap();
    let events = sink.0.lock().unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        ProgressEvent::FilesDiscovered { total } if *total > 0
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProgressEvent::FilesProcessed { done, total } if done == total && *total > 0
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProgressEvent::ReferencesStarted { total } if *total > 0
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProgressEvent::ReferencesProcessed { done, total } if done == total
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProgressEvent::HistoryRefs { count } if *count > 0
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProgressEvent::PullRequestsFound { count } if *count == 1
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProgressEvent::CommitsFound { count } if *count == 4
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ProgressEvent::CommitsProcessed { done, total } if done == total
    )));
    assert_eq!(summary.history.commits, 4);
    let index = repo.load_history_index().unwrap();
    assert_eq!(index.commits.first().unwrap().subject, "initial root");
}

#[test]
fn inferred_prs_come_from_merge_and_squash_commits() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "inference@example.test"]);
    git(root, &["config", "user.name", "Inference Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    write(
        root,
        "src/base.ts",
        "export function base() { return 1; }\n",
    );
    commit(root, "initial");
    git(root, &["checkout", "-q", "-b", "feature"]);
    write(
        root,
        "src/feature.ts",
        "export function feature() { return 2; }\n",
    );
    let feature_commit = commit(root, "add feature");
    git(root, &["checkout", "-q", "main"]);
    git(
        root,
        &[
            "merge",
            "--no-ff",
            "-q",
            "-m",
            "Merge pull request #42 from example/feature",
            "-m",
            "Add feature",
            "feature",
        ],
    );
    write(
        root,
        "src/squash.ts",
        "export function squash() { return 3; }\n",
    );
    commit(root, "fix billing (#43)");
    git(
        root,
        &["remote", "add", "origin", "git@github.com:test/repo.git"],
    );

    let repo = Repo::open(root).unwrap();
    let index = repo.build_history_index(false).unwrap();
    assert_eq!(index.prs.len(), 2);
    let merged = index.prs.iter().find(|pr| pr.number == 42).unwrap();
    assert_eq!(merged.source, "inferred-merge");
    assert_eq!(merged.title.as_deref(), Some("Add feature"));
    assert_eq!(merged.state.as_deref(), Some("merged"));
    assert_eq!(merged.head_ref.as_deref(), Some("feature"));
    assert_eq!(merged.head_oid.as_deref(), Some(feature_commit.as_str()));
    assert!(merged.url.as_deref().unwrap().ends_with("/pull/42"));

    let squashed = index.prs.iter().find(|pr| pr.number == 43).unwrap();
    assert_eq!(squashed.source, "inferred-squash");
    assert_eq!(squashed.title.as_deref(), Some("fix billing"));
    assert_eq!(squashed.author.as_deref(), Some("Inference Test"));

    let summary = index.summary();
    assert_eq!(summary.pull_requests, 2);
    assert_eq!(summary.inferred_pull_requests, 2);
    assert_eq!(summary.github_pull_requests, 0);
    assert_eq!(summary.local_ref_pull_requests, 0);
}
