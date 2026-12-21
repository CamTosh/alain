//! Textual impact checks: stale references, call sites, and honesty flags.

use std::collections::BTreeMap;

use cdiff_core::impact::{
    attach_impact, attach_indexed_impact, mark_not_checked, search_name, ReferenceHit,
};
use cdiff_core::model::{SourceRange, SymbolKind};
use cdiff_core::schema::{Change, ChangeType, ImpactKind, ImpactStatus, Location};

fn change(kind: ChangeType, name: &str, renamed_from: Option<&str>) -> Change {
    let location = |line: u32, end: u32| Location {
        file: "src/api.ts".to_string(),
        qualified_name: name.to_string(),
        range: SourceRange {
            start_line: line,
            start_column: 1,
            end_line: end,
            end_column: 1,
        },
        branch: None,
    };
    let mut attributes = BTreeMap::new();
    if let Some(from) = renamed_from {
        attributes.insert(
            "renamed_from".to_string(),
            serde_json::Value::String(from.to_string()),
        );
    }
    let (old, new) = match kind {
        ChangeType::Add => (None, Some(location(1, 3))),
        ChangeType::Remove => (Some(location(1, 3)), None),
        _ => (Some(location(1, 3)), Some(location(1, 3))),
    };
    Change {
        id: format!("chg_{name}"),
        kind,
        symbol_kind: SymbolKind::Function,
        name: name.to_string(),
        old,
        new,
        confidence: 0.95,
        confidence_bucket: None,
        evidence: Vec::new(),
        attributes,
        hunks: Vec::new(),
        hunks_truncated: false,
        impact: None,
        role: None,
    }
}

fn hit(file: &str, line: u32, text: &str) -> ReferenceHit {
    ReferenceHit {
        file: file.to_string(),
        line,
        column: 1,
        text: text.to_string(),
        kind: cdiff_core::schema::ReferenceKind::Code,
    }
}

fn qualified_change(kind: ChangeType, name: &str, qualified: &str) -> Change {
    let mut change = change(kind, name, None);
    for location in [change.old.as_mut(), change.new.as_mut()]
        .into_iter()
        .flatten()
    {
        location.qualified_name = qualified.to_string();
    }
    change
}

#[test]
fn rename_reports_stale_references_and_excludes_the_declaration() {
    let mut changes = vec![change(ChangeType::Rename, "getUser", Some("fetchUser"))];
    let hits = vec![
        hit("src/api.ts", 1, "export function getUser(id: string) {"),
        hit("src/app.ts", 3, "fetchUser(id);"),
        hit("src/doc.md", 9, "Old: fetchUser"),
        hit("src/app.ts", 11, "fetchUserCache(id);"),
    ];
    attach_impact(&mut changes, &hits, "repo:worktree", 1, false, None);
    let impact = changes[0].impact.as_ref().unwrap();
    assert_eq!(impact.kind, ImpactKind::StaleReferences);
    assert_eq!(impact.status, ImpactStatus::ReferencesFound);
    assert_eq!(impact.references, 2, "{:?}", impact.sites);
    assert_eq!(impact.sites.len(), 1);
    assert!(impact.truncated);
    assert_eq!(impact.method, "text_scan");
    assert!(impact.note.as_deref().unwrap().contains("comments"));
}

#[test]
fn rename_with_no_remaining_reference_says_so_but_never_claims_a_type_check() {
    let mut changes = vec![change(ChangeType::Rename, "getUser", Some("fetchUser"))];
    let hits = vec![hit(
        "src/api.ts",
        1,
        "export function getUser(id: string) {",
    )];
    attach_impact(&mut changes, &hits, "repo:worktree", 5, false, None);
    let impact = changes[0].impact.as_ref().unwrap();
    assert_eq!(impact.status, ImpactStatus::NoReferencesFound);
    assert_eq!(impact.references, 0);
    assert!(impact.note.as_deref().unwrap().contains("textual"));
}

#[test]
fn signature_change_lists_call_sites_not_the_declaration() {
    let mut change = change(ChangeType::Modify, "saveUser", None);
    change
        .attributes
        .insert("aspects".to_string(), serde_json::json!(["signature"]));
    let mut changes = vec![change];
    let hits = vec![
        hit("src/api.ts", 1, "export function saveUser(user: User) {"),
        hit("src/app.ts", 4, "saveUser(user);"),
    ];
    attach_impact(&mut changes, &hits, "repo:HEAD", 5, false, None);
    let impact = changes[0].impact.as_ref().unwrap();
    assert_eq!(impact.kind, ImpactKind::CallSites);
    assert_eq!(impact.references, 1);
    assert_eq!(impact.sites[0].file, "src/app.ts");
    assert!(impact.note.as_deref().unwrap().contains("argument"));
}

#[test]
fn member_impact_ignores_bare_same_named_locals_in_other_files() {
    let mut changes = vec![qualified_change(
        ChangeType::Remove,
        "cookie",
        "Store.cookie",
    )];
    let hits = vec![
        hit("src/other.ts", 3, "const cookie = parse();"),
        hit("src/other.ts", 4, "return cookie;"),
        hit("src/other.ts", 10, "this.cookie = 1;"),
        hit("src/other.ts", 11, "store.cookie = 2;"),
        hit("src/other.ts", 12, "Store.cookie;"),
        hit("src/api.ts", 2, "cookie = 1;"),
    ];
    attach_impact(&mut changes, &hits, "repo:worktree", 10, false, None);
    let impact = changes[0].impact.as_ref().unwrap();
    assert_eq!(
        impact.references, 4,
        "bare locals in other files must not count: {:?}",
        impact.sites
    );
    assert!(
        impact
            .note
            .as_deref()
            .unwrap()
            .contains("only qualified or member-access"),
        "{:?}",
        impact.note
    );
}

#[test]
fn top_level_impact_still_counts_bare_references() {
    let mut changes = vec![change(ChangeType::Remove, "fetchUser", None)];
    let hits = vec![
        hit("src/other.ts", 3, "fetchUser(id);"),
        hit("src/other.ts", 4, "const x = cookie;"),
    ];
    attach_impact(&mut changes, &hits, "repo:worktree", 10, false, None);
    let impact = changes[0].impact.as_ref().unwrap();
    assert_eq!(impact.references, 1, "{:?}", impact.sites);
    assert!(
        !impact.note.as_deref().unwrap().contains("member"),
        "{:?}",
        impact.note
    );
}

#[test]
fn member_call_sites_use_member_access_only() {
    let mut change = qualified_change(ChangeType::Modify, "save", "File.save");
    change
        .attributes
        .insert("aspects".to_string(), serde_json::json!(["signature"]));
    let mut changes = vec![change];
    let hits = vec![
        hit("src/other.ts", 3, "const save = 1;"),
        hit("src/other.ts", 4, "file.save(data);"),
        hit("src/other.ts", 5, "this.save(data);"),
    ];
    attach_impact(&mut changes, &hits, "repo:worktree", 10, false, None);
    let impact = changes[0].impact.as_ref().unwrap();
    assert_eq!(impact.references, 2, "{:?}", impact.sites);
}

#[test]
fn non_reference_changes_have_no_impact_object_and_off_marks_checked_ones() {
    let mut changes = vec![
        change(ChangeType::Add, "newThing", None),
        change(ChangeType::Rename, "getUser", Some("fetchUser")),
    ];
    assert!(search_name(&changes[0]).is_none());
    assert!(search_name(&changes[1]).is_some());
    mark_not_checked(&mut changes, "impact checks disabled");
    assert!(changes[0].impact.is_none());
    let impact = changes[1].impact.as_ref().unwrap();
    assert_eq!(impact.status, ImpactStatus::NotChecked);
    assert_eq!(impact.scope, "none");
}

#[test]
fn rename_plus_modify_still_checks_the_old_name() {
    let mut change = change(ChangeType::Modify, "getUser", Some("fetchUser"));
    change.attributes.insert(
        "aspects".to_string(),
        serde_json::json!(["signature", "body"]),
    );
    let (name, kind) = search_name(&change).expect("impact target");
    assert_eq!(name, "fetchUser");
    assert_eq!(kind, ImpactKind::StaleReferences);

    let mut changes = vec![change];
    let hits = vec![hit("src/app.ts", 3, "fetchUser(id);")];
    attach_impact(&mut changes, &hits, "repo:worktree", 5, false, None);
    let impact = changes[0].impact.as_ref().unwrap();
    assert_eq!(impact.kind, ImpactKind::StaleReferences);
    assert_eq!(impact.references, 1);
}

#[test]
fn a_pure_move_has_no_reference_check() {
    let mut change = change(ChangeType::Move, "saveUser", None);
    change.old = Some(Location {
        file: "src/old.ts".to_string(),
        qualified_name: "saveUser".to_string(),
        range: SourceRange {
            start_line: 1,
            start_column: 1,
            end_line: 3,
            end_column: 1,
        },
        branch: None,
    });
    change.new = Some(Location {
        file: "src/new.ts".to_string(),
        qualified_name: "saveUser".to_string(),
        range: SourceRange {
            start_line: 1,
            start_column: 1,
            end_line: 3,
            end_column: 1,
        },
        branch: None,
    });
    assert!(search_name(&change).is_none());
}

#[test]
fn document_key_and_section_renames_are_not_code_references() {
    let mut change = change(ChangeType::Rename, "Usage", Some("Usage guide"));
    for location in [change.old.as_mut(), change.new.as_mut()]
        .into_iter()
        .flatten()
    {
        location.file = "README.md".to_string();
    }
    assert!(search_name(&change).is_none());
}

#[test]
fn a_stale_old_name_on_the_new_declaration_line_still_counts() {
    let mut changes = vec![change(ChangeType::Rename, "getUser", Some("fetchUser"))];
    let hits = vec![hit(
        "src/api.ts",
        1,
        "export function getUser() {} // fetchUser still in a comment",
    )];
    attach_impact(&mut changes, &hits, "repo:worktree", 5, false, None);
    let impact = changes[0].impact.as_ref().unwrap();
    assert_eq!(impact.references, 1, "{:?}", impact.sites);
    assert_eq!(impact.status, ImpactStatus::ReferencesFound);
}

#[test]
fn indexed_impact_separates_code_from_comment_and_string_hits() {
    let mut changes = vec![change(ChangeType::Rename, "getUser", Some("fetchUser"))];
    let mut code = hit("src/app.ts", 3, "fetchUser(id);");
    let mut comment = hit("src/app.ts", 4, "// fetchUser is gone");
    let mut quoted = hit("src/app.ts", 5, "const s = \"fetchUser\";");
    code.kind = cdiff_core::schema::ReferenceKind::Code;
    comment.kind = cdiff_core::schema::ReferenceKind::Comment;
    quoted.kind = cdiff_core::schema::ReferenceKind::String;
    attach_indexed_impact(
        &mut changes,
        &[code, comment, quoted],
        "repo:worktree",
        5,
        false,
    );
    let impact = changes[0].impact.as_ref().unwrap();
    assert_eq!(impact.method, "index");
    assert_eq!(impact.references, 3);
    assert_eq!(impact.code_references, 1);
    assert_eq!(impact.text_references, 2);
    assert_eq!(
        impact.sites[0].kind,
        cdiff_core::schema::ReferenceKind::Code
    );
    assert_eq!(
        impact.sites[1].kind,
        cdiff_core::schema::ReferenceKind::Comment
    );
    assert_eq!(
        impact.sites[2].kind,
        cdiff_core::schema::ReferenceKind::String
    );
}
