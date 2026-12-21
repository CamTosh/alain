//! Frozen, reviewed pack regression test.
//!
//! A change to the pack must be intentional. `PROST_BLESS_CANARY=1` rewrites
//! the expected file; the diff is reviewed like any other product change.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use prost_core::{ContextRequest, RevisionSpec};
use prost_engine::Repo;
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

fn copy_dir(from: &Path, to: &Path) {
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            fs::create_dir_all(&target).unwrap();
            copy_dir(&source, &target);
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::copy(source, target).unwrap();
        }
    }
}

fn canary_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../eval/canary/retry_billing")
        .canonicalize()
        .expect("canary fixture")
}

#[test]
fn reviewed_context_pack_does_not_drift() {
    let fixture = canary_dir();
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    copy_dir(&fixture.join("repo"), root);
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "canary@prost.dev"]);
    git(root, &["config", "user.name", "Prost Canary"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "canary base"]);
    copy_dir(&fixture.join("head"), root);

    let repo = Repo::open(root).unwrap();
    let index = repo.index().unwrap();
    let task = fs::read_to_string(fixture.join("task.txt")).unwrap();
    let request = ContextRequest {
        task: task.trim().to_string(),
        revision: Some(RevisionSpec::Worktree),
        ..ContextRequest::default()
    };
    let response = repo.context(&index, &request).unwrap();
    let actual = serde_json::to_value(response).unwrap();
    let expected_path = fixture.join("expected.json");

    if std::env::var_os("PROST_BLESS_CANARY").is_some() {
        fs::write(
            &expected_path,
            serde_json::to_string_pretty(&actual).unwrap() + "\n",
        )
        .unwrap();
        return;
    }

    let expected: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&expected_path).unwrap()).unwrap();
    assert_eq!(
        actual, expected,
        "the reviewed canary pack changed; inspect it, then bless deliberately with \
         PROST_BLESS_CANARY=1 and review the diff"
    );
}
