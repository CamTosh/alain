use cdiff_core::matcher::MatcherResult;
use cdiff_core::model::Language;
use cdiff_core::schema::{ChangeType, FileChangeType, Options};
use cdiff_core::{diff_symbols, diff_units, MatchContext};

struct Spec {
    language: Language,
    ext: &'static str,
    function: &'static str,
    renamed: &'static str,
    modified: &'static str,
    formatted: &'static str,
    type_old: &'static str,
    type_new: &'static str,
    method: Option<(&'static str, &'static str)>,
}

fn specs() -> Vec<Spec> {
    vec![
        Spec {
            language: Language::TypeScript,
            ext: "ts",
            function: "export function fetch(id: number) { return id; }",
            renamed: "export function get(id: number) { return id; }",
            modified: "export function fetch(id: number) { return id + 1; }",
            formatted: "export function fetch(id: number) {\n  // comment\n  return id;\n}",
            type_old: "export class User {}",
            type_new: "export class Account {}",
            method: Some(("export class User { get(): number { return 1; } }", "get")),
        },
        Spec {
            language: Language::Tsx,
            ext: "tsx",
            function: "export function fetch(id: number) { return id; }",
            renamed: "export function get(id: number) { return id; }",
            modified: "export function fetch(id: number) { return id + 1; }",
            formatted: "export function fetch(id: number) {\n  // comment\n  return id;\n}",
            type_old: "export class User {}",
            type_new: "export class Account {}",
            method: Some(("export class User { get(): number { return 1; } }", "get")),
        },
        Spec {
            language: Language::Python,
            ext: "py",
            function: "def fetch(id):\n    return id\n",
            renamed: "def get(id):\n    return id\n",
            modified: "def fetch(id):\n    return id + 1\n",
            formatted: "def fetch(id):\n    # comment\n    return id\n",
            type_old: "class User:\n    pass\n",
            type_new: "class Account:\n    pass\n",
            method: Some(("class User:\n    def get(self):\n        return 1\n", "get")),
        },
        Spec {
            language: Language::Go,
            ext: "go",
            function: "package x\nfunc fetch(id int) int { return id }",
            renamed: "package x\nfunc get(id int) int { return id }",
            modified: "package x\nfunc fetch(id int) int { return id + 1 }",
            formatted: "package x\nfunc fetch(id int) int {\n\t// comment\n\treturn id\n}",
            type_old: "package x\ntype User struct{}",
            type_new: "package x\ntype Account struct{}",
            method: Some((
                "package x\ntype User struct{}\nfunc (u User) Get() int { return 1 }",
                "Get",
            )),
        },
        Spec {
            language: Language::Rust,
            ext: "rs",
            function: "pub fn fetch(id: u32) -> u32 { id }",
            renamed: "pub fn get(id: u32) -> u32 { id }",
            modified: "pub fn fetch(id: u32) -> u32 { id + 1 }",
            formatted: "pub fn fetch(id: u32) -> u32 {\n    // comment\n    id\n}",
            type_old: "pub struct User;",
            type_new: "pub struct Account;",
            method: Some((
                "pub struct User;\nimpl User { pub fn get(&self) -> i32 { 1 } }",
                "get",
            )),
        },
        Spec {
            language: Language::Php,
            ext: "php",
            function: "<?php function fetch(int $id): int { return $id; }",
            renamed: "<?php function get(int $id): int { return $id; }",
            modified: "<?php function fetch(int $id): int { return $id + 1; }",
            formatted: "<?php function fetch(int $id): int {\n  // comment\n  return $id;\n}",
            type_old: "<?php class User {}",
            type_new: "<?php class Account {}",
            method: Some((
                "<?php class User { public function get(): int { return 1; } }",
                "get",
            )),
        },
        Spec {
            language: Language::C,
            ext: "c",
            function: "int fetch(int id) { return id; }",
            renamed: "int get(int id) { return id; }",
            modified: "int fetch(int id) { return id + 1; }",
            formatted: "int fetch(int id) {\n  // comment\n  return id;\n}",
            type_old: "struct User { int id; };",
            type_new: "struct Account { int id; };",
            method: None,
        },
        Spec {
            language: Language::Cpp,
            ext: "cpp",
            function: "int fetch(int id) { return id; }",
            renamed: "int get(int id) { return id; }",
            modified: "int fetch(int id) { return id + 1; }",
            formatted: "int fetch(int id) {\n  // comment\n  return id;\n}",
            type_old: "class User {};",
            type_new: "class Account {};",
            method: Some(("class User { public: int get() const; };", "get")),
        },
        Spec {
            language: Language::Zig,
            ext: "zig",
            function: "pub fn fetch(id: i32) i32 { return id; }",
            renamed: "pub fn get(id: i32) i32 { return id; }",
            modified: "pub fn fetch(id: i32) i32 { return id + 1; }",
            formatted: "pub fn fetch(id: i32) i32 {\n    // comment\n    return id;\n}",
            type_old: "pub const User = struct {};",
            type_new: "pub const Account = struct {};",
            method: Some((
                "pub const User = struct { pub fn get(self: *User) i32 { return 1; } };",
                "get",
            )),
        },
        Spec {
            language: Language::Java,
            ext: "java",
            function: "class Api { int fetch(int id) { return id; } }",
            renamed: "class Api { int get(int id) { return id; } }",
            modified: "class Api { int fetch(int id) { return id + 1; } }",
            formatted: "class Api {\n  // comment\n  int fetch(int id) { return id; }\n}",
            type_old: "class User {}",
            type_new: "class Account {}",
            method: Some(("class User { int get() { return 1; } }", "get")),
        },
        Spec {
            language: Language::CSharp,
            ext: "cs",
            function: "class Api { int Fetch(int id) { return id; } }",
            renamed: "class Api { int Get(int id) { return id; } }",
            modified: "class Api { int Fetch(int id) { return id + 1; } }",
            formatted: "class Api {\n  // comment\n  int Fetch(int id) { return id; }\n}",
            type_old: "class User {}",
            type_new: "class Account {}",
            method: Some(("class User { int Get() { return 1; } }", "Get")),
        },
        Spec {
            language: Language::Swift,
            ext: "swift",
            function: "func fetch(_ id: Int) -> Int { return id }",
            renamed: "func get(_ id: Int) -> Int { return id }",
            modified: "func fetch(_ id: Int) -> Int { return id + 1 }",
            formatted: "func fetch(_ id: Int) -> Int {\n    // comment\n    return id\n}",
            type_old: "class User {}",
            type_new: "class Account {}",
            method: Some(("class User { func get() -> Int { return 1 } }", "get")),
        },
        Spec {
            language: Language::JavaScript,
            ext: "js",
            function: "export function fetch(id) { return id; }",
            renamed: "export function get(id) { return id; }",
            modified: "export function fetch(id) { return id + 1; }",
            formatted: "export function fetch(id) {\n  // comment\n  return id;\n}",
            type_old: "export class User {}",
            type_new: "export class Account {}",
            method: Some(("export class User { get() { return 1; } }", "get")),
        },
        Spec {
            language: Language::Ruby,
            ext: "rb",
            function: "def fetch(id)\n  id\nend\n",
            renamed: "def get(id)\n  id\nend\n",
            modified: "def fetch(id)\n  id + 1\nend\n",
            formatted: "# comment\ndef fetch(id)\n  id\nend\n",
            type_old: "class User\nend\n",
            type_new: "class Account\nend\n",
            method: Some(("class User\n  def get\n    1\n  end\nend\n", "get")),
        },
        Spec {
            language: Language::Bash,
            ext: "sh",
            function: "#!/usr/bin/env bash\nfetch() {\n  echo \"$1\"\n}\n",
            renamed: "#!/usr/bin/env bash\nget() {\n  echo \"$1\"\n}\n",
            modified: "#!/usr/bin/env bash\nfetch() {\n  echo \"$2\"\n}\n",
            formatted: "#!/usr/bin/env bash\n# comment\nfetch() {\n  echo \"$1\"\n}\n",
            type_old: "",
            type_new: "",
            method: None,
        },
    ]
}

fn parse_pair(spec: &Spec, old: &str, new: &str) -> MatcherResult {
    let path = format!("input.{}", spec.ext);
    let old_unit = cdiff_lang::parse(spec.language, &path, old);
    let new_unit = cdiff_lang::parse(spec.language, &path, new);
    diff_units(&old_unit, &new_unit, &Options::default())
}

#[test]
fn rename_for_every_language() {
    for spec in specs() {
        let result = parse_pair(&spec, spec.function, spec.renamed);
        assert_eq!(
            result.changes.len(),
            1,
            "{:?}: {:?}",
            spec.language,
            result.changes
        );
        assert_eq!(
            result.changes[0].kind,
            ChangeType::Rename,
            "{:?}",
            spec.language
        );
        assert!(
            result.changes[0].name.eq_ignore_ascii_case("get"),
            "{:?}: {}",
            spec.language,
            result.changes[0].name
        );
    }
}

#[test]
fn modify_for_every_language() {
    for spec in specs() {
        let result = parse_pair(&spec, spec.function, spec.modified);
        assert_eq!(
            result.changes.len(),
            1,
            "{:?}: {:?}",
            spec.language,
            result.changes
        );
        assert_eq!(
            result.changes[0].kind,
            ChangeType::Modify,
            "{:?}",
            spec.language
        );
    }
}

#[test]
fn add_and_remove_for_every_language() {
    for spec in specs() {
        let added = parse_pair(&spec, "", spec.function);
        assert!(
            added.changes.iter().any(|change| {
                change.kind == ChangeType::Add && change.name.eq_ignore_ascii_case("fetch")
            }),
            "{:?}: {:?}",
            spec.language,
            added.changes
        );

        let removed = parse_pair(&spec, spec.function, "");
        assert!(
            removed.changes.iter().any(|change| {
                change.kind == ChangeType::Remove && change.name.eq_ignore_ascii_case("fetch")
            }),
            "{:?}: {:?}",
            spec.language,
            removed.changes
        );
    }
}

#[test]
fn formatting_is_noise_for_every_language() {
    for spec in specs() {
        let result = parse_pair(&spec, spec.function, spec.formatted);
        assert!(
            result.changes.is_empty(),
            "{:?}: {:?}",
            spec.language,
            result.changes
        );
    }
}

#[test]
fn type_rename_for_every_language() {
    for spec in specs() {
        if spec.type_old.is_empty() || spec.type_new.is_empty() {
            continue;
        }
        let result = parse_pair(&spec, spec.type_old, spec.type_new);
        assert_eq!(
            result.changes.len(),
            1,
            "{:?}: {:?}",
            spec.language,
            result.changes
        );
        assert_eq!(
            result.changes[0].kind,
            ChangeType::Rename,
            "{:?}",
            spec.language
        );
        assert_eq!(result.changes[0].name, "Account", "{:?}", spec.language);
    }
}

#[test]
fn file_move_collapses_for_every_language() {
    for spec in specs() {
        let old_path = format!("old.{}", spec.ext);
        let new_path = format!("new.{}", spec.ext);
        let old = cdiff_lang::parse(spec.language, &old_path, spec.function);
        let new = cdiff_lang::parse(spec.language, &new_path, spec.function);
        let result = diff_units(&old, &new, &Options::default());
        assert!(
            result.changes.is_empty(),
            "{:?}: {:?}",
            spec.language,
            result.changes
        );
        assert_eq!(
            result.file_changes.len(),
            1,
            "{:?}: {:?}",
            spec.language,
            result.file_changes
        );
        assert_eq!(
            result.file_changes[0].kind,
            FileChangeType::Rename,
            "{:?}",
            spec.language
        );
    }
}

#[test]
fn method_extraction_for_every_applicable_language() {
    for spec in specs() {
        let Some((source, method_name)) = spec.method else {
            continue;
        };
        let unit = cdiff_lang::parse(spec.language, &format!("input.{}", spec.ext), source);
        assert!(
            unit.symbols.iter().any(|symbol| symbol.name == "User"),
            "{:?}: {:?}",
            spec.language,
            unit.symbols
        );
        assert!(
            unit.symbols.iter().any(|symbol| symbol.name == method_name),
            "{:?}: {:?}",
            spec.language,
            unit.symbols
        );
    }
}

#[test]
fn cross_file_symbol_move_for_every_language() {
    for spec in specs() {
        let old_path = format!("old.{}", spec.ext);
        let new_path = format!("new.{}", spec.ext);
        let old = cdiff_lang::parse(spec.language, &old_path, spec.function);
        let new = cdiff_lang::parse(spec.language, &new_path, spec.function);
        let result = diff_symbols(
            &old.symbols,
            &new.symbols,
            &Options::default(),
            &MatchContext::default(),
        );
        assert!(
            result.changes.iter().any(|change| {
                change.kind == ChangeType::Move && change.name.eq_ignore_ascii_case("fetch")
            }),
            "{:?}: {:?}",
            spec.language,
            result.changes
        );
    }
}
