use cdiff_core::diff_units;
use cdiff_core::model::Language;
use cdiff_core::schema::{ChangeType, Options};

fn assert_function_rename(
    language: Language,
    path: &str,
    old: &str,
    new: &str,
    from: &str,
    to: &str,
) {
    let old_unit = cdiff_lang::parse(language, path, old);
    let new_unit = cdiff_lang::parse(language, path, new);
    let result = diff_units(&old_unit, &new_unit, &Options::default());
    assert_eq!(
        result.changes.len(),
        1,
        "{language:?}: expected one change, got {:?}",
        result.changes
    );
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Rename, "{language:?}");
    assert_eq!(change.name, to, "{language:?}");
    assert!(
        change.old.as_ref().unwrap().qualified_name.ends_with(from),
        "{language:?}: {:?}",
        change.old
    );
}

#[test]
fn rust_function_rename() {
    assert_function_rename(
        Language::Rust,
        "lib.rs",
        "pub fn fetch(id: u32) -> String { id.to_string() }",
        "pub fn get(id: u32) -> String { id.to_string() }",
        "fetch",
        "get",
    );
}

#[test]
fn php_function_rename() {
    assert_function_rename(
        Language::Php,
        "api.php",
        "<?php\nfunction fetch(int $id): int { return $id; }",
        "<?php\nfunction get(int $id): int { return $id; }",
        "fetch",
        "get",
    );
}

#[test]
fn c_function_rename() {
    assert_function_rename(
        Language::C,
        "api.c",
        "int fetch(int id) { return id; }",
        "int get(int id) { return id; }",
        "fetch",
        "get",
    );
}

#[test]
fn cpp_function_rename() {
    assert_function_rename(
        Language::Cpp,
        "api.cpp",
        "int fetch(int id) { return id; }",
        "int get(int id) { return id; }",
        "fetch",
        "get",
    );
}

#[test]
fn zig_function_rename() {
    assert_function_rename(
        Language::Zig,
        "api.zig",
        "pub fn fetch(id: i32) i32 { return id; }",
        "pub fn get(id: i32) i32 { return id; }",
        "fetch",
        "get",
    );
}

#[test]
fn java_function_rename() {
    assert_function_rename(
        Language::Java,
        "Api.java",
        "class Api { String fetch(int id) { return String.valueOf(id); } }",
        "class Api { String get(int id) { return String.valueOf(id); } }",
        "fetch",
        "get",
    );
}

#[test]
fn csharp_function_rename() {
    assert_function_rename(
        Language::CSharp,
        "Api.cs",
        "class Api { string Fetch(int id) { return id.ToString(); } }",
        "class Api { string Get(int id) { return id.ToString(); } }",
        "Fetch",
        "Get",
    );
}

#[test]
fn swift_function_rename() {
    assert_function_rename(
        Language::Swift,
        "Api.swift",
        "func fetch(_ id: Int) -> Int { return id }",
        "func get(_ id: Int) -> Int { return id }",
        "fetch",
        "get",
    );
}

#[test]
fn extracts_rust_methods_and_traits() {
    let unit = cdiff_lang::parse(
        Language::Rust,
        "lib.rs",
        "pub struct User;\nimpl User { pub fn new() -> Self { Self } }\npub trait Repo { fn find(&self); }",
    );
    let names: Vec<_> = unit
        .symbols
        .iter()
        .map(|symbol| symbol.qualified_name.as_str())
        .collect();
    assert!(names.contains(&"User"), "{names:?}");
    assert!(names.contains(&"User.new"), "{names:?}");
    assert!(names.contains(&"Repo.find"), "{names:?}");
}

#[test]
fn extracts_cpp_methods() {
    let unit = cdiff_lang::parse(
        Language::Cpp,
        "user.cpp",
        "namespace app { class User { public: int get() const; }; }",
    );
    let names: Vec<_> = unit
        .symbols
        .iter()
        .map(|symbol| symbol.qualified_name.as_str())
        .collect();
    assert!(names.contains(&"app.User"), "{names:?}");
    assert!(names.contains(&"app.User.get"), "{names:?}");
}

#[test]
fn extracts_zig_containers() {
    let unit = cdiff_lang::parse(
        Language::Zig,
        "user.zig",
        "pub const User = struct { pub fn init() User { return .{}; } };",
    );
    let names: Vec<_> = unit
        .symbols
        .iter()
        .map(|symbol| symbol.qualified_name.as_str())
        .collect();
    assert!(names.contains(&"User"), "{names:?}");
    assert!(names.contains(&"User.init"), "{names:?}");
}

#[test]
fn extracts_java_constructors_and_interfaces() {
    let unit = cdiff_lang::parse(
        Language::Java,
        "Api.java",
        "class Api { Api() {} } interface Repo { void save(); }",
    );
    let names: Vec<_> = unit
        .symbols
        .iter()
        .map(|symbol| symbol.qualified_name.as_str())
        .collect();
    assert!(names.contains(&"Api.Api"), "{names:?}");
    assert!(names.contains(&"Repo.save"), "{names:?}");
}

#[test]
fn class_rename_across_languages() {
    let cases = [
        (
            Language::Rust,
            "lib.rs",
            "pub struct User;",
            "pub struct Account;",
        ),
        (
            Language::C,
            "user.c",
            "struct User { int id; };",
            "struct Account { int id; };",
        ),
        (
            Language::Cpp,
            "user.cpp",
            "class User {};",
            "class Account {};",
        ),
        (
            Language::Java,
            "User.java",
            "class User {}",
            "class Account {}",
        ),
        (
            Language::CSharp,
            "User.cs",
            "class User {}",
            "class Account {}",
        ),
        (
            Language::Php,
            "User.php",
            "<?php class User {}",
            "<?php class Account {}",
        ),
        (
            Language::Swift,
            "User.swift",
            "class User {}",
            "class Account {}",
        ),
        (
            Language::Zig,
            "user.zig",
            "pub const User = struct {};",
            "pub const Account = struct {};",
        ),
    ];

    for (language, path, old, new) in cases {
        let old_unit = cdiff_lang::parse(language, path, old);
        let new_unit = cdiff_lang::parse(language, path, new);
        let result = diff_units(&old_unit, &new_unit, &Options::default());
        assert_eq!(
            result.changes.len(),
            1,
            "{language:?}: {:?}",
            result.changes
        );
        assert_eq!(result.changes[0].kind, ChangeType::Rename, "{language:?}");
        assert_eq!(result.changes[0].name, "Account", "{language:?}");
    }
}

#[test]
fn formatting_is_noise_for_new_languages() {
    let cases = [
        (
            Language::Rust,
            "lib.rs",
            "pub fn add(a:i32,b:i32)->i32{return a+b;}",
            "pub fn add(\n  a: i32,\n  b: i32,\n) -> i32 {\n  // comment\n  return a + b;\n}",
        ),
        (
            Language::Java,
            "Api.java",
            "class Api { int add(int a, int b) { return a + b; } }",
            "class Api {\n  int add(int a, int b) {\n    // comment\n    return a + b;\n  }\n}",
        ),
        (
            Language::C,
            "api.c",
            "int add(int a, int b) { return a + b; }",
            "int add(int a, int b) {\n  // comment\n  return a + b;\n}",
        ),
    ];

    for (language, path, old, new) in cases {
        let old_unit = cdiff_lang::parse(language, path, old);
        let new_unit = cdiff_lang::parse(language, path, new);
        let result = diff_units(&old_unit, &new_unit, &Options::default());
        assert!(
            result.changes.is_empty(),
            "{language:?}: {:?}",
            result.changes
        );
    }
}

#[test]
fn interface_method_rename_across_languages() {
    let cases = [
        (
            Language::Java,
            "Repo.java",
            "interface Repo { void fetch(int id); }",
            "interface Repo { void get(int id); }",
        ),
        (
            Language::Cpp,
            "repo.cpp",
            "class Repo { public: int fetch(int id) const; };",
            "class Repo { public: int get(int id) const; };",
        ),
        (
            Language::Rust,
            "repo.rs",
            "trait Repo { fn fetch(&self, id: u32); }",
            "trait Repo { fn get(&self, id: u32); }",
        ),
        (
            Language::Swift,
            "Repo.swift",
            "protocol Repo { func fetch(_ id: Int) }",
            "protocol Repo { func get(_ id: Int) }",
        ),
    ];

    for (language, path, old, new) in cases {
        let old_unit = cdiff_lang::parse(language, path, old);
        let new_unit = cdiff_lang::parse(language, path, new);
        let result = diff_units(&old_unit, &new_unit, &Options::default());
        assert_eq!(
            result.changes.len(),
            1,
            "{language:?}: {:?}",
            result.changes
        );
        assert_eq!(result.changes[0].kind, ChangeType::Rename, "{language:?}");
        assert_eq!(result.changes[0].name, "get", "{language:?}");
    }
}

#[test]
fn parameter_rename_is_noise_for_contract_free_languages() {
    let cases = [
        (
            Language::Rust,
            "lib.rs",
            "pub fn add(a: i32, b: i32) -> i32 { a + b }",
            "pub fn add(x: i32, y: i32) -> i32 { x + y }",
        ),
        (
            Language::C,
            "add.c",
            "int add(int a, int b) { return a + b; }",
            "int add(int x, int y) { return x + y; }",
        ),
        (
            Language::Cpp,
            "add.cpp",
            "int add(int a, int b) { return a + b; }",
            "int add(int x, int y) { return x + y; }",
        ),
        (
            Language::Java,
            "Add.java",
            "class Add { int add(int a, int b) { return a + b; } }",
            "class Add { int add(int x, int y) { return x + y; } }",
        ),
        (
            Language::CSharp,
            "Add.cs",
            "class Add { int Add(int a, int b) { return a + b; } }",
            "class Add { int Add(int x, int y) { return x + y; } }",
        ),
        (
            Language::Php,
            "add.php",
            "<?php function add(int $a, int $b): int { return $a + $b; }",
            "<?php function add(int $x, int $y): int { return $x + $y; }",
        ),
        (
            Language::Zig,
            "add.zig",
            "pub fn add(a: i32, b: i32) i32 { return a + b; }",
            "pub fn add(x: i32, y: i32) i32 { return x + y; }",
        ),
    ];

    for (language, path, old, new) in cases {
        let old_unit = cdiff_lang::parse(language, path, old);
        let new_unit = cdiff_lang::parse(language, path, new);
        let result = diff_units(&old_unit, &new_unit, &Options::default());
        assert!(
            result.changes.is_empty(),
            "{language:?}: {:?}",
            result.changes
        );
    }
}

#[test]
fn ambiguous_exact_body_matches_are_flagged() {
    let old_source = "export function fetchUser(id: string) { return db.users.find(id); }\n\
         export function fetchAccount(id: string) { return db.users.find(id); }";
    let new_source = "export function getUser(id: string) { return db.users.find(id); }\n\
         export function getAccount(id: string) { return db.users.find(id); }";
    let old = cdiff_lang::parse(Language::TypeScript, "api.ts", old_source);
    let new = cdiff_lang::parse(Language::TypeScript, "api.ts", new_source);
    let response = cdiff_core::pipeline::build_response(
        &old,
        &new,
        old_source,
        new_source,
        &Options::default(),
        Default::default(),
    );
    assert!(
        response.changes.iter().any(|change| {
            change
                .attributes
                .get("ambiguous")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
        }),
        "{:?}",
        response.changes
    );
    assert!(response
        .risk
        .reasons
        .iter()
        .any(|reason| reason == "ambiguous_candidates"));
}

#[test]
fn public_only_filters_private_changes() {
    let old_source = "export function fetch() { return 1; }\nfunction internal() { return 2; }";
    let new_source = "export function get() { return 1; }\nfunction secret() { return 2; }";
    let old = cdiff_lang::parse(Language::TypeScript, "api.ts", old_source);
    let new = cdiff_lang::parse(Language::TypeScript, "api.ts", new_source);
    let response = cdiff_core::pipeline::build_response(
        &old,
        &new,
        old_source,
        new_source,
        &Options {
            public_only: true,
            ..Default::default()
        },
        Default::default(),
    );
    assert_eq!(response.changes.len(), 1, "{:?}", response.changes);
    assert_eq!(response.changes[0].name, "get");
    assert_eq!(response.counts.rename, 1);
    assert_eq!(response.counts.breaking, 1);
    assert_eq!(response.risk.level, cdiff_core::schema::RiskLevel::High);
}

#[test]
fn java_overload_rename_does_not_touch_the_other_overload() {
    let old = cdiff_lang::parse(
        Language::Java,
        "Api.java",
        "class Api { void save(String v) {} void save(int v) {} }",
    );
    let new = cdiff_lang::parse(
        Language::Java,
        "Api.java",
        "class Api { void store(String v) {} void save(int v) {} }",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes[0].name, "store");
}

#[test]
fn malformed_source_is_degraded_and_flagged() {
    let source = "export function broken( {";
    let unit = cdiff_lang::parse(Language::TypeScript, "broken.ts", source);
    assert_eq!(
        unit.parse_quality,
        cdiff_core::model::ParseQuality::Degraded
    );
    let response = cdiff_core::pipeline::build_response(
        &unit,
        &unit,
        source,
        source,
        &Options::default(),
        Default::default(),
    );
    assert!(response
        .warnings
        .iter()
        .any(|warning| warning.code == "parse_degraded"));
    assert_eq!(response.risk.level, cdiff_core::schema::RiskLevel::High);
}

#[test]
fn python_decorators_do_not_hide_functions() {
    let old = cdiff_lang::parse(
        Language::Python,
        "api.py",
        "@cache\ndef fetch():\n    return 1\n",
    );
    let new = cdiff_lang::parse(
        Language::Python,
        "api.py",
        "@cache\ndef get():\n    return 1\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes[0].name, "get");
}

#[test]
fn c_macros_do_not_hide_normal_functions() {
    let unit = cdiff_lang::parse(
        Language::C,
        "api.c",
        "#define ADD(a, b) ((a) + (b))\nint add(int a, int b) { return ADD(a, b); }\n",
    );
    assert!(
        unit.symbols.iter().any(|symbol| symbol.name == "add"),
        "{:?}",
        unit.symbols
    );
}

#[test]
fn ruby_modules_and_singleton_methods() {
    let unit = cdiff_lang::parse(
        Language::Ruby,
        "repo.rb",
        "module Repo\n  def self.find(id)\n    id\n  end\nend\n",
    );
    assert!(
        unit.symbols.iter().any(
            |symbol| symbol.kind == cdiff_core::model::SymbolKind::Module
                && symbol.qualified_name == "Repo"
        ),
        "{:?}",
        unit.symbols
    );
    assert!(
        unit.symbols
            .iter()
            .any(|symbol| symbol.qualified_name == "Repo.find"),
        "{:?}",
        unit.symbols
    );
}

#[test]
fn javascript_arrow_function_rename() {
    let old = cdiff_lang::parse(
        Language::JavaScript,
        "api.js",
        "export const fetch = (id) => id;",
    );
    let new = cdiff_lang::parse(
        Language::JavaScript,
        "api.js",
        "export const get = (id) => id;",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes[0].name, "get");
}
