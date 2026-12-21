//! Agent-facing git behavior: honest coverage, impact sites, manifest, scope
//! accounting and paging. Builds a throwaway repository; skips if git is not
//! available.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cdiff_core::schema::{Detail, DiffRequest, ImpactMode, ImpactStatus, Options, RequestSource};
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

fn setup() -> TempRepo {
    static SEQUENCE: AtomicUsize = AtomicUsize::new(0);
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "cdiff-agent-{}-{unique}-{sequence}",
        std::process::id()
    ));
    fs::create_dir_all(&path).unwrap();
    let init = Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&path)
        .status()
        .unwrap();
    assert!(init.success());

    write(
        &path.join("src/api.ts"),
        "export function fetchUser(id: string) {\n  return db.find(id);\n}\n\nexport function saveUser(user: string) {\n  return db.save(user);\n}\n",
    );
    write(
        &path.join("src/app.ts"),
        "import { fetchUser } from \"./api\";\nexport function run() {\n  return fetchUser(\"1\");\n}\n",
    );
    write(&path.join("README.md"), "# App\n\nUses fetchUser.\n");
    write(
        &path.join("src/legacy.ts"),
        "export const legacy = fetchUser(\"1\");\n// fetchUser in a comment\nexport const label = \"fetchUser\";\n",
    );
    write(&path.join("notes.txt"), "plain text that has no adapter\n");
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-qm", "base"]);

    // Rename in code, update the call site, leave README stale, change a
    // Markdown section and an unsupported file so coverage must be honest.
    write(
        &path.join("src/api.ts"),
        "export function getUser(id: string) {\n  return db.find(id);\n}\n\nexport function saveUser(user: string) {\n  return db.save(user);\n}\n",
    );
    write(
        &path.join("src/app.ts"),
        "import { getUser } from \"./api\";\nexport function run() {\n  return getUser(\"1\");\n}\n",
    );
    write(
        &path.join("README.md"),
        "# App\n\nUses fetchUser.\n\nMore docs.\n",
    );
    write(
        &path.join("notes.txt"),
        "plain text that still has no adapter\n",
    );
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-qm", "change"]);

    TempRepo { path }
}

fn request(repo: &Path, options: Options) -> DiffRequest {
    DiffRequest {
        source: RequestSource::Git {
            repo: repo.display().to_string(),
            from: Some("HEAD~1".to_string()),
            to: Some("HEAD".to_string()),
            revspec: None,
            staged: false,
            base: None,
            merge_base: false,
            paths: Vec::new(),
        },
        options,
    }
}

#[test]
fn agent_contract_has_hunks_impact_coverage_manifest_scope_and_pages() {
    if !git_available() {
        eprintln!("git is not available; skipping");
        return;
    }
    let repo = setup();

    let response = Engine::execute(request(&repo.path, Options::default())).unwrap();
    assert_eq!(response.detail, Detail::Full);
    assert_eq!(response.coverage.files_seen, 4, "{:?}", response.coverage);
    assert_eq!(response.coverage.files_parsed, 3, "{:?}", response.coverage);
    assert_eq!(response.coverage.files_skipped, 1);
    assert!(
        response.summary.contains("unparsed"),
        "{}",
        response.summary
    );
    assert!(response
        .risk
        .reasons
        .iter()
        .any(|reason| reason == "unparsed_changed_files"));
    assert_eq!(
        response.coverage.impact_scan.as_ref().unwrap().scope,
        "repo:HEAD"
    );

    let rename = response
        .changes
        .iter()
        .find(|change| change.kind == cdiff_core::schema::ChangeType::Rename)
        .expect("rename change");
    assert_eq!(rename.name, "getUser");
    assert!(!rename.hunks.is_empty(), "rename declaration snippet");
    let impact = rename.impact.as_ref().expect("impact on rename");
    assert_eq!(impact.status, ImpactStatus::ReferencesFound);
    assert!(
        impact.sites.iter().any(|site| site.file == "README.md"),
        "stale README reference must be reported: {:?}",
        impact.sites
    );
    assert!(impact.references >= 1);

    let markdown = response
        .changes
        .iter()
        .find(|change| change.symbol_kind == cdiff_core::model::SymbolKind::Module)
        .expect("markdown section change");
    assert_eq!(markdown.name, "App");

    // Indexed impact classifies code vs comment/string hits. `src/legacy.ts`
    // is unchanged, so this is a whole-repo reference, not a changed-file one.
    let indexed = Engine::execute(request(
        &repo.path,
        Options {
            impact: ImpactMode::Indexed,
            ..Default::default()
        },
    ))
    .unwrap();
    let indexed_impact = indexed
        .changes
        .iter()
        .find(|change| change.kind == cdiff_core::schema::ChangeType::Rename)
        .and_then(|change| change.impact.as_ref())
        .expect("indexed impact");
    assert_eq!(indexed_impact.method, "index");
    assert!(indexed_impact.code_references >= 1, "{indexed_impact:?}");
    assert!(indexed_impact.text_references >= 2, "{indexed_impact:?}");
    assert!(indexed_impact
        .sites
        .iter()
        .any(|site| site.kind == cdiff_core::schema::ReferenceKind::Code));
    let scan = indexed.coverage.impact_scan.as_ref().unwrap();
    assert_eq!(scan.method, "index");
    assert!(scan.files_total >= scan.files_scanned);

    // `detail: summary` keeps the semantic changes but drops snippets and
    // reference checks, so an agent can choose the payload size deliberately.
    let summary = Engine::execute(request(
        &repo.path,
        Options {
            detail: Detail::Summary,
            ..Default::default()
        },
    ))
    .unwrap();
    assert_eq!(summary.detail, Detail::Summary);
    assert!(!summary.changes.is_empty());
    assert!(summary.changes.iter().all(|change| change.hunks.is_empty()));
    assert!(summary.changes.iter().all(|change| change.impact.is_none()));

    // --stat / manifest: cheap, parse-free and still a complete file listing.
    let manifest_options = Options {
        detail: Detail::Manifest,
        ..Default::default()
    };
    let manifest = Engine::execute(request(&repo.path, manifest_options)).unwrap();
    assert_eq!(manifest.detail, Detail::Manifest);
    assert!(manifest.coverage.manifest_only);
    assert_eq!(manifest.coverage.files_seen, 4);
    assert_eq!(manifest.stats.files_parsed, 0);
    assert!(manifest.changes.is_empty());
    assert!(manifest.summary.contains("Manifest only"));
    assert_eq!(manifest.file_changes.len(), 4);
    assert!(manifest
        .file_changes
        .iter()
        .any(|change| change.kind == cdiff_core::schema::FileChangeType::Modify));
    assert!(manifest
        .file_changes
        .iter()
        .all(|change| change.insertions.is_some()));

    // Manifests page too: a 400-file change must not dump every row at once.
    let manifest_page = Engine::execute(request(
        &repo.path,
        Options {
            detail: Detail::Manifest,
            limit: 2,
            ..Default::default()
        },
    ))
    .unwrap();
    assert_eq!(manifest_page.file_changes.len(), 2);
    let page = manifest_page.pagination.expect("manifest pagination");
    assert_eq!(page.files.total, 4);
    assert_eq!(page.files.returned, 2);
    assert!(page.files.has_more);
    assert!(page.hint.as_deref().unwrap_or("").contains("files"));

    // Scope accounting: excluded files are counted, not silently vanished.
    let scoped_options = Options {
        impact: ImpactMode::Off,
        ..Default::default()
    };
    let mut scoped = request(&repo.path, scoped_options);
    if let RequestSource::Git { paths, .. } = &mut scoped.source {
        paths.push("src/".to_string());
    }
    let scoped = Engine::execute(scoped).unwrap();
    assert_eq!(scoped.coverage.files_seen, 2);
    assert_eq!(scoped.coverage.excluded_files, 2);
    assert_eq!(
        scoped.coverage.excluded,
        vec!["README.md".to_string(), "notes.txt".to_string()]
    );
    assert_eq!(scoped.coverage.scope, vec!["src/".to_string()]);
    assert!(scoped.summary.contains("outside the path scope"));
    let scoped_rename = scoped
        .changes
        .iter()
        .find(|change| change.kind == cdiff_core::schema::ChangeType::Rename)
        .unwrap();
    assert_eq!(
        scoped_rename.impact.as_ref().unwrap().status,
        ImpactStatus::NotChecked
    );

    // Paging keeps the total and points at the next page.
    let page_options = Options {
        limit: 1,
        impact: ImpactMode::Off,
        ..Default::default()
    };
    let page = Engine::execute(request(&repo.path, page_options)).unwrap();
    assert_eq!(page.changes.len(), 1);
    let pagination = page.pagination.expect("pagination");
    assert_eq!(pagination.changes.total, response.changes.len());
    assert_eq!(pagination.changes.returned, 1);
    assert!(pagination.changes.has_more);

    // Untracked worktree files are changes too. A clean semantic diff must not
    // hide a file the agent just created.
    write(&repo.path.join("src/new.ts"), "export const created = 1;\n");
    let worktree_request = DiffRequest {
        source: RequestSource::Git {
            repo: repo.path.display().to_string(),
            from: Some("HEAD".to_string()),
            to: Some("WORKTREE".to_string()),
            revspec: None,
            staged: false,
            base: None,
            merge_base: false,
            paths: Vec::new(),
        },
        options: Options {
            impact: ImpactMode::Off,
            ..Default::default()
        },
    };
    let worktree = Engine::execute(worktree_request).unwrap();
    assert_eq!(worktree.coverage.files_seen, 1, "{:?}", worktree.coverage);
    assert_eq!(worktree.coverage.files_parsed, 1);
    assert!(worktree
        .file_changes
        .iter()
        .any(|change| change.new_path.as_deref() == Some("src/new.ts")));

    let worktree_manifest = Engine::execute(DiffRequest {
        source: RequestSource::Git {
            repo: repo.path.display().to_string(),
            from: Some("HEAD".to_string()),
            to: Some("WORKTREE".to_string()),
            revspec: None,
            staged: false,
            base: None,
            merge_base: false,
            paths: Vec::new(),
        },
        options: Options {
            detail: Detail::Manifest,
            ..Default::default()
        },
    })
    .unwrap();
    assert_eq!(worktree_manifest.coverage.files_seen, 1);
    assert!(worktree_manifest
        .file_changes
        .iter()
        .any(|change| change.new_path.as_deref() == Some("src/new.ts")
            && change.kind == cdiff_core::schema::FileChangeType::Add));

    // A rename crossing the scope boundary is one changed file, not an
    // excluded second file; the split is reported instead.
    git(&repo.path, &["add", "-A"]);
    git(&repo.path, &["commit", "-qm", "with-new"]);
    fs::create_dir_all(repo.path.join("lib")).unwrap();
    git(&repo.path, &["mv", "src/new.ts", "lib/new.ts"]);
    git(&repo.path, &["commit", "-qm", "cross-scope"]);
    let mut cross_scope = request(
        &repo.path,
        Options {
            impact: ImpactMode::Off,
            ..Default::default()
        },
    );
    if let RequestSource::Git { paths, .. } = &mut cross_scope.source {
        paths.push("src/".to_string());
    }
    let cross_scope = Engine::execute(cross_scope).unwrap();
    assert_eq!(cross_scope.coverage.files_seen, 1);
    assert_eq!(
        cross_scope.coverage.excluded_files, 0,
        "{:?}",
        cross_scope.coverage
    );
    assert!(cross_scope.coverage.excluded.is_empty());
    assert!(cross_scope
        .warnings
        .iter()
        .any(|warning| warning.code == "path_scope_split_rename"));
}

#[test]
fn git_diff_honours_public_only() {
    if !git_available() {
        eprintln!("git is not available; skipping");
        return;
    }
    let repo = setup();
    let api = repo.path.join("src/api.ts");
    write(
        &api,
        "export function getUser(id: string) {\n  return db.find(id);\n}\n\nexport function saveUser(user: string) {\n  return db.save(user);\n}\n\nfunction internalOne() {\n  return 1;\n}\n",
    );
    git(&repo.path, &["add", "-A"]);
    git(&repo.path, &["commit", "-qm", "private-one"]);
    write(
        &api,
        "export function getUser(id: string) {\n  return db.find(id);\n}\n\nexport function saveUser(user: string) {\n  return db.save(user);\n}\n\nfunction internalTwo() {\n  return 1;\n}\n",
    );
    git(&repo.path, &["add", "-A"]);
    git(&repo.path, &["commit", "-qm", "private-two"]);

    let all = Engine::execute(request(
        &repo.path,
        Options {
            impact: ImpactMode::Off,
            ..Default::default()
        },
    ))
    .unwrap();
    assert!(
        all.changes
            .iter()
            .any(|change| change.name == "internalTwo"),
        "{:?}",
        all.changes
    );

    let public = Engine::execute(request(
        &repo.path,
        Options {
            impact: ImpactMode::Off,
            public_only: true,
            ..Default::default()
        },
    ))
    .unwrap();
    assert!(
        public
            .changes
            .iter()
            .all(|change| change.name != "internalTwo"),
        "--public-only must drop private symbol changes: {:?}",
        public.changes
    );
    assert!(public.changes.is_empty(), "{:?}", public.changes);
}
