//! Characterization tests for the semantic matcher. These build symbols
//! directly so they pin matching behavior without depending on tree-sitter.

use cdiff_core::diff_units;
use cdiff_core::hash::{hash_identity, hash_tokens, shingles};
use cdiff_core::model::{
    FileUnit, Language, ParseQuality, SourceRange, Symbol, SymbolKind, SymbolMetadata, Token,
};
use cdiff_core::schema::{ChangeCounts, ChangeType, FileChangeType, Options};
use cdiff_core::{diff_symbols, MatchContext};

fn symbol(file: &str, name: &str, body: &[&str], line: u32) -> Symbol {
    symbol_with_signature(file, name, body, line, &[name])
}

fn symbol_with_signature(
    file: &str,
    name: &str,
    body: &[&str],
    line: u32,
    signature: &[&str],
) -> Symbol {
    let signature_tokens: Vec<Token> = signature
        .iter()
        .map(|token| Token::new("identifier", *token, true))
        .collect();
    let body_tokens: Vec<Token> = body
        .iter()
        .map(|token| Token::new("identifier", *token, true))
        .collect();
    let signature_hash = hash_tokens("sig:function", &signature_tokens);
    let body_hash = hash_tokens("body:function", &body_tokens);
    Symbol {
        id: format!("sym_{file}_{name}"),
        kind: SymbolKind::Function,
        name: name.to_string(),
        qualified_name: name.to_string(),
        parent: None,
        metadata: SymbolMetadata::default(),
        container: None,
        file: file.to_string(),
        range: SourceRange {
            start_line: line,
            start_column: 1,
            end_line: line,
            end_column: 2,
        },
        signature_text: format!("function {}()", signature.join(" ")),
        signature_tokens,
        body_tokens: body_tokens.clone(),
        signature_hash,
        body_hash,
        identity_hash: hash_identity("function", name, &signature_hash, &body_hash),
        shingles: shingles(&body_tokens, 3),
        is_public: true,
        branch: None,
        parse_quality: ParseQuality::Ok,
    }
}

fn unit(path: &str, symbols: Vec<Symbol>) -> FileUnit {
    FileUnit::new(
        path,
        Language::TypeScript,
        "",
        symbols,
        ParseQuality::Ok,
        Vec::new(),
    )
}

#[test]
fn identical_symbols_produce_no_changes() {
    let old = unit(
        "src/a.ts",
        vec![symbol(
            "src/a.ts",
            "alpha",
            &["a", "+", "b", "*", "2", ";"],
            1,
        )],
    );
    let new = unit(
        "src/a.ts",
        vec![symbol(
            "src/a.ts",
            "alpha",
            &["a", "+", "b", "*", "2", ";"],
            1,
        )],
    );

    let result = diff_units(&old, &new, &Options::default());
    assert!(result.changes.is_empty(), "{:?}", result.changes);
    assert!(result.file_changes.is_empty());
}

#[test]
fn same_body_with_a_new_name_is_a_rename() {
    let body = ["a", "+", "b", "*", "2", ";"];
    let old = unit("src/a.ts", vec![symbol("src/a.ts", "alpha", &body, 1)]);
    let new = unit("src/a.ts", vec![symbol("src/a.ts", "beta", &body, 1)]);

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Rename);
    assert_eq!(change.old.as_ref().unwrap().qualified_name, "alpha");
    assert_eq!(change.new.as_ref().unwrap().qualified_name, "beta");
    assert_eq!(
        change.attributes.get("renamed_from"),
        Some(&serde_json::Value::String("alpha".to_string()))
    );
}

#[test]
fn unrelated_symbols_are_added_and_removed() {
    let old = unit(
        "src/a.ts",
        vec![symbol(
            "src/a.ts",
            "alpha",
            &["left", "right", "up", "down", "x", ";"],
            1,
        )],
    );
    let new = unit(
        "src/a.ts",
        vec![symbol(
            "src/a.ts",
            "omega",
            &["red", "green", "blue", "cyan", "y", ";"],
            9,
        )],
    );

    let result = diff_units(&old, &new, &Options::default());
    let kinds: Vec<_> = result.changes.iter().map(|change| change.kind).collect();
    assert_eq!(kinds.len(), 2, "{:?}", result.changes);
    assert!(kinds.contains(&ChangeType::Remove));
    assert!(kinds.contains(&ChangeType::Add));
}

#[test]
fn renames_pair_one_to_one() {
    let bodies = [
        ["a", "+", "1", "*", "2", ";"],
        ["b", "-", "2", "*", "3", ";"],
        ["c", "/", "3", "*", "4", ";"],
    ];
    let old = unit(
        "src/a.ts",
        bodies
            .iter()
            .enumerate()
            .map(|(idx, body)| symbol("src/a.ts", &format!("old_{idx}"), body, idx as u32 + 1))
            .collect(),
    );
    let new = unit(
        "src/a.ts",
        bodies
            .iter()
            .enumerate()
            .rev()
            .map(|(idx, body)| symbol("src/a.ts", &format!("new_{idx}"), body, idx as u32 + 1))
            .collect(),
    );

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 3, "{:?}", result.changes);
    let mut old_names: Vec<_> = result
        .changes
        .iter()
        .map(|change| change.old.as_ref().unwrap().qualified_name.clone())
        .collect();
    let mut new_names: Vec<_> = result
        .changes
        .iter()
        .map(|change| change.new.as_ref().unwrap().qualified_name.clone())
        .collect();
    old_names.sort();
    new_names.sort();
    old_names.dedup();
    new_names.dedup();
    assert_eq!(old_names.len(), 3);
    assert_eq!(new_names.len(), 3);
    assert!(result
        .changes
        .iter()
        .all(|change| change.kind == ChangeType::Rename));
}

#[test]
fn different_paths_report_a_file_rename_and_a_symbol_move() {
    let body = ["a", "+", "b", "*", "2", ";"];
    let old = unit("src/a.ts", vec![symbol("src/a.ts", "alpha", &body, 1)]);
    let new = unit("src/b.ts", vec![symbol("src/b.ts", "alpha", &body, 1)]);

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.file_changes.len(), 1, "{:?}", result.file_changes);
    assert_eq!(result.file_changes[0].kind, FileChangeType::Rename);
    assert_eq!(result.file_changes[0].old_path.as_deref(), Some("src/a.ts"));
    assert_eq!(result.file_changes[0].new_path.as_deref(), Some("src/b.ts"));
    // An unchanged symbol that moved with its file collapses into the file
    // change instead of being reported twice.
    assert!(result.changes.is_empty(), "{:?}", result.changes);
}

#[test]
fn output_is_deterministic_across_runs() {
    let old = unit(
        "src/a.ts",
        vec![
            symbol("src/a.ts", "alpha", &["a", "+", "1", "*", "2", ";"], 1),
            symbol("src/a.ts", "beta", &["b", "-", "2", "*", "3", ";"], 5),
            symbol("src/a.ts", "gamma", &["c", "/", "3", "*", "4", ";"], 9),
        ],
    );
    let new = unit(
        "src/a.ts",
        vec![
            symbol("src/a.ts", "beta", &["b", "-", "2", "*", "3", ";"], 1),
            symbol("src/a.ts", "gamma", &["c", "/", "3", "*", "4", ";"], 5),
            symbol("src/a.ts", "alpha", &["a", "+", "1", "*", "2", ";"], 9),
        ],
    );

    let first =
        serde_json::to_string(&diff_units(&old, &new, &Options::default()).changes).unwrap();
    for _ in 0..25 {
        let next =
            serde_json::to_string(&diff_units(&old, &new, &Options::default()).changes).unwrap();
        assert_eq!(first, next);
    }
}

#[test]
fn rename_inside_a_moved_file_still_matches() {
    // A tiny body with a dissimilar name only matches because the whole-file
    // move makes the two paths the same logical file.
    let old = unit(
        "src/old.ts",
        vec![symbol("src/old.ts", "fetch", &["id", ";"], 1)],
    );
    let new = unit(
        "src/new.ts",
        vec![symbol("src/new.ts", "get", &["id", ";"], 1)],
    );

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.file_changes.len(), 1, "{:?}", result.file_changes);
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(
        result.changes[0].old.as_ref().unwrap().qualified_name,
        "fetch"
    );
    assert_eq!(
        result.changes[0].new.as_ref().unwrap().qualified_name,
        "get"
    );
}

#[test]
fn cross_file_move_is_one_row_with_both_locations() {
    let moved = ["const", "value", "=", "load", "(", "id", ")", ";"];
    let old = unit(
        "src/a.ts",
        vec![
            symbol("src/a.ts", "moveMe", &moved, 5),
            symbol("src/a.ts", "dropMe", &["return", "dropped", ";"], 10),
        ],
    );
    let new = unit(
        "src/b.ts",
        vec![
            symbol("src/b.ts", "moveMe", &moved, 1),
            symbol("src/b.ts", "newFn", &["return", "created", ";"], 6),
        ],
    );

    let result = diff_symbols(
        &old.symbols,
        &new.symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 3, "{:?}", result.changes);
    let moved_change = result
        .changes
        .iter()
        .find(|change| change.name == "moveMe")
        .expect("moveMe change");
    assert_eq!(moved_change.kind, ChangeType::Move);
    assert_eq!(moved_change.old.as_ref().unwrap().file, "src/a.ts");
    assert_eq!(moved_change.new.as_ref().unwrap().file, "src/b.ts");
    assert!(!result.changes.iter().any(|change| {
        change.name == "moveMe" && matches!(change.kind, ChangeType::Remove | ChangeType::Add)
    }));
    let counts = ChangeCounts::from_changes(&result.changes);
    assert_eq!(
        counts.add + counts.remove + counts.rename + counts.moved + counts.modify,
        result.changes.len()
    );
}

#[test]
fn move_with_body_change_is_one_move_with_aspects() {
    let old = unit(
        "src/a.ts",
        vec![symbol(
            "src/a.ts",
            "load",
            &[
                "const", "value", "=", "load", "(", "id", ")", ";", "return", "value", ";",
            ],
            2,
        )],
    );
    let new = unit(
        "src/b.ts",
        vec![symbol(
            "src/b.ts",
            "load",
            &[
                "const", "value", "=", "reload", "(", "id", ")", ";", "return", "value", ";",
            ],
            2,
        )],
    );

    let result = diff_symbols(
        &old.symbols,
        &new.symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Move);
    assert!(aspects(change).contains(&"body"));
}

#[test]
fn move_with_signature_change_is_one_move_with_signature_detail() {
    let body = ["a", "+", "b", "*", "2", ";"];
    let old = unit(
        "src/a.ts",
        vec![symbol_with_signature(
            "src/a.ts",
            "load",
            &body,
            2,
            &["load"],
        )],
    );
    let new = unit(
        "src/b.ts",
        vec![symbol_with_signature(
            "src/b.ts",
            "load",
            &body,
            2,
            &["load", "promise"],
        )],
    );

    let result = diff_symbols(
        &old.symbols,
        &new.symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Move);
    assert!(aspects(change).contains(&"signature"));
    let signature = change
        .attributes
        .get("signature")
        .expect("signature detail on move");
    assert!(signature.get("before").is_some());
    assert!(signature.get("after").is_some());
}

#[test]
fn copy_is_an_add_not_a_move() {
    let body = ["a", "+", "b", "*", "2", ";"];
    let old = unit("src/a.ts", vec![symbol("src/a.ts", "alpha", &body, 1)]);
    let new = unit("src/a.ts", vec![symbol("src/a.ts", "alpha", &body, 1)]);
    let copied = vec![
        new.symbols[0].clone(),
        symbol("src/copy.ts", "alpha", &body, 1),
    ];

    let result = diff_symbols(
        &old.symbols,
        &copied,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Add);
    assert_eq!(change.new.as_ref().unwrap().file, "src/copy.ts");
}

#[test]
fn same_name_in_unrelated_files_is_remove_plus_add() {
    let old = unit(
        "src/a.ts",
        vec![symbol(
            "src/a.ts",
            "init",
            &["connect", "database", "pool", "start", ";"],
            1,
        )],
    );
    let new = unit(
        "src/b.ts",
        vec![symbol(
            "src/b.ts",
            "init",
            &["render", "template", "cache", "flush", ";"],
            9,
        )],
    );

    let result = diff_symbols(
        &old.symbols,
        &new.symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 2, "{:?}", result.changes);
    let mut kinds: Vec<_> = result.changes.iter().map(|change| change.kind).collect();
    kinds.sort_by_key(|kind| kind.as_str());
    assert_eq!(kinds, vec![ChangeType::Add, ChangeType::Remove]);
    assert!(!result
        .changes
        .iter()
        .any(|change| change.kind == ChangeType::Move));
}

#[test]
fn duplicate_copies_of_a_moved_symbol_do_not_add_removals() {
    let moved_body = ["const", "env", "=", "read", "(", "path", ")", ";"];
    let copy_body = [
        "const", "env", "=", "read", "(", "path", ")", ";", "return", "env",
    ];
    // The duplicate-only file is visited first, as in the real consolidation.
    let old = unit(
        "scripts/old-copy.ts",
        vec![symbol("scripts/old-copy.ts", "loadEnv", &moved_body, 10)],
    );
    let primary_old = [
        symbol("scripts/primary.ts", "loadEnv", &copy_body, 7),
        symbol(
            "scripts/primary.ts",
            "chunkByCell",
            &["chunk", "items", "by", "cell", ";"],
            24,
        ),
    ];
    let mut old_symbols = old.symbols.clone();
    old_symbols.extend(primary_old);

    let new = unit(
        "scripts/new.ts",
        vec![symbol("scripts/new.ts", "loadEnv", &moved_body, 31)],
    );

    let result = diff_symbols(
        &old_symbols,
        &new.symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 2, "{:?}", result.changes);
    let moved = result
        .changes
        .iter()
        .find(|change| change.name == "loadEnv")
        .expect("loadEnv move");
    assert_eq!(moved.kind, ChangeType::Move);
    assert_eq!(
        moved.old.as_ref().unwrap().file,
        "scripts/primary.ts",
        "the move should originate from the file with unique content"
    );
    let removed: Vec<_> = result
        .changes
        .iter()
        .filter(|change| change.kind == ChangeType::Remove)
        .map(|change| change.name.as_str())
        .collect();
    assert_eq!(removed, vec!["chunkByCell"]);
    let counts = ChangeCounts::from_changes(&result.changes);
    assert_eq!(counts.moved, 1);
    assert_eq!(counts.remove, 1);
    assert_eq!(
        counts.add + counts.remove + counts.rename + counts.moved + counts.modify,
        result.changes.len()
    );
}

fn aspects(change: &cdiff_core::schema::Change) -> Vec<&str> {
    change
        .attributes
        .get("aspects")
        .and_then(|value| value.as_array())
        .map(|values| values.iter().filter_map(|value| value.as_str()).collect())
        .unwrap_or_default()
}

#[test]
fn copy_does_not_consume_a_renamed_survivor() {
    let body = ["const", "value", "=", "load", "(", "id", ")", ";"];
    let other = ["return", "cached", "value", ";"];
    let old = unit(
        "src/a.ts",
        vec![
            symbol("src/a.ts", "load", &body, 2),
            symbol("src/a.ts", "keep", &other, 8),
        ],
    );
    let new = unit(
        "src/a.ts",
        vec![
            symbol("src/a.ts", "read", &body, 2),
            symbol("src/a.ts", "keep", &other, 8),
        ],
    );
    let mut new_symbols = new.symbols.clone();
    new_symbols.push(symbol("src/copy.ts", "load", &body, 2));

    let result = diff_symbols(
        &old.symbols,
        &new_symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 2, "{:?}", result.changes);
    let rename = result
        .changes
        .iter()
        .find(|change| change.kind == ChangeType::Rename)
        .expect("the surviving declaration is renamed");
    assert_eq!(rename.name, "read");
    assert_eq!(rename.new.as_ref().unwrap().file, "src/a.ts");
    let added = result
        .changes
        .iter()
        .find(|change| change.kind == ChangeType::Add)
        .expect("the copy is an addition");
    assert_eq!(added.name, "load");
    assert_eq!(added.new.as_ref().unwrap().file, "src/copy.ts");
    assert!(!result
        .changes
        .iter()
        .any(|change| change.kind == ChangeType::Move));
}
