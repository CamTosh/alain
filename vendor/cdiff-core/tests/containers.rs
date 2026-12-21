//! Characterization tests for the container-change model. Like the matcher
//! tests these build symbols and containers directly, so they pin the
//! container rules without depending on a grammar.

use cdiff_core::diff_units;
use cdiff_core::hash::{hash_identity, hash_tokens, shingles};
use cdiff_core::model::{
    Container, ContainerKind, ContainerOrigin, FileUnit, Language, ParseQuality, SourceRange,
    Symbol, SymbolKind, SymbolMetadata, Token,
};
use cdiff_core::schema::{ChangeType, Options};

fn range(line: u32) -> SourceRange {
    SourceRange {
        start_line: line,
        start_column: 1,
        end_line: line + 3,
        end_column: 2,
    }
}

#[allow(clippy::too_many_arguments)]
fn symbol(
    file: &str,
    kind: SymbolKind,
    name: &str,
    qualified_name: &str,
    parent: Option<&str>,
    container: Option<&Container>,
    body: &[&str],
    line: u32,
) -> Symbol {
    let signature_tokens = vec![Token::new("identifier", name, true)];
    let body_tokens: Vec<Token> = body
        .iter()
        .map(|token| Token::new("identifier", *token, true))
        .collect();
    let signature_hash = hash_tokens("sig:function", &signature_tokens);
    let body_hash = hash_tokens("body:function", &body_tokens);
    Symbol {
        id: format!("sym_{file}_{qualified_name}"),
        kind,
        name: name.to_string(),
        qualified_name: qualified_name.to_string(),
        parent: parent.map(str::to_string),
        metadata: SymbolMetadata::default(),
        container: container.map(|container| container.id.clone()),
        file: file.to_string(),
        range: range(line),
        signature_text: format!("function {name}()"),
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

fn unit(path: &str, symbols: Vec<Symbol>, containers: Vec<Container>) -> FileUnit {
    FileUnit::with_containers(
        path,
        Language::Rust,
        "",
        symbols,
        containers,
        ParseQuality::Ok,
        Vec::new(),
    )
}

fn container(
    kind: ContainerKind,
    name: &str,
    origin: ContainerOrigin,
    file: &str,
    line: u32,
) -> Container {
    Container::new(kind, name, origin, None, file, range(line), true)
}

fn signed_container(
    kind: ContainerKind,
    name: &str,
    origin: ContainerOrigin,
    file: &str,
    line: u32,
    signature_text: &str,
    signature_idents: &[&str],
) -> Container {
    let tokens: Vec<Token> = signature_idents
        .iter()
        .map(|ident| Token::new("identifier", *ident, true))
        .collect();
    Container::new(kind, name, origin, None, file, range(line), true)
        .with_signature(signature_text, tokens)
}

fn nested_container(
    kind: ContainerKind,
    name: &str,
    parent: &Container,
    file: &str,
    line: u32,
) -> Container {
    Container::new(
        kind,
        name,
        ContainerOrigin::Unspecified,
        Some(parent),
        file,
        range(line),
        true,
    )
}

#[test]
fn rust_impl_origin_change_is_a_container_modify() {
    let old_impl = container(
        ContainerKind::Impl,
        "User",
        ContainerOrigin::Inherent,
        "a.rs",
        3,
    );
    let new_impl = container(
        ContainerKind::Impl,
        "User",
        ContainerOrigin::Trait("Display".to_string()),
        "a.rs",
        3,
    );
    let old = unit(
        "a.rs",
        vec![symbol(
            "a.rs",
            SymbolKind::Method,
            "fmt",
            "User.fmt",
            Some("User"),
            Some(&old_impl),
            &["self", ".", "name", "(", ")", ";"],
            4,
        )],
        vec![old_impl],
    );
    let new = unit(
        "a.rs",
        vec![symbol(
            "a.rs",
            SymbolKind::Method,
            "fmt",
            "User.fmt",
            Some("User"),
            Some(&new_impl),
            &["self", ".", "name", "(", ")", ";"],
            4,
        )],
        vec![new_impl],
    );

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 0, "{:#?}", result.changes);
    assert_eq!(
        result.container_changes.len(),
        1,
        "{:#?}",
        result.container_changes
    );
    let change = &result.container_changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.container_kind, ContainerKind::Impl);
    assert_eq!(change.name, "User");
    let origin = change
        .attributes
        .get("origin")
        .and_then(|value| value.as_object())
        .expect("origin attribute");
    assert_eq!(
        origin.get("before").and_then(|value| value.as_str()),
        Some("inherent")
    );
    assert_eq!(
        origin.get("after").and_then(|value| value.as_str()),
        Some("trait:Display")
    );
}

#[test]
fn cpp_namespace_rename_collapses_child_changes() {
    let old_ns = container(
        ContainerKind::Namespace,
        "app",
        ContainerOrigin::Unspecified,
        "a.cpp",
        1,
    );
    let new_ns = container(
        ContainerKind::Namespace,
        "core",
        ContainerOrigin::Unspecified,
        "a.cpp",
        1,
    );
    let old_module = symbol(
        "a.cpp",
        SymbolKind::Module,
        "app",
        "app",
        None,
        None,
        &["namespace"],
        1,
    );
    let new_module = symbol(
        "a.cpp",
        SymbolKind::Module,
        "core",
        "core",
        None,
        None,
        &["namespace"],
        1,
    );
    let old = unit(
        "a.cpp",
        vec![
            old_module,
            symbol(
                "a.cpp",
                SymbolKind::Function,
                "run",
                "app.run",
                Some("app"),
                Some(&old_ns),
                &["return", "0", ";", "int", "main"],
                3,
            ),
        ],
        vec![old_ns],
    );
    let new = unit(
        "a.cpp",
        vec![
            new_module,
            symbol(
                "a.cpp",
                SymbolKind::Function,
                "run",
                "core.run",
                Some("core"),
                Some(&new_ns),
                &["return", "0", ";", "int", "main"],
                3,
            ),
        ],
        vec![new_ns],
    );

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 0, "{:#?}", result.changes);
    assert_eq!(
        result.container_changes.len(),
        1,
        "{:#?}",
        result.container_changes
    );
    let change = &result.container_changes[0];
    assert_eq!(change.kind, ChangeType::Rename);
    assert_eq!(change.container_kind, ContainerKind::Namespace);
    assert_eq!(change.name, "core");
    assert_eq!(
        change.attributes.get("renamed_from"),
        Some(&serde_json::Value::String("app".to_string()))
    );
}

#[test]
fn nested_namespace_follows_a_renamed_parent_without_its_own_change() {
    let old_root = container(
        ContainerKind::Namespace,
        "app",
        ContainerOrigin::Unspecified,
        "a.cpp",
        1,
    );
    let old_inner = nested_container(ContainerKind::Namespace, "db", &old_root, "a.cpp", 2);
    let new_root = container(
        ContainerKind::Namespace,
        "core",
        ContainerOrigin::Unspecified,
        "a.cpp",
        1,
    );
    let new_inner = nested_container(ContainerKind::Namespace, "db", &new_root, "a.cpp", 2);
    let symbol_in = |ns_name: &str, container: &Container, file: &str| {
        symbol(
            file,
            SymbolKind::Function,
            "open",
            &format!("{ns_name}.open"),
            Some(ns_name),
            Some(container),
            &["db", ".", "open", "(", ")", ";"],
            3,
        )
    };
    let old = unit(
        "a.cpp",
        vec![symbol_in("db", &old_inner, "a.cpp")],
        vec![old_root, old_inner],
    );
    let new = unit(
        "a.cpp",
        vec![symbol_in("db", &new_inner, "a.cpp")],
        vec![new_root, new_inner],
    );

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 0, "{:#?}", result.changes);
    assert_eq!(
        result.container_changes.len(),
        1,
        "{:#?}",
        result.container_changes
    );
    assert_eq!(result.container_changes[0].name, "core");
}

#[test]
fn impl_move_between_files_collapses_child_method_moves() {
    let old_impl = container(
        ContainerKind::Impl,
        "User",
        ContainerOrigin::Inherent,
        "a.rs",
        3,
    );
    let new_impl = container(
        ContainerKind::Impl,
        "User",
        ContainerOrigin::Inherent,
        "b.rs",
        3,
    );
    let body = ["self", ".", "id", "(", ")", ";", "clone"];
    let old_method = symbol(
        "a.rs",
        SymbolKind::Method,
        "get",
        "User.get",
        Some("User"),
        Some(&old_impl),
        &body,
        4,
    );
    let new_method = symbol(
        "b.rs",
        SymbolKind::Method,
        "get",
        "User.get",
        Some("User"),
        Some(&new_impl),
        &body,
        4,
    );
    let old = unit("a.rs", vec![old_method], vec![old_impl]);
    let new = unit("b.rs", vec![new_method], vec![new_impl]);

    // `diff_units` would treat two paths as a whole-file move; use the
    // aggregated-symbol entry point to express a container move inside a
    // larger diff.
    let result = cdiff_core::matcher::diff_symbols_with_containers(
        &old.symbols,
        &new.symbols,
        &old.containers,
        &new.containers,
        &Options::default(),
        &cdiff_core::MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 0, "{:#?}", result.changes);
    assert_eq!(
        result.container_changes.len(),
        1,
        "{:#?}",
        result.container_changes
    );
    let change = &result.container_changes[0];
    assert_eq!(change.kind, ChangeType::Move);
    assert_eq!(change.container_kind, ContainerKind::Impl);
}

#[test]
fn added_impl_is_a_container_change_but_added_methods_stay_symbol_changes() {
    let empty = unit("a.rs", Vec::new(), Vec::new());
    let new_impl = container(
        ContainerKind::Impl,
        "User",
        ContainerOrigin::Inherent,
        "a.rs",
        3,
    );
    let new = unit(
        "a.rs",
        vec![symbol(
            "a.rs",
            SymbolKind::Method,
            "get",
            "User.get",
            Some("User"),
            Some(&new_impl),
            &["self", ".", "id", "(", ")", ";", "clone"],
            4,
        )],
        vec![new_impl],
    );

    let result = diff_units(&empty, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Add);
    assert_eq!(
        result.container_changes.len(),
        1,
        "{:#?}",
        result.container_changes
    );
    assert_eq!(result.container_changes[0].kind, ChangeType::Add);
}

#[test]
fn type_rename_explains_impl_target_change() {
    let old_impl = signed_container(
        ContainerKind::Impl,
        "User",
        ContainerOrigin::Inherent,
        "a.rs",
        5,
        "impl User",
        &["impl", "User"],
    );
    let new_impl = signed_container(
        ContainerKind::Impl,
        "Account",
        ContainerOrigin::Inherent,
        "a.rs",
        5,
        "impl Account",
        &["impl", "Account"],
    );
    let old = unit(
        "a.rs",
        vec![
            symbol(
                "a.rs",
                SymbolKind::Struct,
                "User",
                "User",
                None,
                None,
                &["id", ":", "u32"],
                1,
            ),
            symbol(
                "a.rs",
                SymbolKind::Method,
                "get",
                "User.get",
                Some("User"),
                Some(&old_impl),
                &["self", ".", "id", "(", ")", ";", "clone"],
                6,
            ),
        ],
        vec![old_impl],
    );
    let new = unit(
        "a.rs",
        vec![
            symbol(
                "a.rs",
                SymbolKind::Struct,
                "Account",
                "Account",
                None,
                None,
                &["id", ":", "u32"],
                1,
            ),
            symbol(
                "a.rs",
                SymbolKind::Method,
                "get",
                "Account.get",
                Some("Account"),
                Some(&new_impl),
                &["self", ".", "id", "(", ")", ";", "clone"],
                6,
            ),
        ],
        vec![new_impl],
    );

    let result = diff_units(&old, &new, &Options::default());
    // The struct rename is the only semantic change; the impl follows the
    // renamed type and the method follows its parent.
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes[0].name, "Account");
    assert_eq!(
        result.container_changes.len(),
        0,
        "{:#?}",
        result.container_changes
    );
}

#[test]
fn impl_generic_change_is_a_container_signature_modify() {
    let old_impl = signed_container(
        ContainerKind::Impl,
        "Alias",
        ContainerOrigin::Inherent,
        "a.rs",
        5,
        "impl<'src> Alias<'src>",
        &["impl", "<", "'src", ">", "Alias", "<", "'src", ">"],
    );
    let new_impl = signed_container(
        ContainerKind::Impl,
        "Alias",
        ContainerOrigin::Inherent,
        "a.rs",
        5,
        "impl Alias",
        &["impl", "Alias"],
    );
    let body = ["self", ".", "value", "(", ")", ";", "clone"];
    let old_method = symbol(
        "a.rs",
        SymbolKind::Method,
        "value",
        "Alias.value",
        Some("Alias"),
        Some(&old_impl),
        &body,
        6,
    );
    let new_method = symbol(
        "a.rs",
        SymbolKind::Method,
        "value",
        "Alias.value",
        Some("Alias"),
        Some(&new_impl),
        &body,
        6,
    );
    let old = unit("a.rs", vec![old_method], vec![old_impl]);
    let new = unit("a.rs", vec![new_method], vec![new_impl]);

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 0, "{:#?}", result.changes);
    assert_eq!(
        result.container_changes.len(),
        1,
        "{:#?}",
        result.container_changes
    );
    let change = &result.container_changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    let aspects = change
        .attributes
        .get("aspects")
        .and_then(|value| value.as_array())
        .expect("aspects");
    assert!(
        aspects.iter().any(|value| value == "signature"),
        "{aspects:?}"
    );
    let signature = change
        .attributes
        .get("signature")
        .and_then(|value| value.as_object())
        .expect("signature attribute");
    assert_eq!(
        signature.get("before").and_then(|value| value.as_str()),
        Some("impl<'src> Alias<'src>")
    );
    assert_eq!(
        signature.get("after").and_then(|value| value.as_str()),
        Some("impl Alias")
    );
}

#[test]
fn origin_and_signature_change_are_one_container_modify() {
    let old_impl = signed_container(
        ContainerKind::Impl,
        "User",
        ContainerOrigin::Inherent,
        "a.rs",
        5,
        "impl Display for User",
        &["impl", "Display", "for", "User"],
    );
    let new_impl = signed_container(
        ContainerKind::Impl,
        "User",
        ContainerOrigin::Trait("Display".to_string()),
        "a.rs",
        5,
        "impl<T> Display for User<T>",
        &[
            "impl", "<", "T", ">", "Display", "for", "User", "<", "T", ">",
        ],
    );
    let body = ["self", ".", "fmt", "(", ")", ";", "write", "!"];
    let old_method = symbol(
        "a.rs",
        SymbolKind::Method,
        "fmt",
        "User.fmt",
        Some("User"),
        Some(&old_impl),
        &body,
        6,
    );
    let new_method = symbol(
        "a.rs",
        SymbolKind::Method,
        "fmt",
        "User.fmt",
        Some("User"),
        Some(&new_impl),
        &body,
        6,
    );
    let old = unit("a.rs", vec![old_method], vec![old_impl]);
    let new = unit("a.rs", vec![new_method], vec![new_impl]);

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 0, "{:#?}", result.changes);
    assert_eq!(
        result.container_changes.len(),
        1,
        "{:#?}",
        result.container_changes
    );
    let change = &result.container_changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    let aspects = change
        .attributes
        .get("aspects")
        .and_then(|value| value.as_array())
        .expect("aspects");
    assert!(aspects.iter().any(|value| value == "origin"), "{aspects:?}");
    assert!(
        aspects.iter().any(|value| value == "signature"),
        "{aspects:?}"
    );
}

#[test]
fn namespace_moved_under_a_new_parent_is_a_container_move() {
    // Old: `namespace B { run }` at top level.
    // New: `namespace A { namespace B { run } }`.
    let old_b = Container::new(
        ContainerKind::Namespace,
        "B",
        ContainerOrigin::Unspecified,
        None,
        "a.cpp",
        range(2),
        true,
    );
    let new_a = Container::new(
        ContainerKind::Namespace,
        "A",
        ContainerOrigin::Unspecified,
        None,
        "a.cpp",
        range(1),
        true,
    );
    let new_b = Container::new(
        ContainerKind::Namespace,
        "B",
        ContainerOrigin::Unspecified,
        Some(&new_a),
        "a.cpp",
        range(2),
        true,
    );
    let old = unit(
        "a.cpp",
        vec![symbol(
            "a.cpp",
            SymbolKind::Function,
            "run",
            "B.run",
            Some("B"),
            Some(&old_b),
            &["return", "1", ";", "int", "f"],
            3,
        )],
        vec![old_b],
    );
    let new = unit(
        "a.cpp",
        vec![symbol(
            "a.cpp",
            SymbolKind::Function,
            "run",
            "A.B.run",
            Some("A.B"),
            Some(&new_b),
            &["return", "1", ";", "int", "f"],
            4,
        )],
        vec![new_a, new_b],
    );

    let result = diff_units(&old, &new, &Options::default());
    assert!(
        result.changes.is_empty(),
        "child symbol should move with its namespace: {:#?}",
        result.changes
    );
    let moved = result
        .container_changes
        .iter()
        .find(|change| change.name == "B")
        .expect("B container change");
    assert_eq!(
        moved.kind,
        ChangeType::Move,
        "{:#?}",
        result.container_changes
    );
    assert!(
        !result
            .container_changes
            .iter()
            .any(|change| change.name == "B" && change.kind == ChangeType::Remove),
        "{:#?}",
        result.container_changes
    );
    let added = result
        .container_changes
        .iter()
        .find(|change| change.name == "A")
        .expect("A container addition");
    assert_eq!(added.kind, ChangeType::Add);
}
