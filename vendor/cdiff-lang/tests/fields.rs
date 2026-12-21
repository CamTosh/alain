use cdiff_core::diff_units;
use cdiff_core::model::{Language, SymbolKind};
use cdiff_core::schema::{ChangeType, Options};

struct Case {
    language: Language,
    path: &'static str,
    old: &'static str,
    new: &'static str,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            language: Language::TypeScript,
            path: "user.ts",
            old: "export class User { id: number; }",
            new: "export class User { key: number; }",
        },
        Case {
            language: Language::JavaScript,
            path: "user.js",
            old: "export class User { id = 0; }",
            new: "export class User { key = 0; }",
        },
        Case {
            language: Language::Python,
            path: "user.py",
            old: "class User:\n    id: int = 0\n",
            new: "class User:\n    key: int = 0\n",
        },
        Case {
            language: Language::Go,
            path: "user.go",
            old: "package x\ntype User struct {\n\tID int\n}\n",
            new: "package x\ntype User struct {\n\tKey int\n}\n",
        },
        Case {
            language: Language::Rust,
            path: "user.rs",
            old: "pub struct User { id: u32 }",
            new: "pub struct User { key: u32 }",
        },
        Case {
            language: Language::C,
            path: "user.c",
            old: "struct User { int id; };",
            new: "struct User { int key; };",
        },
        Case {
            language: Language::Cpp,
            path: "user.cpp",
            old: "class User { int id; };",
            new: "class User { int key; };",
        },
        Case {
            language: Language::Zig,
            path: "user.zig",
            old: "pub const User = struct { id: i32 };",
            new: "pub const User = struct { key: i32 };",
        },
        Case {
            language: Language::Java,
            path: "User.java",
            old: "class User { int id; }",
            new: "class User { int key; }",
        },
        Case {
            language: Language::CSharp,
            path: "User.cs",
            old: "class User { int id; }",
            new: "class User { int key; }",
        },
        Case {
            language: Language::Php,
            path: "User.php",
            old: "<?php class User { public int $id; }",
            new: "<?php class User { public int $key; }",
        },
        Case {
            language: Language::Swift,
            path: "User.swift",
            old: "class User { var id: Int = 0 }",
            new: "class User { var key: Int = 0 }",
        },
    ]
}

#[test]
fn field_rename_for_supported_languages() {
    for case in cases() {
        let old = cdiff_lang::parse(case.language, case.path, case.old);
        let new = cdiff_lang::parse(case.language, case.path, case.new);
        let result = diff_units(&old, &new, &Options::default());
        assert_eq!(
            result.changes.len(),
            1,
            "{:?}: {:?}",
            case.language,
            result.changes
        );
        assert_eq!(
            result.changes[0].kind,
            ChangeType::Rename,
            "{:?}",
            case.language
        );
        assert_eq!(
            result.changes[0].symbol_kind,
            SymbolKind::Field,
            "{:?}",
            case.language
        );
        assert!(
            result.changes[0].name.eq_ignore_ascii_case("key"),
            "{:?}: {}",
            case.language,
            result.changes[0].name
        );
    }
}

#[test]
fn field_type_change_is_modify() {
    let cases = [
        (
            Language::TypeScript,
            "user.ts",
            "export class User { id: number; }",
            "export class User { id: string; }",
        ),
        (
            Language::Rust,
            "user.rs",
            "pub struct User { id: u32 }",
            "pub struct User { id: u64 }",
        ),
        (
            Language::C,
            "user.c",
            "struct User { int id; };",
            "struct User { long id; };",
        ),
        (
            Language::Java,
            "User.java",
            "class User { int id; }",
            "class User { String id; }",
        ),
        (
            Language::CSharp,
            "User.cs",
            "class User { int id; }",
            "class User { string id; }",
        ),
        (
            Language::Swift,
            "User.swift",
            "class User { var id: Int = 0 }",
            "class User { var id: String = \"\" }",
        ),
    ];

    for (language, path, old, new) in cases {
        let old = cdiff_lang::parse(language, path, old);
        let new = cdiff_lang::parse(language, path, new);
        let result = diff_units(&old, &new, &Options::default());
        assert_eq!(
            result.changes.len(),
            1,
            "{language:?}: {:?}",
            result.changes
        );
        assert_eq!(result.changes[0].kind, ChangeType::Modify, "{language:?}");
        assert_eq!(
            result.changes[0].symbol_kind,
            SymbolKind::Field,
            "{language:?}"
        );
    }
}
