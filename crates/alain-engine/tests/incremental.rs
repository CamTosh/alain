use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use alain_engine::Repo;
use tempfile::TempDir;

fn git(repo: &std::path::Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Incremental Test")
        .env("GIT_AUTHOR_EMAIL", "incremental@example.test")
        .env("GIT_COMMITTER_NAME", "Incremental Test")
        .env("GIT_COMMITTER_EMAIL", "incremental@example.test")
        .output()
        .expect("git");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn changed_files_are_reparsed_and_removed_files_disappear() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "commit.gpgsign", "false"]);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.ts"),
        "export function oldName() { return 1; }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/use.ts"),
        "import { oldName } from \"./lib\";\nconst value = oldName();\n",
    )
    .unwrap();
    fs::write(root.join("src/remove.ts"), "export const removed = 1;\n").unwrap();
    git(root, &["add", "-A"]);
    git(root, &["commit", "-q", "-m", "first"]);

    let repo = Repo::open(root).unwrap();
    let first = repo.index().unwrap();
    assert!(first.symbols.iter().any(|symbol| symbol.name == "oldName"));

    fs::write(
        root.join("src/lib.ts"),
        "export function newName() { return 2; }\n",
    )
    .unwrap();
    fs::write(
        root.join("src/use.ts"),
        "import { newName } from \"./lib\";\nconst value = newName();\n",
    )
    .unwrap();
    fs::write(
        root.join("src/extra.ts"),
        "export function extra() { return 3; }\n",
    )
    .unwrap();
    fs::remove_file(root.join("src/remove.ts")).unwrap();

    let dirty: BTreeSet<String> = ["src/lib.ts", "src/use.ts", "src/extra.ts", "src/remove.ts"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let second = repo
        .update_index_with_changes(&first, &dirty, None)
        .unwrap();
    let full = repo.build_index().unwrap();

    assert!(second.symbols.iter().any(|symbol| symbol.name == "newName"));
    assert!(second.symbols.iter().any(|symbol| symbol.name == "extra"));
    assert!(!second.symbols.iter().any(|symbol| symbol.name == "oldName"));
    assert!(!second.symbols.iter().any(|symbol| symbol.name == "removed"));
    assert!(second.files.iter().all(|file| file.path != "src/remove.ts"));

    let paths = |index: &alain_core::Index| -> Vec<String> {
        index.files.iter().map(|file| file.path.clone()).collect()
    };
    let names = |index: &alain_core::Index| -> Vec<String> {
        index
            .symbols
            .iter()
            .map(|symbol| symbol.qualified_name.clone())
            .collect()
    };
    assert_eq!(paths(&second), paths(&full));
    assert_eq!(second.names, full.names);
    assert_eq!(names(&second), names(&full));
    assert_eq!(second.refs.len(), full.refs.len());
    assert_eq!(second.skipped.len(), full.skipped.len());
}
