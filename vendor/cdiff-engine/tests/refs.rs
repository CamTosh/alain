//! Pre-edit reference lookup: `cdiff refs <symbol>` must answer "who uses
//! this?" before a change exists, reusing the indexed scanner.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cdiff_core::schema::{ImpactStatus, ReferenceKind};
use cdiff_engine::Engine;

struct TempRepo {
    path: PathBuf,
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn git(repo: &Path, args: &[&str]) {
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
    let path =
        std::env::temp_dir().join(format!("cdiff-refs-{}-{unique}-{seq}", std::process::id()));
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
    write(
        &path.join("src/app.ts"),
        "import { fetchUser } from \"./api\";\n// fetchUser is called on boot\nfetchUser(\"1\");\n",
    );
    write(
        &path.join("src/legacy.ts"),
        "export const label = \"fetchUser\";\n",
    );
    write(
        &path.join("src/user.ts"),
        "export interface User {\n  fetch(id: string): string;\n}\nexport function use(user: User) {\n  const fetch = 1;\n  return user.fetch(\"1\") + fetch;\n}\n",
    );
    write(
        &path.join("src/local-fetch.ts"),
        "const fetch = 1;\nexport const local = fetch;\n",
    );
    write(&path.join("README.md"), "# API\n\nUses fetchUser.\n");
    write(
        &path.join("config.json"),
        "{\n  \"handler\": \"fetchUser\"\n}\n",
    );
    write(
        &path.join("notes.txt"),
        "fetchUser in an unsupported file\n",
    );
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-qm", "base"]);
    TempRepo { path }
}

#[test]
fn refs_finds_code_comment_string_and_doc_mentions_before_any_edit() {
    if !git_available() {
        eprintln!("git is not available; skipping");
        return;
    }
    let repo = setup();
    let response = Engine::refs("fetchUser", repo.path.to_str(), 20).unwrap();
    assert_eq!(response.method, "index");
    assert_eq!(response.scope, "repo:worktree");
    assert_eq!(response.status, ImpactStatus::ReferencesFound);
    assert!(response.references >= 5, "{response:?}");
    assert!(response.code_references >= 2, "{response:?}");
    assert!(response.text_references >= 3, "{response:?}");
    assert!(response.files_scanned >= 5, "{response:?}");
    assert!(response.files_total >= response.files_scanned);
    for kind in [
        ReferenceKind::Code,
        ReferenceKind::Comment,
        ReferenceKind::String,
        ReferenceKind::Doc,
    ] {
        assert!(
            response.sites.iter().any(|site| site.kind == kind),
            "missing {kind:?} site: {:?}",
            response.sites
        );
    }
    assert!(response.sites.iter().any(|site| site.file == "README.md"));
    assert!(response.note.as_deref().unwrap_or("").contains("lexical"));
}

#[test]
fn refs_caps_sites_and_reports_qualified_searches() {
    if !git_available() {
        eprintln!("git is not available; skipping");
        return;
    }
    let repo = setup();
    let capped = Engine::refs("fetchUser", repo.path.to_str(), 2).unwrap();
    assert_eq!(capped.sites.len(), 2);
    assert!(capped.truncated);

    let qualified = Engine::refs("User.fetch", repo.path.to_str(), 5).unwrap();
    assert_eq!(qualified.pattern, "fetch");
    assert!(qualified
        .note
        .as_deref()
        .unwrap_or("")
        .contains("leaf `fetch`"));

    let missing = Engine::refs("definitelyNotHere", repo.path.to_str(), 5).unwrap();
    assert_eq!(missing.status, ImpactStatus::NoReferencesFound);
    assert_eq!(missing.references, 0);
    let empty = Engine::refs("  ", repo.path.to_str(), 5).unwrap_err();
    assert_eq!(empty.code(), "INVALID_REQUEST");
}

#[test]
fn refs_qualifies_members_by_container_file() {
    if !git_available() {
        eprintln!("git is not available; skipping");
        return;
    }
    let repo = setup();
    let qualified = Engine::refs("User.fetch", repo.path.to_str(), 50).unwrap();
    assert!(qualified.references >= 1, "{qualified:?}");
    assert!(
        qualified
            .sites
            .iter()
            .all(|site| site.file == "src/user.ts"),
        "bare `fetch` in a file that never mentions User must not count: {:?}",
        qualified.sites
    );
    assert!(
        qualified
            .sites
            .iter()
            .any(|site| site.excerpt.contains("user.fetch")),
        "{:?}",
        qualified.sites
    );
    assert!(qualified
        .note
        .as_deref()
        .unwrap_or("")
        .contains("files that mention the container"));
}
