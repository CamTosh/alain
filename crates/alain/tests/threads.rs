use std::fs;
use std::path::Path;
use std::process::Command;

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

fn run(root: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_alain"))
        .args(args)
        .args(["--repo"])
        .arg(root)
        .output()
        .expect("alain");
    assert!(
        output.status.success(),
        "alain {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn thread_count_does_not_change_context_output() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.email", "threads@example.test"]);
    git(root, &["config", "user.name", "Threads Test"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    let mut source = String::new();
    for index in 0..5_000 {
        source.push_str(&format!(
            "export function handle_{index}(value: number) {{ return value + {index}; }}\n"
        ));
    }
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/many.ts"), source).unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "many declarations"]);
    let index = run(root, &["index", "--format", "json"]);
    assert!(index.contains("files_indexed"));

    let one = run(
        root,
        &[
            "--threads",
            "1",
            "context",
            "handle",
            "--no-diff",
            "--format",
            "json",
        ],
    );
    let four = run(
        root,
        &[
            "--threads",
            "4",
            "context",
            "handle",
            "--no-diff",
            "--format",
            "json",
        ],
    );
    assert_eq!(one, four);
    assert!(one.contains("handle_"));
}
