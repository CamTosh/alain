//! Focused extraction tests for the TypeScript/JavaScript/TSX adapter:
//! constants and globals, namespaces/modules, decorators and generic
//! parameters, and the container-layer diff behaviour those enable.

use cdiff_core::diff_units;
use cdiff_core::model::{Container, ContainerKind, Language, Symbol, SymbolKind, Token};
use cdiff_core::schema::{Change, ChangeType, Options};
use serde_json::{json, Value};

fn parse(language: Language, path: &str, source: &str) -> cdiff_core::FileUnit {
    cdiff_lang::parse(language, path, source)
}

fn symbol<'a>(unit: &'a cdiff_core::FileUnit, qualified_name: &str) -> &'a Symbol {
    unit.symbols
        .iter()
        .find(|symbol| symbol.qualified_name == qualified_name)
        .unwrap_or_else(|| {
            panic!(
                "missing symbol `{qualified_name}`; parsed: {:?}",
                unit.symbols
                    .iter()
                    .map(|symbol| symbol.qualified_name.as_str())
                    .collect::<Vec<_>>()
            )
        })
}

fn container<'a>(unit: &'a cdiff_core::FileUnit, qualified_name: &str) -> &'a Container {
    unit.containers
        .iter()
        .find(|container| container.qualified_name == qualified_name)
        .unwrap_or_else(|| {
            panic!(
                "missing container `{qualified_name}`; parsed: {:?}",
                unit.containers
                    .iter()
                    .map(|container| container.qualified_name.as_str())
                    .collect::<Vec<_>>()
            )
        })
}

fn token_texts_contain(tokens: &[Token], needle: &str) -> bool {
    tokens.iter().any(|token| token.text.as_ref() == needle)
}

fn metadata_before_after(change: &Change, field: &str) -> (Vec<String>, Vec<String>) {
    let metadata = change
        .attributes
        .get("metadata")
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("change has no metadata attribute: {:?}", change.attributes));
    let entry = metadata
        .get(field)
        .unwrap_or_else(|| panic!("change has no {field} metadata: {metadata:?}"));
    let list = |value: &Value| {
        value
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    };
    (list(&entry["before"]), list(&entry["after"]))
}

fn aspects(change: &Change) -> Vec<String> {
    change
        .attributes
        .get("aspects")
        .and_then(Value::as_array)
        .map(|aspects| {
            aspects
                .iter()
                .filter_map(|aspect| aspect.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn typescript_constants_and_globals_are_extracted() {
    let source = r#"
export const API_URL: string = "https://example.test";
export const A = 1, B = 2;
let counter = 0;
const internal = secret;
var legacy: number;
const { destructured } = payload;
const handler = () => 1;
declare const ambient: string;
export declare const COMPILED: string;
const Decorated = @sealed class {};
"#;
    let unit = parse(Language::TypeScript, "constants.ts", source);

    let api_url = symbol(&unit, "API_URL");
    assert_eq!(api_url.kind, SymbolKind::Const);
    assert!(api_url.is_public);
    assert_eq!(api_url.signature_text, "const API_URL: string");
    assert!(token_texts_contain(&api_url.signature_tokens, "const"));
    assert!(token_texts_contain(&api_url.signature_tokens, "string"));
    // The initializer is body, the type annotation is signature.
    assert!(token_texts_contain(
        &api_url.body_tokens,
        "https://example.test"
    ));
    assert!(!token_texts_contain(&api_url.body_tokens, "const"));

    // One symbol per declarator.
    assert_eq!(symbol(&unit, "A").kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "B").kind, SymbolKind::Const);
    assert!(symbol(&unit, "A").is_public && symbol(&unit, "B").is_public);

    let counter = symbol(&unit, "counter");
    assert_eq!(counter.kind, SymbolKind::Var);
    assert!(!counter.is_public);
    assert_eq!(counter.signature_text, "let counter");

    let internal = symbol(&unit, "internal");
    assert_eq!(internal.kind, SymbolKind::Const);
    assert!(!internal.is_public);

    let legacy = symbol(&unit, "legacy");
    assert_eq!(legacy.kind, SymbolKind::Var);
    assert!(!legacy.is_public);
    assert_eq!(legacy.signature_text, "var legacy: number");

    // Destructuring patterns are skipped; function values stay Function.
    assert!(unit
        .symbols
        .iter()
        .all(|symbol| symbol.name != "destructured"));
    assert_eq!(symbol(&unit, "handler").kind, SymbolKind::Function);
    // No initializer: an abstract fingerprint (>= 6 tokens) keeps the body
    // stable across renames.
    assert!(legacy.body_tokens.len() >= 6);

    // `declare const` is unwrapped through the ambient declaration.
    let ambient = symbol(&unit, "ambient");
    assert_eq!(ambient.kind, SymbolKind::Const);
    assert!(!ambient.is_public);
    assert!(ambient.body_tokens.len() >= 6);

    let compiled = symbol(&unit, "COMPILED");
    assert_eq!(compiled.kind, SymbolKind::Const);
    assert!(compiled.is_public);

    // A class expression is a constant binding; its decorator is metadata and
    // does not leak into the body tokens.
    let decorated = symbol(&unit, "Decorated");
    assert_eq!(decorated.kind, SymbolKind::Const);
    assert_eq!(decorated.metadata.decorators, vec!["@sealed".to_string()]);
    assert!(decorated
        .signature_text
        .starts_with("@sealed const Decorated"));
    assert!(!token_texts_contain(&decorated.body_tokens, "@"));
}

#[test]
fn javascript_constants_and_globals_are_extracted() {
    let source = r#"
export const ENABLED = true;
let counter = 0;
var legacy = 1;
export let flag;
"#;
    let unit = parse(Language::JavaScript, "constants.js", source);

    let enabled = symbol(&unit, "ENABLED");
    assert_eq!(enabled.kind, SymbolKind::Const);
    assert!(enabled.is_public);

    let counter = symbol(&unit, "counter");
    assert_eq!(counter.kind, SymbolKind::Var);
    assert!(!counter.is_public);

    let legacy = symbol(&unit, "legacy");
    assert_eq!(legacy.kind, SymbolKind::Var);
    assert!(!legacy.is_public);

    let flag = symbol(&unit, "flag");
    assert_eq!(flag.kind, SymbolKind::Var);
    assert!(flag.is_public);
}

#[test]
fn namespaces_create_a_module_symbol_and_a_namespace_container() {
    let source = r#"
export namespace Api {
  export function fetchUser(id: string): User {
    return db.find(id);
  }

  export const VERSION: string = "v1";

  export namespace Inner {
    export function helper(): number {
      return 1;
    }
  }

  function namespaceLocal(): void {}
}
"#;
    let unit = parse(Language::TypeScript, "api.ts", source);

    let api = symbol(&unit, "Api");
    assert_eq!(api.kind, SymbolKind::Module);
    assert_eq!(api.parent, None);
    assert_eq!(api.container, None);
    assert_eq!(api.signature_text, "namespace Api");
    assert!(api.is_public);

    let api_container = container(&unit, "Api");
    assert_eq!(api_container.kind, ContainerKind::Namespace);
    assert_eq!(api_container.parent, None);
    assert!(api_container.is_public);

    let fetch_user = symbol(&unit, "Api.fetchUser");
    assert_eq!(fetch_user.kind, SymbolKind::Function);
    assert_eq!(fetch_user.parent.as_deref(), Some("Api"));
    assert_eq!(
        fetch_user.container.as_deref(),
        Some(api_container.id.as_str())
    );
    assert!(fetch_user.is_public);

    let version = symbol(&unit, "Api.VERSION");
    assert_eq!(version.kind, SymbolKind::Const);
    assert_eq!(
        version.container.as_deref(),
        Some(api_container.id.as_str())
    );
    assert!(version.is_public);

    let inner = symbol(&unit, "Api.Inner");
    assert_eq!(inner.kind, SymbolKind::Module);
    assert_eq!(inner.parent.as_deref(), Some("Api"));
    assert_eq!(inner.container.as_deref(), Some(api_container.id.as_str()));

    let inner_container = container(&unit, "Api.Inner");
    assert_eq!(inner_container.kind, ContainerKind::Namespace);
    assert_eq!(
        inner_container.parent.as_deref(),
        Some(api_container.id.as_str())
    );

    let helper = symbol(&unit, "Api.Inner.helper");
    assert_eq!(
        helper.container.as_deref(),
        Some(inner_container.id.as_str())
    );
    assert!(helper.is_public);

    // The exported namespace carries visibility to its children.
    assert!(symbol(&unit, "Api.namespaceLocal").is_public);

    // Classified children are symbols, not module body tokens.
    assert!(!token_texts_contain(&api.body_tokens, "fetchUser"));
    assert!(!token_texts_contain(&api.body_tokens, "VERSION"));
}

#[test]
fn ambient_modules_and_dotted_namespaces_are_extracted() {
    let unit = parse(
        Language::TypeScript,
        "ambient.ts",
        r#"
declare module "pkg" {
  export const VERSION: string;
  namespace Inner {
    const hidden: number;
  }
}

export namespace Outer.Inner {
  export function run(): void {}
}

module Bare {
  export function ping(): void {}
}
"#,
    );

    let pkg = symbol(&unit, "pkg");
    assert_eq!(pkg.kind, SymbolKind::Module);
    assert_eq!(pkg.signature_text, "module pkg");
    assert!(!pkg.is_public);
    let pkg_container = container(&unit, "pkg");
    assert_eq!(pkg_container.kind, ContainerKind::Namespace);
    assert!(!pkg_container.is_public);
    assert_eq!(pkg.container, None);

    let version = symbol(&unit, "pkg.VERSION");
    assert_eq!(version.kind, SymbolKind::Const);
    assert_eq!(
        version.container.as_deref(),
        Some(pkg_container.id.as_str())
    );
    assert!(!version.is_public);

    let inner = container(&unit, "pkg.Inner");
    assert_eq!(inner.parent.as_deref(), Some(pkg_container.id.as_str()));
    let hidden = symbol(&unit, "pkg.Inner.hidden");
    assert_eq!(hidden.container.as_deref(), Some(inner.id.as_str()));

    // Dotted namespace declarations: one module symbol and one container with
    // the full dotted qualified name.
    let dotted = symbol(&unit, "Outer.Inner");
    assert_eq!(dotted.kind, SymbolKind::Module);
    assert!(dotted.is_public);
    let dotted_container = container(&unit, "Outer.Inner");
    assert_eq!(dotted_container.kind, ContainerKind::Namespace);
    assert!(dotted_container.is_public);
    assert_eq!(dotted_container.parent, None);
    let run = symbol(&unit, "Outer.Inner.run");
    assert_eq!(run.container.as_deref(), Some(dotted_container.id.as_str()));
    assert!(run.is_public);

    // `module M {}` parses as node kind `module`, not `internal_module`.
    assert_eq!(symbol(&unit, "Bare").kind, SymbolKind::Module);
    assert_eq!(container(&unit, "Bare").kind, ContainerKind::Namespace);
}

#[test]
fn tsx_uses_the_same_extraction() {
    let unit = parse(
        Language::Tsx,
        "app.tsx",
        r#"
export const TITLE: string = "app";

@sealed
export class App<T> {
  @dec
  render(): string {
    return <div />;
  }

  get(): T {
    return value;
  }
}
"#,
    );

    let title = symbol(&unit, "TITLE");
    assert_eq!(title.kind, SymbolKind::Const);
    assert!(title.is_public);

    let app = symbol(&unit, "App");
    assert_eq!(app.kind, SymbolKind::Class);
    assert_eq!(app.metadata.decorators, vec!["@sealed".to_string()]);
    assert_eq!(app.metadata.generics, vec!["T".to_string()]);
    assert_eq!(
        symbol(&unit, "App.render").metadata.decorators,
        vec!["@dec".to_string()]
    );
}

#[test]
fn namespace_add_is_a_container_change_not_a_module_symbol_change() {
    let old = parse(
        Language::TypeScript,
        "api.ts",
        "export function ping(): number {\n  return 1;\n}\n",
    );
    let new = parse(
        Language::TypeScript,
        "api.ts",
        r#"
export function ping(): number {
  return 1;
}

export namespace Api {
  export function fetchUser(): number {
    return 2;
  }
}
"#,
    );
    let result = diff_units(&old, &new, &Options::default());

    assert_eq!(
        result
            .changes
            .iter()
            .map(|change| (change.kind, change.name.as_str()))
            .collect::<Vec<_>>(),
        vec![(ChangeType::Add, "fetchUser")]
    );
    assert!(result
        .changes
        .iter()
        .all(|change| change.symbol_kind != SymbolKind::Module));

    assert_eq!(result.container_changes.len(), 1);
    let container_change = &result.container_changes[0];
    assert_eq!(container_change.kind, ChangeType::Add);
    assert_eq!(container_change.container_kind, ContainerKind::Namespace);
    assert_eq!(container_change.name, "Api");
    assert_eq!(
        container_change.attributes.get("public"),
        Some(&json!(true))
    );
}

#[test]
fn namespace_rename_is_a_container_change_and_collapses_children() {
    let old = parse(
        Language::TypeScript,
        "api.ts",
        r#"
export namespace OldApi {
  export function fetchUser(): User {
    return db.find();
  }

  export class Client {
    get(): number {
      return 1;
    }
  }
}
"#,
    );
    let new = parse(
        Language::TypeScript,
        "api.ts",
        r#"
export namespace NewApi {
  export function fetchUser(): User {
    return db.find();
  }

  export class Client {
    get(): number {
      return 1;
    }
  }
}
"#,
    );
    let result = diff_units(&old, &new, &Options::default());

    // The namespace declaration is represented by the container change, and
    // every unchanged child moved with the container.
    assert!(result.changes.is_empty(), "{:?}", result.changes);
    assert_eq!(result.container_changes.len(), 1);
    let container_change = &result.container_changes[0];
    assert_eq!(container_change.kind, ChangeType::Rename);
    assert_eq!(container_change.container_kind, ContainerKind::Namespace);
    assert_eq!(container_change.name, "NewApi");
    assert_eq!(
        container_change
            .old
            .as_ref()
            .map(|old| old.qualified_name.as_str()),
        Some("OldApi")
    );
    assert_eq!(
        container_change.attributes.get("renamed_from"),
        Some(&json!("OldApi"))
    );
}

#[test]
fn namespace_move_collapses_child_changes() {
    let source = r#"
export namespace Api {
  export function fetchUser(): User {
    return db.find();
  }
}
"#;
    let old = parse(Language::TypeScript, "api/old.ts", source);
    let new = parse(Language::TypeScript, "api/new.ts", source);
    let result = diff_units(&old, &new, &Options::default());

    assert!(result.changes.is_empty(), "{:?}", result.changes);
    assert!(
        result.container_changes.is_empty(),
        "{:?}",
        result.container_changes
    );
    assert_eq!(result.file_changes.len(), 1);
}

#[test]
fn decorators_live_in_metadata_and_change_one_modify() {
    let without = r#"
export class Widget {
  render(): string {
    return "x";
  }
}
"#;
    let with = r#"
@sealed
export class Widget {
  render(): string {
    return "x";
  }
}
"#;
    let old = parse(Language::TypeScript, "widget.ts", without);
    let new = parse(Language::TypeScript, "widget.ts", with);

    let decorated = symbol(&new, "Widget");
    assert_eq!(decorated.metadata.decorators, vec!["@sealed".to_string()]);
    assert!(decorated.signature_text.starts_with("@sealed class Widget"));
    assert!(!token_texts_contain(&decorated.signature_tokens, "@"));
    assert!(!token_texts_contain(&decorated.body_tokens, "@"));

    let added = diff_units(&old, &new, &Options::default());
    assert_eq!(added.changes.len(), 1, "{:?}", added.changes);
    let change = &added.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.symbol_kind, SymbolKind::Class);
    assert!(aspects(change).iter().any(|aspect| aspect == "metadata"));
    assert_eq!(
        metadata_before_after(change, "decorators"),
        (Vec::new(), vec!["@sealed".to_string()])
    );

    // `export @sealed class` spells the same metadata.
    let after_export = parse(
        Language::TypeScript,
        "widget.ts",
        "export @sealed\nclass Widget {\n  render(): string {\n    return \"x\";\n  }\n}\n",
    );
    assert_eq!(
        symbol(&after_export, "Widget").metadata.decorators,
        vec!["@sealed".to_string()]
    );

    let removed = diff_units(&new, &old, &Options::default());
    assert_eq!(removed.changes.len(), 1, "{:?}", removed.changes);
    let change = &removed.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(
        metadata_before_after(change, "decorators"),
        (vec!["@sealed".to_string()], Vec::new())
    );
}

#[test]
fn method_and_field_decorators_are_metadata_not_tokens() {
    let plain = parse(
        Language::TypeScript,
        "component.ts",
        r#"
export class C {
  name: string = "x";
  run(): void {}
}
"#,
    );
    let decorated = parse(
        Language::TypeScript,
        "component.ts",
        r#"
@Component()
export class C {
  @Input() name: string = "x";
  @dec
  run(): void {}
}
"#,
    );

    let plain_class = symbol(&plain, "C");
    let decorated_class = symbol(&decorated, "C");
    assert_eq!(plain_class.metadata.decorators, Vec::<String>::new());
    assert_eq!(
        decorated_class.metadata.decorators,
        vec!["@Component()".to_string()]
    );
    assert!(decorated_class
        .signature_text
        .starts_with("@Component() class C"));
    // Decorators belong to metadata only: the class body hash is unchanged by
    // member decorators and no decorator token survives in the tokens.
    assert_eq!(plain_class.body_hash, decorated_class.body_hash);
    assert_eq!(
        plain_class.signature_tokens,
        decorated_class.signature_tokens
    );
    assert!(!token_texts_contain(&decorated_class.body_tokens, "@"));
    assert!(!token_texts_contain(&decorated_class.body_tokens, "Input"));

    let plain_field = symbol(&plain, "C.name");
    let decorated_field = symbol(&decorated, "C.name");
    assert_eq!(
        decorated_field.metadata.decorators,
        vec!["@Input()".to_string()]
    );
    assert!(decorated_field.signature_text.starts_with("@Input() name"));
    assert_eq!(
        plain_field.signature_tokens,
        decorated_field.signature_tokens
    );
    assert_eq!(plain_field.body_tokens, decorated_field.body_tokens);

    let plain_method = symbol(&plain, "C.run");
    let decorated_method = symbol(&decorated, "C.run");
    assert_eq!(
        decorated_method.metadata.decorators,
        vec!["@dec".to_string()]
    );
    assert!(decorated_method.signature_text.starts_with("@dec run"));
    assert_eq!(
        plain_method.signature_tokens,
        decorated_method.signature_tokens
    );
}

#[test]
fn javascript_decorators_are_extracted() {
    let unit = parse(
        Language::JavaScript,
        "decorated.js",
        r#"
@sealed
class D {
  @dec
  m() {}
}
"#,
    );
    let class = symbol(&unit, "D");
    assert_eq!(class.kind, SymbolKind::Class);
    assert_eq!(class.metadata.decorators, vec!["@sealed".to_string()]);
    assert_eq!(
        symbol(&unit, "D.m").metadata.decorators,
        vec!["@dec".to_string()]
    );
}

#[test]
fn generic_parameters_are_extracted_for_every_declaration_kind() {
    let unit = parse(
        Language::TypeScript,
        "generics.ts",
        r#"
export function identity<T>(value: T): T {
  return value;
}

export class Box<T> {
  value?: T;

  get<TValue>(value: TValue): TValue {
    return value;
  }
}

export interface Pair<A, B> {
  first: A;
  second: B;
}

export type Maybe<T> = T | null;

export const map = <T,>(value: T) => value;
"#,
    );

    let function = symbol(&unit, "identity");
    assert_eq!(function.kind, SymbolKind::Function);
    assert_eq!(function.metadata.generics, vec!["T".to_string()]);

    let class = symbol(&unit, "Box");
    assert_eq!(class.metadata.generics, vec!["T".to_string()]);
    // Generics stay in the signature tokens as well as in metadata.
    assert!(token_texts_contain(&class.signature_tokens, "<"));
    assert_eq!(
        symbol(&unit, "Box.get").metadata.generics,
        vec!["TValue".to_string()]
    );

    let interface = symbol(&unit, "Pair");
    assert_eq!(
        interface.metadata.generics,
        vec!["A".to_string(), "B".to_string()]
    );

    let alias = symbol(&unit, "Maybe");
    assert_eq!(alias.metadata.generics, vec!["T".to_string()]);

    let arrow = symbol(&unit, "map");
    assert_eq!(arrow.kind, SymbolKind::Function);
    assert_eq!(arrow.metadata.generics, vec!["T".to_string()]);
}

#[test]
fn generic_parameter_change_is_a_metadata_modify() {
    let old = parse(
        Language::TypeScript,
        "box.ts",
        "export class Box<T> {\n  value?: T;\n}\n",
    );
    let new = parse(
        Language::TypeScript,
        "box.ts",
        "export class Box<T, U> {\n  value?: T;\n}\n",
    );
    let result = diff_units(&old, &new, &Options::default());

    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.symbol_kind, SymbolKind::Class);
    assert!(aspects(change).iter().any(|aspect| aspect == "metadata"));
    assert_eq!(
        metadata_before_after(change, "generics"),
        (
            vec!["T".to_string()],
            vec!["T".to_string(), "U".to_string()]
        )
    );
}

#[test]
fn parallel_top_level_extraction_keeps_every_declaration() {
    let mut source = String::new();
    for index in 0..20 {
        source.push_str(&format!("export const C{index} = {index};\n"));
    }
    source.push_str("export namespace Ns {\n  export function f(): void {}\n}\n");
    let unit = parse(Language::TypeScript, "many.ts", &source);

    assert_eq!(
        unit.symbols
            .iter()
            .filter(|symbol| symbol.kind == SymbolKind::Const)
            .count(),
        20
    );
    assert_eq!(symbol(&unit, "Ns").kind, SymbolKind::Module);
    let ns_container = container(&unit, "Ns");
    assert_eq!(
        symbol(&unit, "Ns.f").container.as_deref(),
        Some(ns_container.id.as_str())
    );
}

#[test]
fn namespace_rename_reports_only_children_that_changed() {
    let old = parse(
        Language::TypeScript,
        "api.ts",
        r#"
export namespace OldApi {
  export function stable(): number {
    return 1;
  }

  export function changing(): number {
    return 2;
  }
}
"#,
    );
    let new = parse(
        Language::TypeScript,
        "api.ts",
        r#"
export namespace NewApi {
  export function stable(): number {
    return 1;
  }

  export function changing(): number {
    return 3;
  }
}
"#,
    );
    let result = diff_units(&old, &new, &Options::default());

    assert_eq!(
        result.container_changes.len(),
        1,
        "{:?}",
        result.container_changes
    );
    assert_eq!(result.container_changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.name, "changing");
    assert!(
        change.attributes.contains_key("moved_with_container"),
        "{:?}",
        change.attributes
    );
}

#[test]
fn constant_rename_is_a_rename_and_value_change_is_a_modify() {
    let old = parse(
        Language::TypeScript,
        "config.ts",
        "export const API_PATH = \"/v1\";\n",
    );
    let renamed = parse(
        Language::TypeScript,
        "config.ts",
        "export const API_ROUTE = \"/v1\";\n",
    );
    let result = diff_units(&old, &renamed, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes[0].name, "API_ROUTE");

    let modified = parse(
        Language::TypeScript,
        "config.ts",
        "export const API_PATH = \"/v2\";\n",
    );
    let result = diff_units(&old, &modified, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert!(aspects(change).iter().any(|aspect| aspect == "body"));
}

#[test]
fn export_type_star_does_not_degrade_the_file() {
    let unit = parse(
        Language::TypeScript,
        "worker.ts",
        "export type * from \"./types\";\nexport type * as ns from \"./ns\";\nexport const x = 1;\n",
    );
    assert_eq!(
        unit.parse_quality,
        cdiff_core::model::ParseQuality::Ok,
        "treesitter 0.23 lacks `export type *`; it must not poison the file"
    );
    assert_eq!(symbol(&unit, "x").name, "x");
}

#[test]
fn variance_annotations_do_not_degrade_the_file() {
    let unit = parse(
        Language::TypeScript,
        "types.ts",
        "interface Box<in T, out U> {\n  value: T;\n}\nexport type Alias<in T> = Box<T, string>;\nexport const x = 1;\n",
    );
    assert_eq!(
        unit.parse_quality,
        cdiff_core::model::ParseQuality::Ok,
        "variance annotations are type-system metadata, not syntax errors"
    );
    assert_eq!(symbol(&unit, "Box").name, "Box");
    assert_eq!(symbol(&unit, "Box.value").name, "value");
    assert_eq!(symbol(&unit, "x").name, "x");
}

#[test]
fn type_arguments_on_tagged_templates_do_not_degrade_the_file() {
    let unit = parse(
        Language::TypeScript,
        "reports/worker.ts",
        "const row = await db.queryRow<{\n  id: string;\n  attempt: number;\n}>`\n  SELECT id FROM analyses\n`;\nconst next = await db.queryRow<{ fn: (x: number) => string }>`\n  SELECT 1\n`;\nexport const x = 1;\n",
    );
    assert_eq!(
        unit.parse_quality,
        cdiff_core::model::ParseQuality::Ok,
        "type arguments on a tagged template are valid TypeScript"
    );
    assert_eq!(symbol(&unit, "x").name, "x");
}
