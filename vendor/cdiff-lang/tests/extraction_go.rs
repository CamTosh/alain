//! Focused Go extraction tests: the `package` clause as a module declaration,
//! complete const/var spec extraction (multi-name, iota, grouped), generics as
//! structured metadata and struct field tags as field metadata. The mod shapes
//! are pinned separately in `diff.rs`/`matrix.rs`/`fixtures.rs`.

use cdiff_core::diff_units;
use cdiff_core::model::{FileUnit, Language, Symbol, SymbolKind};
use cdiff_core::schema::{ChangeType, Options};

const PATH: &str = "api.go";

fn parse(source: &str) -> FileUnit {
    cdiff_lang::parse(Language::Go, PATH, source)
}

fn symbol<'a>(unit: &'a FileUnit, kind: SymbolKind, name: &str) -> &'a Symbol {
    unit.symbols
        .iter()
        .find(|symbol| symbol.kind == kind && symbol.name == name)
        .unwrap_or_else(|| {
            let present: Vec<String> = unit
                .symbols
                .iter()
                .map(|symbol| format!("{:?}:{}", symbol.kind, symbol.name))
                .collect();
            panic!("missing {kind:?} {name}; present: {present:?}")
        })
}

#[test]
fn package_clause_is_a_public_module_symbol() {
    let unit = parse("package api\n\nfunc Fetch(id int) int { return id }\n");

    let module = symbol(&unit, SymbolKind::Module, "api");
    assert_eq!(module.qualified_name, "api");
    assert_eq!(module.parent, None);
    assert_eq!(module.signature_text, "package api");
    assert!(module.is_public);
    assert!(!module.body_tokens.is_empty());

    // The package is a declaration, not a scope: other symbols stay top-level
    // with their existing qualified names.
    let function = symbol(&unit, SymbolKind::Function, "Fetch");
    assert_eq!(function.qualified_name, "Fetch");
    assert_eq!(function.parent, None);
    assert_eq!(unit.symbols.len(), 2);
}

#[test]
fn package_rename_is_one_public_rename_change() {
    let old = parse("package api\n\nfunc Fetch(id int) int { return id }\n");
    let new = parse("package v2\n\nfunc Fetch(id int) int { return id }\n");
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);

    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Rename);
    assert_eq!(change.symbol_kind, SymbolKind::Module);
    assert_eq!(change.name, "v2");
    assert_eq!(change.old.as_ref().unwrap().qualified_name, "api");
    assert_eq!(
        change
            .attributes
            .get("renamed_from")
            .and_then(|value| value.as_str()),
        Some("api")
    );
    assert_eq!(
        change
            .attributes
            .get("breaking")
            .and_then(|value| value.as_bool()),
        Some(true)
    );
}

#[test]
fn multi_name_and_grouped_const_var_specs_yield_one_symbol_per_name() {
    let unit = parse(concat!(
        "package api\n",
        "\n",
        "const A, B int = 1, 2\n",
        "const (\n",
        "\tStatusOK = iota\n",
        "\tStatusFail\n",
        ")\n",
        "var first, second = \"a\", \"b\"\n",
        "var (\n",
        "\tcount int\n",
        "\tdone, ready bool\n",
        ")\n",
    ));

    // Two names in one spec are two declarations.
    for name in ["A", "B"] {
        let constant = symbol(&unit, SymbolKind::Const, name);
        assert_eq!(constant.signature_text, format!("const {name} int"));
        assert!(constant.is_public);
        let body: Vec<&str> = constant
            .body_tokens
            .iter()
            .map(|token| token.text.as_ref())
            .collect();
        assert_eq!(body, ["1", ",", "2"], "{name}");
    }

    // iota values and implicit repetition lines.
    let status_ok = symbol(&unit, SymbolKind::Const, "StatusOK");
    assert!(status_ok
        .body_tokens
        .iter()
        .any(|token| token.text.as_ref() == "iota"));
    let status_fail = symbol(&unit, SymbolKind::Const, "StatusFail");
    assert!(
        !status_fail.body_tokens.is_empty(),
        "implicit value gets an abstract fingerprint"
    );

    // Ungrouped and grouped var specs, with and without explicit types.
    for name in ["first", "second"] {
        let variable = symbol(&unit, SymbolKind::Var, name);
        assert!(!variable.is_public);
        assert!(!variable.body_tokens.is_empty());
    }
    let count = symbol(&unit, SymbolKind::Var, "count");
    assert_eq!(count.signature_text, "var count int");
    for name in ["done", "ready"] {
        let variable = symbol(&unit, SymbolKind::Var, name);
        assert_eq!(variable.signature_text, format!("var {name} bool"));
    }

    // Module + 4 consts + 5 vars, each exactly once.
    assert_eq!(unit.symbols.len(), 10, "{:?}", unit.symbols);
}

#[test]
fn generic_parameters_are_structured_metadata() {
    let unit = parse(concat!(
        "package api\n",
        "\n",
        "func Map[T any, U comparable](x T, u U) T { return x }\n",
        "type Box[T any] struct{ V T }\n",
        "type Alias[T any] = Box[T]\n",
    ));

    let function = symbol(&unit, SymbolKind::Function, "Map");
    assert_eq!(function.metadata.generics, ["T any", "U comparable"]);
    assert!(function
        .signature_tokens
        .iter()
        .any(|token| token.text.as_ref() == "comparable"));

    let structure = symbol(&unit, SymbolKind::Struct, "Box");
    assert_eq!(structure.metadata.generics, ["T any"]);

    let alias = symbol(&unit, SymbolKind::TypeAlias, "Alias");
    assert_eq!(alias.metadata.generics, ["T any"]);
    assert!(structure.is_public);
    assert!(alias.is_public);
}

#[test]
fn generic_constraint_change_is_a_metadata_modify() {
    let old = parse("package api\n\nfunc Map[T any](x T) T { return x }\n");
    let new = parse("package api\n\nfunc Map[T comparable](x T) T { return x }\n");
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);

    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.symbol_kind, SymbolKind::Function);
    let generics = change
        .attributes
        .get("metadata")
        .and_then(|value| value.get("generics"))
        .expect("metadata.generics attribute");
    assert_eq!(
        generics.get("before"),
        Some(&serde_json::json!(["T any"])),
        "{generics:?}"
    );
    assert_eq!(
        generics.get("after"),
        Some(&serde_json::json!(["T comparable"])),
        "{generics:?}"
    );
    assert!(change
        .evidence
        .iter()
        .any(|item| item == "metadata_changed"));
}

#[test]
fn struct_tags_are_field_metadata() {
    let unit = parse(concat!(
        "package api\n",
        "\n",
        "type User struct {\n",
        "\tID   int    `json:\"id\"`\n",
        "\tName string\n",
        "\tX, Y int    `json:\"xy\"`\n",
        "}\n",
    ));

    let id = symbol(&unit, SymbolKind::Field, "ID");
    assert_eq!(id.metadata.decorators, ["`json:\"id\"`"]);
    assert!(id.metadata.generics.is_empty());
    assert!(id.signature_text.contains("json:\"id\""));

    let name = symbol(&unit, SymbolKind::Field, "Name");
    assert!(name.metadata.decorators.is_empty());

    // A tag applies to every name of a multi-name field declaration.
    for field in ["X", "Y"] {
        let field = symbol(&unit, SymbolKind::Field, field);
        assert_eq!(field.metadata.decorators, ["`json:\"xy\"`"]);
    }
}

#[test]
fn struct_tag_change_is_a_metadata_modify() {
    let old = parse(concat!(
        "package api\n",
        "\n",
        "type User struct {\n",
        "\tID int `json:\"id\"`\n",
        "}\n",
    ));
    let new = parse(concat!(
        "package api\n",
        "\n",
        "type User struct {\n",
        "\tID int `json:\"uuid\"`\n",
        "}\n",
    ));
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);

    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.symbol_kind, SymbolKind::Field);
    assert_eq!(change.name, "ID");
    let decorators = change
        .attributes
        .get("metadata")
        .and_then(|value| value.get("decorators"))
        .expect("metadata.decorators attribute");
    assert_eq!(
        decorators.get("before"),
        Some(&serde_json::json!(["`json:\"id\"`"])),
        "{decorators:?}"
    );
    assert_eq!(
        decorators.get("after"),
        Some(&serde_json::json!(["`json:\"uuid\"`"])),
        "{decorators:?}"
    );
    assert!(change
        .evidence
        .iter()
        .any(|item| item == "metadata_changed"));
}
