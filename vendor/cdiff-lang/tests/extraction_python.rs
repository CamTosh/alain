//! Focused tests for the Python adapter's extended semantic model: module-level
//! constants/globals, decorators and PEP 695 generics as structured metadata,
//! and class-body assignments remaining fields.

use cdiff_core::diff_units;
use cdiff_core::model::{FileUnit, Language, Symbol, SymbolKind};
use cdiff_core::schema::{Change, ChangeType, Options};

fn parse(source: &str) -> FileUnit {
    cdiff_lang::parse(Language::Python, "module.py", source)
}

fn symbol<'a>(unit: &'a FileUnit, name: &str) -> &'a Symbol {
    unit.symbols
        .iter()
        .find(|symbol| symbol.name == name)
        .unwrap_or_else(|| {
            let found: Vec<(&str, SymbolKind)> = unit
                .symbols
                .iter()
                .map(|symbol| (symbol.name.as_str(), symbol.kind))
                .collect();
            panic!("no symbol named {name}: {found:?}")
        })
}

fn diff_changes(old: &str, new: &str) -> Vec<Change> {
    let old_unit = parse(old);
    let new_unit = parse(new);
    diff_units(&old_unit, &new_unit, &Options::default()).changes
}

fn aspects(change: &Change) -> Vec<&str> {
    change
        .attributes
        .get("aspects")
        .and_then(|value| value.as_array())
        .map(|values| values.iter().filter_map(|value| value.as_str()).collect())
        .unwrap_or_default()
}

#[test]
fn module_assignments_become_consts_and_vars() {
    let unit = parse("MAX_RETRIES = 3\n_private_max = 4\ntimeout = 5\n_INTERNAL = 6\n");

    let max = symbol(&unit, "MAX_RETRIES");
    assert_eq!(max.kind, SymbolKind::Const);
    assert!(max.is_public);
    assert_eq!(max.signature_text, "MAX_RETRIES");

    let internal = symbol(&unit, "_INTERNAL");
    assert_eq!(internal.kind, SymbolKind::Const);
    assert!(!internal.is_public);

    let timeout = symbol(&unit, "timeout");
    assert_eq!(timeout.kind, SymbolKind::Var);
    assert!(timeout.is_public);

    let private = symbol(&unit, "_private_max");
    assert_eq!(private.kind, SymbolKind::Var);
    assert!(!private.is_public);

    // Python has no module/namespace declaration syntax: a file is a module.
    assert!(
        unit.symbols
            .iter()
            .all(|symbol| symbol.kind != SymbolKind::Module),
        "{:?}",
        unit.symbols
    );
    assert_eq!(unit.symbols.len(), 4, "{:?}", unit.symbols);
}

#[test]
fn annotated_constants_use_the_annotation_as_signature() {
    let unit = parse("MAX_RETRIES: int = 3\nLIMIT: int\n_local: str = \"x\"\n");

    let max = symbol(&unit, "MAX_RETRIES");
    assert_eq!(max.kind, SymbolKind::Const);
    assert_eq!(max.signature_text, "MAX_RETRIES: int");
    assert!(
        max.signature_tokens
            .iter()
            .any(|token| token.text.as_ref() == "int"),
        "{:?}",
        max.signature_tokens
    );

    let limit = symbol(&unit, "LIMIT");
    assert_eq!(limit.kind, SymbolKind::Const);
    assert_eq!(limit.signature_text, "LIMIT: int");
    // Annotation-only declarations have no value tokens; the padded abstract
    // fingerprint keeps them eligible for the exact-body matcher stage.
    assert!(limit.body_tokens.len() >= 6, "{:?}", limit.body_tokens);

    let local = symbol(&unit, "_local");
    assert_eq!(local.kind, SymbolKind::Var);
    assert!(!local.is_public);
}

#[test]
fn non_declaration_assignment_targets_are_skipped() {
    let unit = parse(concat!(
        "a, b = 1, 2\n",
        "[first, second] = [1, 2]\n",
        "obj.attr = 1\n",
        "items[0] = 1\n",
        "\n",
        "def compute():\n",
        "    local = 1\n",
        "    return local\n",
        "\n",
        "if True:\n",
        "    guarded = 1\n",
    ));

    let names: Vec<&str> = unit.symbols.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["compute"], "{names:?}");
}

#[test]
fn class_body_assignments_stay_fields() {
    let unit = parse("class User:\n    id: int = 0\n    name = \"x\"\n\nMAX = 1\n");

    let id = unit
        .symbols
        .iter()
        .find(|symbol| symbol.qualified_name == "User.id")
        .expect("User.id field");
    assert_eq!(id.kind, SymbolKind::Field);
    let name = unit
        .symbols
        .iter()
        .find(|symbol| symbol.qualified_name == "User.name")
        .expect("User.name field");
    assert_eq!(name.kind, SymbolKind::Field);

    let max = symbol(&unit, "MAX");
    assert_eq!(max.kind, SymbolKind::Const);
    assert_eq!(
        unit.symbols
            .iter()
            .filter(|symbol| symbol.kind == SymbolKind::Field)
            .count(),
        2,
        "{:?}",
        unit.symbols
    );
}

#[test]
fn decorators_live_in_metadata_and_display_once() {
    let unit = parse(concat!(
        "@cache\n",
        "@app.route(\"/x\")\n",
        "def fetch(user):\n",
        "    return user\n",
        "\n",
        "@dataclass\n",
        "class User:\n",
        "    @property\n",
        "    def name(self):\n",
        "        return self._name\n",
    ));

    let fetch = symbol(&unit, "fetch");
    assert_eq!(
        fetch.metadata.decorators,
        vec!["@cache".to_string(), "@app.route(\"/x\")".to_string()]
    );
    assert_eq!(fetch.metadata.generics, Vec::<String>::new());
    assert_eq!(fetch.signature_text.matches("@cache").count(), 1);
    assert_eq!(
        fetch.signature_text,
        "@cache @app.route(\"/x\") fetch(user)"
    );

    let class = symbol(&unit, "User");
    assert_eq!(class.metadata.decorators, vec!["@dataclass".to_string()]);
    assert_eq!(class.signature_text.matches("@dataclass").count(), 1);

    let method = symbol(&unit, "name");
    assert_eq!(method.kind, SymbolKind::Method);
    assert_eq!(method.metadata.decorators, vec!["@property".to_string()]);
    assert_eq!(method.signature_text.matches("@property").count(), 1);
}

#[test]
fn decorator_change_is_one_metadata_modify() {
    let changes = diff_changes(
        "@cache\ndef handler(events):\n    return events\n",
        "@cache\n@audit\ndef handler(events):\n    return events\n",
    );
    assert_eq!(changes.len(), 1, "{changes:#?}");
    let change = &changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.symbol_kind, SymbolKind::Function);
    assert!(
        aspects(change).contains(&"metadata"),
        "aspects: {:?}",
        aspects(change)
    );
    let decorators = change
        .attributes
        .get("metadata")
        .and_then(|value| value.as_object())
        .and_then(|metadata| metadata.get("decorators"))
        .and_then(|value| value.as_object())
        .expect("metadata.decorators before/after");
    assert_eq!(decorators["before"], serde_json::json!(["@cache"]));
    assert_eq!(decorators["after"], serde_json::json!(["@cache", "@audit"]));
}

#[test]
fn generic_parameter_change_is_one_metadata_modify() {
    let changes = diff_changes(
        "def wrap[T](items: list[T]) -> list[T]:\n    return items\n",
        "def wrap[T: int](items: list[T]) -> list[T]:\n    return items\n",
    );
    assert_eq!(changes.len(), 1, "{changes:#?}");
    let change = &changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.symbol_kind, SymbolKind::Function);
    assert!(
        aspects(change).contains(&"metadata"),
        "aspects: {:?}",
        aspects(change)
    );
    let generics = change
        .attributes
        .get("metadata")
        .and_then(|value| value.as_object())
        .and_then(|metadata| metadata.get("generics"))
        .and_then(|value| value.as_object())
        .expect("metadata.generics before/after");
    assert_eq!(generics["before"], serde_json::json!(["T"]));
    assert_eq!(generics["after"], serde_json::json!(["T: int"]));
}

#[test]
fn pep695_generics_are_metadata_and_stay_in_the_signature() {
    let unit = parse(concat!(
        "class Box[T]:\n",
        "    pass\n",
        "\n",
        "def wrap[T, U: int](value: T) -> U: ...\n",
    ));

    let class = symbol(&unit, "Box");
    assert_eq!(class.metadata.generics, vec!["T".to_string()]);
    assert!(
        class.signature_text.contains("[T]"),
        "{}",
        class.signature_text
    );
    assert!(
        class
            .signature_tokens
            .iter()
            .any(|token| token.text.as_ref() == "T"),
        "{:?}",
        class.signature_tokens
    );

    let function = symbol(&unit, "wrap");
    assert_eq!(
        function.metadata.generics,
        vec!["T".to_string(), "U: int".to_string()]
    );
    assert!(
        function.signature_text.contains("[T, U: int]"),
        "{}",
        function.signature_text
    );
}

#[test]
fn constant_rename_is_reported_as_a_const_rename() {
    let changes = diff_changes("MAX_RETRIES = 10\n", "MAX_ATTEMPTS = 10\n");
    assert_eq!(changes.len(), 1, "{changes:#?}");
    let change = &changes[0];
    assert_eq!(change.kind, ChangeType::Rename);
    assert_eq!(change.symbol_kind, SymbolKind::Const);
    assert_eq!(change.name, "MAX_ATTEMPTS");
    assert_eq!(
        change
            .old
            .as_ref()
            .map(|location| location.qualified_name.as_str()),
        Some("MAX_RETRIES")
    );

    // Annotation-only stubs use the padded fingerprint so a rename still pairs
    // through the exact-body stage even though there is no value to compare.
    let changes = diff_changes("LIMIT: int\n", "CAP: int\n");
    assert_eq!(changes.len(), 1, "{changes:#?}");
    assert_eq!(changes[0].kind, ChangeType::Rename);
    assert_eq!(changes[0].symbol_kind, SymbolKind::Const);

    let changes = diff_changes("timeout = 5\n", "deadline = 5\n");
    assert_eq!(changes.len(), 1, "{changes:#?}");
    assert_eq!(changes[0].kind, ChangeType::Rename);
    assert_eq!(changes[0].symbol_kind, SymbolKind::Var);
}

#[test]
fn constant_value_change_is_a_body_modify() {
    let changes = diff_changes("MAX_RETRIES = 10\n", "MAX_RETRIES = 20\n");
    assert_eq!(changes.len(), 1, "{changes:#?}");
    let change = &changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.symbol_kind, SymbolKind::Const);
    assert_eq!(change.name, "MAX_RETRIES");
    assert!(
        aspects(change).contains(&"body"),
        "aspects: {:?}",
        aspects(change)
    );

    let changes = diff_changes("MAX_RETRIES: int = 10\n", "MAX_RETRIES: int = 20\n");
    assert_eq!(changes.len(), 1, "{changes:#?}");
    assert_eq!(changes[0].kind, ChangeType::Modify);
    assert_eq!(changes[0].symbol_kind, SymbolKind::Const);
    assert!(
        aspects(&changes[0]).contains(&"body"),
        "aspects: {:?}",
        aspects(&changes[0])
    );
}

#[test]
fn pep695_type_aliases_are_type_alias_symbols() {
    let unit = parse("type Handler = int | str\ntype Vec2[T] = list[T]\n");
    let handler = symbol(&unit, "Handler");
    assert_eq!(handler.kind, SymbolKind::TypeAlias);
    assert!(handler.is_public);
    assert!(handler.metadata.generics.is_empty());
    let vec2 = symbol(&unit, "Vec2");
    assert_eq!(vec2.kind, SymbolKind::TypeAlias);
    assert_eq!(vec2.metadata.generics, vec!["T".to_string()]);
    assert!(vec2.signature_text.starts_with("type Vec2"));

    let changes = diff_changes("type Handler = int\n", "type Handler = str\n");
    assert_eq!(changes.len(), 1, "{changes:#?}");
    assert_eq!(changes[0].kind, ChangeType::Modify);
    assert_eq!(changes[0].symbol_kind, SymbolKind::TypeAlias);
}

#[test]
fn legacy_assignment_aliases_are_type_aliases() {
    let unit = parse("Alias = Original\nContainer = list[int]\nNAME = fallback\nvalue = 1\n");
    assert_eq!(symbol(&unit, "Alias").kind, SymbolKind::TypeAlias);
    assert_eq!(symbol(&unit, "Container").kind, SymbolKind::TypeAlias);
    assert_eq!(symbol(&unit, "NAME").kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "value").kind, SymbolKind::Var);
}

#[test]
fn legacy_alias_rename_and_target_change_are_semantic() {
    let old = parse("Alias = Original\n");
    let new = parse("Alias2 = Original\n");
    let changes = diff_changes("Alias = Original\n", "Alias2 = Original\n");
    assert_eq!(changes.len(), 1, "{changes:#?}");
    assert_eq!(changes[0].kind, ChangeType::Rename);
    let _ = (old, new);

    let changes = diff_changes("Alias = Original\n", "Alias = Other\n");
    assert_eq!(changes.len(), 1, "{changes:#?}");
    assert_eq!(changes[0].kind, ChangeType::Modify);
}
