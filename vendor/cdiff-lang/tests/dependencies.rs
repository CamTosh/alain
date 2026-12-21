//! Import/dependency changes are file-level evidence, separate from symbols.

use cdiff_core::pipeline::build_response;
use cdiff_core::schema::Options;
use cdiff_lang::parse;

#[test]
fn typescript_imports_are_reported_as_added_and_removed() {
    let old = "import React from \"react\";\nimport { a } from \"./a\";\nexport function run() { return a(); }\n";
    let new = "import { a } from \"./a\";\nimport { b } from \"./b\";\nexport function run() { return a() + b(); }\n";
    let old_unit = parse(cdiff_core::model::Language::TypeScript, "src/a.ts", old);
    let new_unit = parse(cdiff_core::model::Language::TypeScript, "src/a.ts", new);
    let response = build_response(
        &old_unit,
        &new_unit,
        old,
        new,
        &Options::default(),
        Default::default(),
    );
    assert_eq!(
        response.dependency_changes.len(),
        1,
        "{:?}",
        response.dependency_changes
    );
    let change = &response.dependency_changes[0];
    assert_eq!(change.file, "src/a.ts");
    assert_eq!(change.added, vec!["./b".to_string()]);
    assert_eq!(change.removed, vec!["react".to_string()]);
}

#[test]
fn python_and_go_import_forms_are_recognized() {
    let python = parse(
        cdiff_core::model::Language::Python,
        "a.py",
        "import os\nfrom package.mod import thing\n",
    );
    assert_eq!(
        python.imports,
        vec!["os".to_string(), "package.mod".to_string()]
    );
    let go = parse(
        cdiff_core::model::Language::Go,
        "a.go",
        "package x\nimport (\n  \"fmt\"\n  alias \"example.com/pkg\"\n)\n",
    );
    assert_eq!(
        go.imports,
        vec!["example.com/pkg".to_string(), "fmt".to_string()]
    );
}
