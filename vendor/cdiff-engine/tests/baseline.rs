//! Worktree baselines: record a tree object, then diff only the edits made
//! after it. The snapshot must not touch refs, the index or the working tree.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cdiff_core::schema::{DiffRequest, Options, RequestSource};
use cdiff_engine::Engine;

struct TempRepo {
    path: PathBuf,
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn git_available() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

static SEQ: AtomicU64 = AtomicU64::new(0);

fn setup() -> TempRepo {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "cdiff-baseline-{}-{unique}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&path).unwrap();
    assert!(Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&path)
        .status()
        .unwrap()
        .success());
    write(
        &path.join("src/api.ts"),
        "export function fetchUser(id: string) {\n  return id;\n}\n",
    );
    write(&path.join("README.md"), "# API\n\nUses fetchUser.\n");
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-qm", "base"]);
    TempRepo { path }
}

fn request(from: &str, to: &str, options: Options) -> DiffRequest {
    DiffRequest {
        source: RequestSource::Git {
            repo: String::new(),
            from: Some(from.to_string()),
            to: Some(to.to_string()),
            revspec: None,
            staged: false,
            base: None,
            merge_base: false,
            paths: Vec::new(),
        },
        options,
    }
}

fn with_repo(mut request: DiffRequest, repo: &Path) -> DiffRequest {
    if let RequestSource::Git { repo: path, .. } = &mut request.source {
        *path = repo.display().to_string();
    }
    request
}

#[test]
fn baseline_snapshot_records_untracked_files_without_touching_git_state() {
    if !git_available() {
        eprintln!("git is not available; skipping");
        return;
    }
    let repo = setup();
    // Pre-existing untracked work belongs to the baseline, not to the edits
    // made after it.
    write(&repo.path.join("src/wip.ts"), "export const wip = 1;\n");

    let head_before = git(&repo.path, &["rev-parse", "HEAD"]);
    let status_before = git(&repo.path, &["status", "--porcelain=v1", "-uall"]);

    let baseline = Engine::snapshot_worktree(repo.path.to_str()).unwrap();
    assert_eq!(baseline.len(), 40, "expected a full tree id: {baseline}");
    assert_eq!(
        git(&repo.path, &["cat-file", "-t", &baseline]).trim(),
        "tree"
    );
    assert_eq!(git(&repo.path, &["rev-parse", "HEAD"]), head_before);
    assert_eq!(
        git(&repo.path, &["status", "--porcelain=v1", "-uall"]),
        status_before,
        "snapshot must not change the real index or working tree"
    );

    // Only these edits are new relative to the baseline.
    write(
        &repo.path.join("src/api.ts"),
        "export function getUser(id: string) {\n  return id;\n}\n",
    );
    write(&repo.path.join("src/wip.ts"), "export const wip = 2;\n");
    write(
        &repo.path.join("src/new.ts"),
        "export const created = true;\n",
    );

    let current = Engine::snapshot_worktree(repo.path.to_str()).unwrap();
    let response = Engine::execute(with_repo(
        request(&baseline, &current, Options::default()),
        &repo.path,
    ))
    .unwrap();

    assert_eq!(response.coverage.files_seen, 3, "{:?}", response.coverage);
    assert_eq!(response.coverage.files_parsed, 3);
    assert_eq!(git(&repo.path, &["rev-parse", "HEAD"]), head_before);
    let changed: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.clone()))
        .collect();
    assert!(
        changed.iter().any(
            |(kind, name)| *kind == cdiff_core::schema::ChangeType::Rename && name == "getUser"
        ),
        "the post-baseline rename must be the reported change: {changed:?}"
    );
    assert!(
        response
            .file_changes
            .iter()
            .any(|change| change.new_path.as_deref() == Some("src/new.ts")),
        "{:?}",
        response.file_changes
    );
    assert!(
        !response
            .file_changes
            .iter()
            .any(|change| change.new_path.as_deref() == Some("src/wip.ts")
                && change.kind == cdiff_core::schema::FileChangeType::Add),
        "src/wip.ts was already in the baseline and must not look newly added: {:?}",
        response.file_changes
    );
}

#[test]
fn an_immediate_baseline_diff_is_empty() {
    if !git_available() {
        eprintln!("git is not available; skipping");
        return;
    }
    let repo = setup();
    write(&repo.path.join("src/wip.ts"), "export const wip = 1;\n");
    let baseline = Engine::snapshot_worktree(repo.path.to_str()).unwrap();
    let current = Engine::snapshot_worktree(repo.path.to_str()).unwrap();
    let response = Engine::execute(with_repo(
        request(&baseline, &current, Options::default()),
        &repo.path,
    ))
    .unwrap();
    assert_eq!(response.coverage.files_seen, 0);
    assert_eq!(response.coverage.files_parsed, 0);
    assert!(response.changes.is_empty());
    assert_eq!(response.summary, "No changed files");
}
