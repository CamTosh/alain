use std::fs;
use std::path::Path;
use std::process::Command;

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

fn fixture() -> TempDir {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "history-cli@example.test"]);
    git(root, &["config", "user.name", "History CLI Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    write(root, "src/a.ts", "export function a() { return 1; }\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "initial commit"]);
    git(root, &["tag", "v1"]);
    git(root, &["checkout", "-q", "-b", "feature"]);
    write(root, "src/b.ts", "export function b() { return 2; }\n");
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "add feature b"]);
    let head = git(root, &["rev-parse", "HEAD"]);
    git(root, &["update-ref", "refs/pull/3/head", &head]);
    temp
}

fn run(root: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_prost"))
        .args(args)
        .args(["--repo"])
        .arg(root)
        .output()
        .expect("prost");
    assert!(
        output.status.success(),
        "prost {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn history_cli_indexes_status_and_search() {
    let temp = fixture();
    let root = temp.path();

    let summary: serde_json::Value =
        serde_json::from_str(&run(root, &["history", "index", "--format", "json"])).unwrap();
    assert_eq!(summary["commits"], 2);
    assert_eq!(summary["roots"], 1);
    assert_eq!(summary["branches"], 2);
    assert_eq!(summary["pull_requests"], 1);
    assert_eq!(summary["pull_refs"], 1);

    let status: serde_json::Value =
        serde_json::from_str(&run(root, &["history", "status", "--format", "json"])).unwrap();
    assert_eq!(status["commits"], 2);

    let search: serde_json::Value = serde_json::from_str(&run(
        root,
        &["history", "search", "feature", "--format", "json"],
    ))
    .unwrap();
    assert!(search["total_commits"].as_u64().unwrap() >= 1);
    assert!(search["commits"]
        .as_array()
        .unwrap()
        .iter()
        .any(|hit| hit["commit"]["subject"]
            .as_str()
            .is_some_and(|subject| subject.contains("feature"))));

    let pr: serde_json::Value =
        serde_json::from_str(&run(root, &["history", "search", "", "--format", "json"])).unwrap();
    assert_eq!(pr["prs"].as_array().unwrap().len(), 1);
    assert_eq!(pr["prs"][0]["pr"]["number"], 3);
}

#[test]
fn index_full_prints_the_combined_project_summary() {
    let temp = fixture();
    let root = temp.path();
    let summary: serde_json::Value =
        serde_json::from_str(&run(root, &["index", "--full", "--format", "json"])).unwrap();
    assert_eq!(summary["history"]["commits"], 2);
    assert_eq!(summary["history"]["pull_requests"], 1);
    assert_eq!(summary["history"]["local_ref_pull_requests"], 1);
    assert_eq!(summary["history"]["inferred_pull_requests"], 0);
    assert_eq!(summary["history"]["github_pull_requests"], 0);
    assert_eq!(summary["current"]["files_indexed"], 2);
    assert!(summary["threads"].as_u64().unwrap() >= 1);
    assert!(summary["history_bytes"].as_u64().unwrap() > 0);
    assert!(summary["index_bytes"].as_u64().unwrap() > 0);
    assert!(!summary["fetch_prs"].as_bool().unwrap());

    let text = run(root, &["index", "--full", "--format", "text"]);
    assert!(text.contains("indexed project"));
    assert!(text.contains("history"));
    assert!(text.contains("commits"));
    assert!(text.contains("tree"));
    assert!(text.contains("prs     1 local ref"));
}

#[test]
fn progress_lines_go_to_stderr_and_no_progress_silences_them() {
    let temp = fixture();
    let root = temp.path();
    let output = Command::new(env!("CARGO_BIN_EXE_prost"))
        .args(["index", "--full", "--format", "json", "--repo"])
        .arg(root)
        .output()
        .expect("prost");
    assert!(
        output.status.success(),
        "prost failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["history"]["commits"], 2);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("step "));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("step 1/4"));
    assert!(stderr.contains("step 2/4"));
    assert!(stderr.contains("step 3/4"));
    assert!(stderr.contains("step 4/4"));
    assert!(stderr.contains("files found"));
    assert!(stderr.contains("commits found"));
    assert!(stderr.contains("pull requests found"));
    assert!(stderr.contains("ETA"));

    let quiet = Command::new(env!("CARGO_BIN_EXE_prost"))
        .args([
            "index",
            "--full",
            "--no-progress",
            "--format",
            "json",
            "--repo",
        ])
        .arg(root)
        .output()
        .expect("prost");
    assert!(quiet.status.success());
    let quiet_stderr = String::from_utf8_lossy(&quiet.stderr);
    assert!(!quiet_stderr.contains("step "));
}
