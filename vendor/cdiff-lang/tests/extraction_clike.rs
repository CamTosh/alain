//! Focused extraction + matcher tests for the shared C-like adapter
//! (`cdiff_lang::clike`): Rust, C, C++, Java, C#, Swift, PHP, Ruby, Bash and Zig.
//!
//! These pin the new declaration kinds (constants/globals/modules), the
//! structured metadata (decorators/annotations/attributes + generics) and the
//! container layer (Rust impl/trait/mod, C++/C#/PHP namespaces, Swift
//! extensions, Ruby modules).

use cdiff_core::matcher::diff_symbols_with_containers;
use cdiff_core::model::{
    Container, ContainerKind, ContainerOrigin, FileUnit, Language, Symbol, SymbolKind,
};
use cdiff_core::schema::{ChangeType, Options};
use cdiff_core::{diff_units, MatchContext};

fn parse(language: Language, path: &str, source: &str) -> FileUnit {
    cdiff_lang::parse(language, path, source)
}

fn symbol<'a>(unit: &'a FileUnit, qualified_name: &str) -> &'a Symbol {
    unit.symbols
        .iter()
        .find(|symbol| symbol.qualified_name == qualified_name)
        .unwrap_or_else(|| {
            panic!(
                "missing symbol {qualified_name}; have {:?}",
                unit.symbols
                    .iter()
                    .map(|symbol| symbol.qualified_name.as_str())
                    .collect::<Vec<_>>()
            )
        })
}

fn maybe_symbol<'a>(unit: &'a FileUnit, qualified_name: &str) -> Option<&'a Symbol> {
    unit.symbols
        .iter()
        .find(|symbol| symbol.qualified_name == qualified_name)
}

fn container<'a>(unit: &'a FileUnit, kind: ContainerKind, qualified_name: &str) -> &'a Container {
    unit.containers
        .iter()
        .find(|container| container.kind == kind && container.qualified_name == qualified_name)
        .unwrap_or_else(|| {
            panic!(
                "missing {kind:?} container {qualified_name}; have {:?}",
                unit.containers
                    .iter()
                    .map(|container| (container.kind, container.qualified_name.as_str()))
                    .collect::<Vec<_>>()
            )
        })
}

fn containers(unit: &FileUnit, kind: ContainerKind) -> Vec<&Container> {
    unit.containers
        .iter()
        .filter(|container| container.kind == kind)
        .collect()
}

fn decorators(symbol: &Symbol) -> &[String] {
    &symbol.metadata.decorators
}

fn generics(symbol: &Symbol) -> &[String] {
    &symbol.metadata.generics
}

fn has_aspect(
    attributes: &std::collections::BTreeMap<String, serde_json::Value>,
    aspect: &str,
) -> bool {
    attributes
        .get("aspects")
        .and_then(serde_json::Value::as_array)
        .map(|aspects| aspects.iter().any(|value| value.as_str() == Some(aspect)))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Rust
// ---------------------------------------------------------------------------

#[test]
fn rust_constants_statics_and_modules_are_extracted() {
    let unit = parse(
        Language::Rust,
        "lib.rs",
        r#"
pub const MAX: usize = 10;
static COUNTER: u32 = 0;
static mut MUTABLE_COUNTER: u32 = 0;
pub mod outer {
    pub const INNER: u8 = 1;
    pub mod inner { pub fn f() {} }
}
mod external_file;
"#,
    );
    let max = symbol(&unit, "MAX");
    assert_eq!(max.kind, SymbolKind::Const);
    assert!(max.is_public);
    let counter = symbol(&unit, "COUNTER");
    assert_eq!(counter.kind, SymbolKind::Var);
    assert!(!counter.is_public);
    assert_eq!(
        symbol(&unit, "MUTABLE_COUNTER").kind,
        SymbolKind::Var,
        "static mut is still a Var"
    );

    let outer_module = symbol(&unit, "outer");
    assert_eq!(outer_module.kind, SymbolKind::Module);
    assert!(outer_module.is_public);
    let outer_container = container(&unit, ContainerKind::Module, "outer");
    assert_eq!(
        outer_module.container, None,
        "declaration keeps the parent container"
    );

    let inner_module = symbol(&unit, "outer.inner");
    assert_eq!(inner_module.kind, SymbolKind::Module);
    assert_eq!(inner_module.parent.as_deref(), Some("outer"));
    let inner_container = container(&unit, ContainerKind::Module, "outer.inner");
    assert_eq!(
        inner_container.parent.as_deref(),
        Some(outer_container.id.as_str())
    );
    assert_eq!(
        inner_module.container.as_deref(),
        Some(outer_container.id.as_str())
    );

    let inner_const = symbol(&unit, "outer.INNER");
    assert_eq!(inner_const.kind, SymbolKind::Const);
    assert_eq!(inner_const.parent.as_deref(), Some("outer"));
    assert_eq!(
        inner_const.container.as_deref(),
        Some(outer_container.id.as_str())
    );

    let f = symbol(&unit, "outer.inner.f");
    assert_eq!(f.kind, SymbolKind::Function);
    assert_eq!(f.container.as_deref(), Some(inner_container.id.as_str()));

    // Declaration-only modules still become symbols + containers.
    let external = symbol(&unit, "external_file");
    assert_eq!(external.kind, SymbolKind::Module);
    container(&unit, ContainerKind::Module, "external_file");
}

#[test]
fn rust_impl_containers_carry_origin_and_wrap_members() {
    let unit = parse(
        Language::Rust,
        "lib.rs",
        r#"
struct User;
impl User { pub fn get(&self) -> u32 { 1 } pub const LIMIT: u8 = 3; }
impl Display for User { fn fmt(&self) {} }
impl<T> Repo<T> for User where T: Clone {}
"#,
    );
    let impls = containers(&unit, ContainerKind::Impl);
    assert_eq!(impls.len(), 3, "{impls:?}");

    let inherent = container(&unit, ContainerKind::Impl, "User");
    assert_eq!(inherent.origin, ContainerOrigin::Inherent);
    assert_eq!(inherent.name, "User");
    assert_eq!(inherent.signature_text, "impl User");

    let display = impls
        .iter()
        .find(|container| container.origin.trait_name() == Some("Display"))
        .expect("trait impl container");
    assert_eq!(display.name, "User");
    assert_eq!(display.display_name(), "Display for User");
    assert_eq!(display.signature_text, "impl Display for User");

    let repo = impls
        .iter()
        .find(|container| container.origin.trait_name() == Some("Repo"))
        .expect("generic trait impl container");
    assert_eq!(repo.name, "User");
    assert_eq!(
        repo.signature_text,
        "impl<T> Repo<T> for User where T: Clone"
    );
    assert!(repo.signature_tokens.len() > 4);

    let get = symbol(&unit, "User.get");
    assert_eq!(get.kind, SymbolKind::Method);
    assert_eq!(get.parent.as_deref(), Some("User"));
    assert_eq!(get.container.as_deref(), Some(inherent.id.as_str()));
    let limit = symbol(&unit, "User.LIMIT");
    assert_eq!(limit.kind, SymbolKind::Const);
    assert_eq!(limit.container.as_deref(), Some(inherent.id.as_str()));
    let fmt = symbol(&unit, "User.fmt");
    assert_eq!(fmt.container.as_deref(), Some(display.id.as_str()));
}

#[test]
fn rust_trait_container_and_generics_metadata() {
    let unit = parse(
        Language::Rust,
        "repo.rs",
        r#"
#[doc = "repo"]
pub trait Repo<T: Clone> {
    fn find(&self) -> T;
    const NAME: &'static str;
}
"#,
    );
    let repo = symbol(&unit, "Repo");
    assert_eq!(repo.kind, SymbolKind::Interface);
    assert_eq!(decorators(repo), &["#[doc = \"repo\"]".to_string()]);
    assert_eq!(generics(repo), &["T: Clone".to_string()]);
    let trait_container = container(&unit, ContainerKind::Trait, "Repo");
    assert!(
        trait_container.signature_text.is_empty(),
        "trait signature is owned by the Interface symbol"
    );
    let find = symbol(&unit, "Repo.find");
    assert_eq!(find.kind, SymbolKind::Method);
    assert_eq!(find.container.as_deref(), Some(trait_container.id.as_str()));
    let name = symbol(&unit, "Repo.NAME");
    assert_eq!(name.kind, SymbolKind::Const);
    assert_eq!(name.container.as_deref(), Some(trait_container.id.as_str()));
}

#[test]
fn rust_attributes_attach_and_macros_are_skipped() {
    let unit = parse(
        Language::Rust,
        "lib.rs",
        r#"
#[derive(Debug)]
#[cfg(test)]
struct A;
#[test]
fn t() {}
macro_rules! m { () => {}; }
#[inline]
pub fn g() {}
"#,
    );
    assert_eq!(
        decorators(symbol(&unit, "A")),
        &["#[derive(Debug)]".to_string(), "#[cfg(test)]".to_string()]
    );
    assert_eq!(decorators(symbol(&unit, "t")), &["#[test]".to_string()]);
    // The attribute before the macro must not leak onto `g`.
    assert_eq!(decorators(symbol(&unit, "g")), &["#[inline]".to_string()]);
    assert!(
        maybe_symbol(&unit, "m").is_none(),
        "macro_rules! is out of scope"
    );
}

#[test]
fn rust_generics_are_structured_metadata() {
    let unit = parse(
        Language::Rust,
        "lib.rs",
        r#"
pub fn f<T: Clone, 'a>(x: &'a T) -> T { x.clone() }
pub struct W<T>(T);
pub enum E<U> { A(U) }
pub trait Tr<V> {}
pub type Alias<T> = Vec<T>;
"#,
    );
    assert_eq!(
        generics(symbol(&unit, "f")),
        &["T: Clone".to_string(), "'a".to_string()]
    );
    assert_eq!(generics(symbol(&unit, "W")), &["T".to_string()]);
    assert_eq!(generics(symbol(&unit, "E")), &["U".to_string()]);
    assert_eq!(generics(symbol(&unit, "Tr")), &["V".to_string()]);
    assert_eq!(generics(symbol(&unit, "Alias")), &["T".to_string()]);
}

#[test]
fn rust_impl_origin_change_is_a_single_container_modify() {
    let old = parse(
        Language::Rust,
        "a.rs",
        "struct User;\nimpl User { fn get(&self) -> u32 { 1 } }\n",
    );
    let new = parse(
        Language::Rust,
        "a.rs",
        "struct User;\nimpl Display for User { fn get(&self) -> u32 { 1 } }\n",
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
    assert!(has_aspect(&change.attributes, "origin"));
    let origin = change.attributes.get("origin").expect("origin attribute");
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
fn rust_impl_generics_change_is_a_single_container_modify() {
    let old = parse(
        Language::Rust,
        "a.rs",
        "struct Alias<T>;\nimpl<T> Alias<T> { fn get(&self) -> u32 { 1 } }\n",
    );
    let new = parse(
        Language::Rust,
        "a.rs",
        "struct Alias<T>;\nimpl Alias<T> { fn get(&self) -> u32 { 1 } }\n",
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
    assert_eq!(change.name, "Alias");
    assert!(has_aspect(&change.attributes, "signature"));
    let signature = change
        .attributes
        .get("signature")
        .expect("signature attribute");
    assert_eq!(
        signature.get("before").and_then(|value| value.as_str()),
        Some("impl<T> Alias<T>")
    );
    assert_eq!(
        signature.get("after").and_then(|value| value.as_str()),
        Some("impl Alias<T>")
    );
}

#[test]
fn rust_impl_move_across_files_is_a_container_move() {
    let source = "impl User { fn get(&self) -> u32 { 1 } }\n";
    let old = parse(Language::Rust, "a.rs", source);
    let new = parse(Language::Rust, "b.rs", source);
    let result = diff_symbols_with_containers(
        &old.symbols,
        &new.symbols,
        &old.containers,
        &new.containers,
        &Options::default(),
        &MatchContext::default(),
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
fn rust_attribute_change_is_a_metadata_modify() {
    let old = parse(Language::Rust, "a.rs", "#[derive(Debug)]\nstruct User;\n");
    let new = parse(Language::Rust, "a.rs", "#[derive(Clone)]\nstruct User;\n");
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert!(has_aspect(&change.attributes, "metadata"));
    let metadata = change
        .attributes
        .get("metadata")
        .expect("metadata attribute");
    let decorators = metadata.get("decorators").expect("decorators diff");
    assert_eq!(
        decorators.get("before").unwrap(),
        &serde_json::json!(["#[derive(Debug)]"])
    );
    assert_eq!(
        decorators.get("after").unwrap(),
        &serde_json::json!(["#[derive(Clone)]"])
    );
}

#[test]
fn rust_module_rename_is_a_container_rename() {
    let old = parse(
        Language::Rust,
        "a.rs",
        "pub mod app {\n    pub fn run() {}\n}\n",
    );
    let new = parse(
        Language::Rust,
        "a.rs",
        "pub mod core {\n    pub fn run() {}\n}\n",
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
    assert_eq!(change.container_kind, ContainerKind::Module);
    assert_eq!(change.name, "core");
    assert_eq!(
        change.attributes.get("renamed_from"),
        Some(&serde_json::json!("app"))
    );
}

// ---------------------------------------------------------------------------
// C / C++
// ---------------------------------------------------------------------------

#[test]
fn c_file_scope_declarations_are_extracted() {
    let unit = parse(
        Language::C,
        "a.c",
        r#"
const int MAX = 10;
const int A = 1, B = 2;
static int counter = 0;
extern int external;
int global_var = 5;
int prototype(int);
#define MACRO 1
struct S { int id; };
[[nodiscard]] const int MARKED = 1;
"#,
    );
    let max = symbol(&unit, "MAX");
    assert_eq!(max.kind, SymbolKind::Const);
    assert!(max.is_public);
    assert_eq!(symbol(&unit, "A").kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "B").kind, SymbolKind::Const);

    let counter = symbol(&unit, "counter");
    assert_eq!(counter.kind, SymbolKind::Var);
    assert!(!counter.is_public, "static is internal linkage");
    let global_var = symbol(&unit, "global_var");
    assert_eq!(global_var.kind, SymbolKind::Var);
    assert!(global_var.is_public);

    assert!(
        maybe_symbol(&unit, "external").is_none(),
        "extern without initializer"
    );
    assert!(
        maybe_symbol(&unit, "prototype").is_none(),
        "prototypes stay unextracted"
    );
    assert_eq!(
        symbol(&unit, "MACRO").kind,
        SymbolKind::Macro,
        "preprocessor macros are declarations now"
    );

    let marked = symbol(&unit, "MARKED");
    assert_eq!(marked.kind, SymbolKind::Const);
    assert_eq!(decorators(marked), &["[[nodiscard]]".to_string()]);
}

#[test]
fn cpp_namespaces_build_containers_and_scope_declarations() {
    let unit = parse(
        Language::Cpp,
        "a.cpp",
        r#"
namespace app {
namespace db { const int LIMIT = 3; int open() { return 0; } }
inline namespace v1 { int y = 1; }
namespace nested::cxx17 { int z = 1; }
}
namespace { int anon = 0; }
"#,
    );
    let app = container(&unit, ContainerKind::Namespace, "app");
    let db = container(&unit, ContainerKind::Namespace, "app.db");
    assert_eq!(db.parent.as_deref(), Some(app.id.as_str()));
    let v1 = container(&unit, ContainerKind::Namespace, "app.v1");
    assert_eq!(v1.parent.as_deref(), Some(app.id.as_str()));
    let nested = container(&unit, ContainerKind::Namespace, "app.nested.cxx17");
    assert_eq!(nested.parent.as_deref(), Some(app.id.as_str()));
    assert_eq!(nested.name, "nested.cxx17");
    let anonymous = container(&unit, ContainerKind::Namespace, "(anonymous)");
    assert!(!anonymous.is_public);

    let app_module = symbol(&unit, "app");
    assert_eq!(app_module.kind, SymbolKind::Module);
    assert_eq!(app_module.container, None);
    let db_module = symbol(&unit, "app.db");
    assert_eq!(db_module.container.as_deref(), Some(app.id.as_str()));
    assert!(
        unit.symbols
            .iter()
            .all(|symbol| symbol.kind != SymbolKind::Module
                || !symbol.qualified_name.contains("anonymous")),
        "anonymous namespaces have no declaration symbol"
    );

    let limit = symbol(&unit, "app.db.LIMIT");
    assert_eq!(limit.kind, SymbolKind::Const);
    assert_eq!(limit.parent.as_deref(), Some("app.db"));
    assert_eq!(limit.container.as_deref(), Some(db.id.as_str()));
    let open = symbol(&unit, "app.db.open");
    assert_eq!(open.container.as_deref(), Some(db.id.as_str()));
    let y = symbol(&unit, "app.v1.y");
    assert_eq!(y.container.as_deref(), Some(v1.id.as_str()));
    let z = symbol(&unit, "app.nested.cxx17.z");
    assert_eq!(z.container.as_deref(), Some(nested.id.as_str()));
    let anon = symbol(&unit, "anon");
    assert_eq!(anon.parent, None);
    assert_eq!(anon.container.as_deref(), Some(anonymous.id.as_str()));
}

#[test]
fn cpp_namespace_rename_is_a_single_container_rename() {
    let old = parse(
        Language::Cpp,
        "a.cpp",
        "namespace app {\nint run() { return 0; }\n}\n",
    );
    let new = parse(
        Language::Cpp,
        "a.cpp",
        "namespace core {\nint run() { return 0; }\n}\n",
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
        Some(&serde_json::json!("app"))
    );
}

#[test]
fn cpp_namespace_move_between_files_is_a_container_move() {
    let source = "namespace app {\nint run() { return 0; }\n}\n";
    let old = parse(Language::Cpp, "a.cpp", source);
    let new = parse(Language::Cpp, "b.cpp", source);
    let result = diff_symbols_with_containers(
        &old.symbols,
        &new.symbols,
        &old.containers,
        &new.containers,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 0, "{:#?}", result.changes);
    assert_eq!(
        result.container_changes.len(),
        1,
        "{:#?}",
        result.container_changes
    );
    assert_eq!(result.container_changes[0].kind, ChangeType::Move);
    assert_eq!(
        result.container_changes[0].container_kind,
        ContainerKind::Namespace
    );
}

#[test]
fn cpp_nested_namespace_move_follows_the_renamed_parent() {
    let old = parse(
        Language::Cpp,
        "a.cpp",
        "namespace old_root {\nnamespace db {\nint open() { return 0; }\n}\n}\n",
    );
    let new = parse(
        Language::Cpp,
        "a.cpp",
        "namespace new_root {\nnamespace db {\nint open() { return 0; }\n}\n}\n",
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
    assert_eq!(change.name, "new_root");
    assert_eq!(
        change.attributes.get("renamed_from"),
        Some(&serde_json::json!("old_root"))
    );
}

#[test]
fn cpp_templates_fold_generics_and_attributes_into_metadata() {
    let unit = parse(
        Language::Cpp,
        "a.cpp",
        r#"
template <typename T, int N>
struct Box { T v; };
template <class U> void tf(U u) {}
template <typename T> using Alias = Box<T, 1>;
[[nodiscard]] const int MARK = 1;
alignas(16) int aligned = 2;
__attribute__((unused)) int attr_var = 3;
struct [[deprecated]] D {};
"#,
    );
    let box_symbol = symbol(&unit, "Box");
    assert_eq!(box_symbol.kind, SymbolKind::Struct);
    assert_eq!(
        generics(box_symbol),
        &["typename T".to_string(), "int N".to_string()]
    );
    let tf = symbol(&unit, "tf");
    assert_eq!(tf.kind, SymbolKind::Function);
    assert_eq!(generics(tf), &["class U".to_string()]);
    let alias = symbol(&unit, "Alias");
    assert_eq!(alias.kind, SymbolKind::TypeAlias);
    assert_eq!(generics(alias), &["typename T".to_string()]);

    let mark = symbol(&unit, "MARK");
    assert_eq!(mark.kind, SymbolKind::Const);
    assert_eq!(decorators(mark), &["[[nodiscard]]".to_string()]);
    let aligned = symbol(&unit, "aligned");
    assert_eq!(aligned.kind, SymbolKind::Var);
    assert_eq!(decorators(aligned), &["alignas(16)".to_string()]);
    let attr_var = symbol(&unit, "attr_var");
    assert_eq!(
        decorators(attr_var),
        &["__attribute__((unused))".to_string()]
    );
    let d = symbol(&unit, "D");
    assert_eq!(d.kind, SymbolKind::Struct);
    assert_eq!(decorators(d), &["[[deprecated]]".to_string()]);
}

#[test]
fn cpp_file_scope_variables_are_extracted() {
    let unit = parse(
        Language::Cpp,
        "a.cpp",
        r#"
constexpr int CMAX = 20;
int global_var = 2;
int uninitialized;
int prototype(int);
static int hidden = 3;
namespace app { int x = 1; }
"#,
    );
    assert_eq!(symbol(&unit, "CMAX").kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "global_var").kind, SymbolKind::Var);
    assert!(
        maybe_symbol(&unit, "uninitialized").is_none(),
        "noiseless declaration"
    );
    assert!(maybe_symbol(&unit, "prototype").is_none());
    assert!(!symbol(&unit, "hidden").is_public);
    let x = symbol(&unit, "app.x");
    assert_eq!(x.kind, SymbolKind::Var);
    assert_eq!(x.parent.as_deref(), Some("app"));
}

// ---------------------------------------------------------------------------
// Java
// ---------------------------------------------------------------------------

#[test]
fn java_annotations_generics_and_constants_are_extracted() {
    let unit = parse(
        Language::Java,
        "C.java",
        r#"
package com.example;
@Deprecated
public class C<T extends Comparable<T>> {
    public static final int MAX = 10;
    static final String NAME = "x";
    static int counter = 0;
    final int instanceFinal = 1;
    @SuppressWarnings("x")
    public <U> U m(U u) { return u; }
}
interface I { int CONST = 1; }
"#,
    );
    let package = symbol(&unit, "com.example");
    assert_eq!(package.kind, SymbolKind::Module);
    assert_eq!(package.parent, None);

    let class = symbol(&unit, "C");
    assert_eq!(class.kind, SymbolKind::Class);
    assert_eq!(decorators(class), &["@Deprecated".to_string()]);
    assert_eq!(generics(class), &["T extends Comparable<T>".to_string()]);

    let max = symbol(&unit, "C.MAX");
    assert_eq!(max.kind, SymbolKind::Const);
    assert!(max.is_public);
    assert_eq!(symbol(&unit, "C.NAME").kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "C.counter").kind, SymbolKind::Field);
    assert_eq!(symbol(&unit, "C.instanceFinal").kind, SymbolKind::Field);

    let method = symbol(&unit, "C.m");
    assert_eq!(method.kind, SymbolKind::Method);
    assert_eq!(
        decorators(method),
        &["@SuppressWarnings(\"x\")".to_string()]
    );
    assert_eq!(generics(method), &["U".to_string()]);

    let interface_constant = symbol(&unit, "I.CONST");
    assert_eq!(interface_constant.kind, SymbolKind::Const);
    assert!(interface_constant.is_public);
}

#[test]
fn java_annotation_change_is_a_metadata_modify() {
    let old = parse(Language::Java, "Api.java", "@Deprecated\nclass Api {}\n");
    let new = parse(
        Language::Java,
        "Api.java",
        "@SuppressWarnings(\"x\")\nclass Api {}\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert!(has_aspect(&change.attributes, "metadata"));
    let metadata = change
        .attributes
        .get("metadata")
        .expect("metadata attribute");
    let decorators = metadata.get("decorators").expect("decorators diff");
    assert_eq!(
        decorators.get("before").unwrap(),
        &serde_json::json!(["@Deprecated"])
    );
    assert_eq!(
        decorators.get("after").unwrap(),
        &serde_json::json!(["@SuppressWarnings(\"x\")"])
    );
}

// ---------------------------------------------------------------------------
// C#
// ---------------------------------------------------------------------------

#[test]
fn csharp_namespaces_attributes_generics_and_constants_are_extracted() {
    let unit = parse(
        Language::CSharp,
        "A.cs",
        r#"
namespace Block.Ns {
    [Serializable]
    public class C<T, U> where T : class {
        public const int Max = 10;
        public static int Counter = 0;
        [Obsolete("x")]
        public void M() {}
    }
}
namespace FileScoped.Ns;
class B {}
"#,
    );
    let block = container(&unit, ContainerKind::Namespace, "Block.Ns");
    let file_scoped = container(&unit, ContainerKind::Namespace, "FileScoped.Ns");
    assert_eq!(block.parent, None);
    assert_eq!(file_scoped.parent, None);
    assert_eq!(symbol(&unit, "Block.Ns").kind, SymbolKind::Module);
    assert_eq!(symbol(&unit, "FileScoped.Ns").kind, SymbolKind::Module);

    let class = symbol(&unit, "Block.Ns.C");
    assert_eq!(class.kind, SymbolKind::Class);
    assert_eq!(class.container.as_deref(), Some(block.id.as_str()));
    assert_eq!(decorators(class), &["[Serializable]".to_string()]);
    assert_eq!(generics(class), &["T".to_string(), "U".to_string()]);
    let max = symbol(&unit, "Block.Ns.C.Max");
    assert_eq!(max.kind, SymbolKind::Const);
    assert_eq!(max.container.as_deref(), Some(block.id.as_str()));
    assert_eq!(symbol(&unit, "Block.Ns.C.Counter").kind, SymbolKind::Field);
    let method = symbol(&unit, "Block.Ns.C.M");
    assert_eq!(decorators(method), &["[Obsolete(\"x\")]".to_string()]);

    let b = symbol(&unit, "FileScoped.Ns.B");
    assert_eq!(b.parent.as_deref(), Some("FileScoped.Ns"));
    assert_eq!(b.container.as_deref(), Some(file_scoped.id.as_str()));
}

// ---------------------------------------------------------------------------
// Swift
// ---------------------------------------------------------------------------

#[test]
fn swift_extensions_top_level_bindings_and_attributes_are_extracted() {
    let unit = parse(
        Language::Swift,
        "A.swift",
        r#"
let MAX = 10
var global = 0
public let PUB = 20
@objc
public class C<T> {
    @IBOutlet var x: Int!
}
extension C where T: Equatable { func ext() {} }
"#,
    );
    let max = symbol(&unit, "MAX");
    assert_eq!(max.kind, SymbolKind::Const);
    assert!(!max.is_public);
    assert_eq!(symbol(&unit, "global").kind, SymbolKind::Var);
    let pub_binding = symbol(&unit, "PUB");
    assert_eq!(pub_binding.kind, SymbolKind::Const);
    assert!(pub_binding.is_public);

    let class = symbol(&unit, "C");
    assert_eq!(class.kind, SymbolKind::Class);
    assert_eq!(decorators(class), &["@objc".to_string()]);
    assert_eq!(generics(class), &["T".to_string()]);
    let field = symbol(&unit, "C.x");
    assert_eq!(
        field.kind,
        SymbolKind::Field,
        "class-level properties stay fields"
    );
    assert_eq!(decorators(field), &["@IBOutlet".to_string()]);

    let extension = container(&unit, ContainerKind::Extension, "C");
    assert_eq!(extension.name, "C");
    assert_eq!(extension.signature_text, "extension C where T: Equatable");
    assert!(extension.signature_tokens.len() > 4);
    let ext_method = symbol(&unit, "C.ext");
    assert_eq!(ext_method.kind, SymbolKind::Method);
    assert_eq!(ext_method.container.as_deref(), Some(extension.id.as_str()));
}

// ---------------------------------------------------------------------------
// PHP
// ---------------------------------------------------------------------------

#[test]
fn php_namespaces_constants_properties_and_attributes_are_extracted() {
    let unit = parse(
        Language::Php,
        "a.php",
        r#"<?php
namespace App\Models;
const MAX = 10;
function helper(): int { return 1; }
namespace Other {
    #[Attribute]
    class C {
        const A = 1, B = 2;
        public int $a, $b;
        #[Inject]
        public function m(): void {}
    }
}
"#,
    );
    let models = container(&unit, ContainerKind::Namespace, "App.Models");
    let other = container(&unit, ContainerKind::Namespace, "Other");
    assert_eq!(models.parent, None);
    assert_eq!(other.parent, None, "a following PHP namespace is absolute");
    assert_eq!(symbol(&unit, "App.Models").kind, SymbolKind::Module);
    assert_eq!(symbol(&unit, "Other").kind, SymbolKind::Module);

    let max = symbol(&unit, "App.Models.MAX");
    assert_eq!(max.kind, SymbolKind::Const);
    assert_eq!(max.container.as_deref(), Some(models.id.as_str()));
    assert_eq!(
        symbol(&unit, "App.Models.helper").parent.as_deref(),
        Some("App.Models"),
        "semicolon namespace scopes following siblings"
    );

    let class = symbol(&unit, "Other.C");
    assert_eq!(class.kind, SymbolKind::Class);
    assert_eq!(class.container.as_deref(), Some(other.id.as_str()));
    assert_eq!(decorators(class), &["#[Attribute]".to_string()]);

    let a = symbol(&unit, "Other.C.A");
    assert_eq!(a.kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "Other.C.B").kind, SymbolKind::Const);

    // Every property element is emitted, with its type in the signature.
    let first = symbol(&unit, "Other.C.a");
    assert_eq!(first.kind, SymbolKind::Field);
    assert!(first.signature_text.contains("int"));
    assert_eq!(symbol(&unit, "Other.C.b").kind, SymbolKind::Field);

    let method = symbol(&unit, "Other.C.m");
    assert_eq!(method.kind, SymbolKind::Method);
    assert_eq!(decorators(method), &["#[Inject]".to_string()]);
}

// ---------------------------------------------------------------------------
// Ruby
// ---------------------------------------------------------------------------

#[test]
fn ruby_constants_globals_modules_and_accessors_are_extracted() {
    let unit = parse(
        Language::Ruby,
        "a.rb",
        r#"
MAX = 10
NAME, AGE = "a", 1
$global = 1
module M
  module N
    X = 1
  end
  class C
    CONST = 3
    attr_reader :name
    attr_accessor :size
    private
    def secret; end
    public
    def m; end
  end
end
"#,
    );
    assert_eq!(symbol(&unit, "MAX").kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "NAME").kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "AGE").kind, SymbolKind::Const);
    let global = symbol(&unit, "global");
    assert_eq!(global.kind, SymbolKind::Var);

    let module_m = symbol(&unit, "M");
    assert_eq!(module_m.kind, SymbolKind::Module);
    let m_container = container(&unit, ContainerKind::Module, "M");
    assert_eq!(module_m.container, None);
    let n_container = container(&unit, ContainerKind::Module, "M.N");
    assert_eq!(n_container.parent.as_deref(), Some(m_container.id.as_str()));
    let n = symbol(&unit, "M.N");
    assert_eq!(n.container.as_deref(), Some(m_container.id.as_str()));

    let x = symbol(&unit, "M.N.X");
    assert_eq!(x.kind, SymbolKind::Const);
    assert_eq!(x.parent.as_deref(), Some("M.N"));
    assert_eq!(x.container.as_deref(), Some(n_container.id.as_str()));

    let class = symbol(&unit, "M.C");
    assert_eq!(class.kind, SymbolKind::Class);
    assert_eq!(class.container.as_deref(), Some(m_container.id.as_str()));
    let constant = symbol(&unit, "M.C.CONST");
    assert_eq!(constant.kind, SymbolKind::Const);
    assert_eq!(constant.parent.as_deref(), Some("M.C"));

    let name = symbol(&unit, "M.C.name");
    assert_eq!(name.kind, SymbolKind::Field);
    assert!(name.is_public);
    assert_eq!(name.signature_text, "attr_reader :name");
    let size = symbol(&unit, "M.C.size");
    assert_eq!(size.kind, SymbolKind::Field);
    assert_eq!(size.signature_text, "attr_accessor :size");

    assert!(!symbol(&unit, "M.C.secret").is_public, "private section");
    assert!(symbol(&unit, "M.C.m").is_public, "public section");
}

// ---------------------------------------------------------------------------
// Bash
// ---------------------------------------------------------------------------

#[test]
fn bash_globals_readonly_and_export_are_extracted() {
    let unit = parse(
        Language::Bash,
        "a.sh",
        r#"#!/usr/bin/env bash
readonly MAX=10
declare -r NAME="x"
declare -i count=0
export GLOBAL=1
LOCAL_VAR=2
readonly RO
arr=(1 2 3)
f() { local x=1; }
"#,
    );
    let max = symbol(&unit, "MAX");
    assert_eq!(max.kind, SymbolKind::Const);
    assert!(max.is_public);
    assert_eq!(symbol(&unit, "NAME").kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "count").kind, SymbolKind::Var);
    assert_eq!(symbol(&unit, "GLOBAL").kind, SymbolKind::Var);
    assert_eq!(symbol(&unit, "LOCAL_VAR").kind, SymbolKind::Var);
    assert_eq!(symbol(&unit, "RO").kind, SymbolKind::Const);
    assert_eq!(symbol(&unit, "arr").kind, SymbolKind::Var);
    assert_eq!(symbol(&unit, "f").kind, SymbolKind::Function);
    assert!(
        maybe_symbol(&unit, "x").is_none(),
        "locals inside bodies are not globals"
    );
}

// ---------------------------------------------------------------------------
// Zig
// ---------------------------------------------------------------------------

#[test]
fn zig_global_constancs_are_extracted_but_type_containers_stay_types() {
    let unit = parse(
        Language::Zig,
        "a.zig",
        r#"
const MAX: u32 = 10;
pub const PUB: u32 = 20;
var global: u32 = 0;
pub var counter: u32 = 0;
const Color = enum { red, green };
const Point = struct { x: u32, pub fn new() Point { return .{ .x = 0 }; } };
"#,
    );
    let max = symbol(&unit, "MAX");
    assert_eq!(max.kind, SymbolKind::Const);
    assert!(!max.is_public);
    assert_eq!(
        max.body_tokens
            .iter()
            .map(|token| token.text.as_ref())
            .collect::<Vec<_>>(),
        vec!["10"]
    );
    let pub_const = symbol(&unit, "PUB");
    assert_eq!(pub_const.kind, SymbolKind::Const);
    assert!(pub_const.is_public);
    assert_eq!(symbol(&unit, "global").kind, SymbolKind::Var);
    let counter = symbol(&unit, "counter");
    assert_eq!(counter.kind, SymbolKind::Var);
    assert!(counter.is_public);

    assert_eq!(symbol(&unit, "Color").kind, SymbolKind::Enum);
    assert_eq!(symbol(&unit, "Point").kind, SymbolKind::Struct);
    assert!(maybe_symbol(&unit, "Point").is_some());
    assert!(
        !unit
            .symbols
            .iter()
            .any(|symbol| symbol.kind == SymbolKind::Const && symbol.name == "Point"),
        "container declarations stay type symbols"
    );
    assert_eq!(symbol(&unit, "Point.x").kind, SymbolKind::Field);
    assert_eq!(symbol(&unit, "Point.new").kind, SymbolKind::Method);
}

#[test]
fn java_module_declaration_is_a_module_symbol() {
    let unit = parse(
        Language::Java,
        "module-info.java",
        "module com.example {\n    requires java.base;\n    exports com.example.api;\n}\n",
    );
    let module = symbol(&unit, "com.example");
    assert_eq!(module.kind, SymbolKind::Module);
    assert_eq!(module.container, None);
}

#[test]
fn cpp_preprocessor_guards_do_not_hide_declarations() {
    let unit = parse(
        Language::Cpp,
        "a.cpp",
        "#ifdef FEATURE\nconst int CONFIG = 1;\n#endif\nint after = 3;\n",
    );
    let config = symbol(&unit, "CONFIG");
    assert_eq!(config.kind, SymbolKind::Const);
    let after = symbol(&unit, "after");
    assert_eq!(after.kind, SymbolKind::Var);
}

#[test]
fn rust_impl_lifetime_and_bound_changes_are_container_modifies() {
    // Corpus-like cases: the target type is unchanged but the impl header
    // (lifetimes / trait bounds) changed. That is one container signature
    // modify, not a move of every member.
    let old = parse(
        Language::Rust,
        "a.rs",
        "struct Alias<T>(T);\nimpl<'src, T> Keyed<'src> for Alias<'src, T> { fn key(&self) {} }\n",
    );
    let new = parse(
        Language::Rust,
        "a.rs",
        "struct Alias<T>(T);\nimpl<T> Keyed<T> for Alias<T> { fn key(&self) {} }\n",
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
    assert_eq!(change.name, "Alias");
    assert!(has_aspect(&change.attributes, "signature"));
}

#[test]
fn csharp_namespace_rename_is_a_container_rename() {
    let old = parse(
        Language::CSharp,
        "A.cs",
        "namespace App {\n    class C {}\n}\n",
    );
    let new = parse(
        Language::CSharp,
        "A.cs",
        "namespace Core {\n    class C {}\n}\n",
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
    assert_eq!(change.name, "Core");
}

#[test]
fn php_namespace_rename_is_a_container_rename() {
    let old = parse(
        Language::Php,
        "a.php",
        "<?php\nnamespace App\\Models { class C {} }\n",
    );
    let new = parse(
        Language::Php,
        "a.php",
        "<?php\nnamespace App\\Core { class C {} }\n",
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
    assert_eq!(change.name, "App.Core");
}

#[test]
fn swift_extension_move_between_files_is_a_container_move() {
    let source = "extension C { func ext() {} }\n";
    let old = parse(Language::Swift, "a.swift", source);
    let new = parse(Language::Swift, "b.swift", source);
    let result = diff_symbols_with_containers(
        &old.symbols,
        &new.symbols,
        &old.containers,
        &new.containers,
        &Options::default(),
        &MatchContext::default(),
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
    assert_eq!(change.container_kind, ContainerKind::Extension);
}

// ---------------------------------------------------------------------------
// C/C++ declarations that used to be skipped
// ---------------------------------------------------------------------------

#[test]
fn cpp_inline_constructor_and_static_member_are_extracted() {
    let unit = parse(
        Language::Cpp,
        "user.cpp",
        r#"
class User {
public:
    User();
    User(int id);
    int get() const;
    static int count;
};
"#,
    );
    assert_eq!(symbol(&unit, "User").kind, SymbolKind::Class);
    let constructors: Vec<&Symbol> = unit
        .symbols
        .iter()
        .filter(|symbol| symbol.kind == SymbolKind::Method && symbol.name == "User")
        .collect();
    assert_eq!(constructors.len(), 2, "{:?}", unit.symbols);
    assert_eq!(
        maybe_symbol(&unit, "User.get").map(|symbol| symbol.kind),
        Some(SymbolKind::Method)
    );
    let static_member = symbol(&unit, "User.count");
    assert_eq!(static_member.kind, SymbolKind::Field);
}

#[test]
fn c_and_cpp_typedef_aliases_are_extracted() {
    let c = parse(
        Language::C,
        "types.c",
        r#"
typedef unsigned long Id;
typedef struct Point { int x; int y; } Point;
"#,
    );
    assert_eq!(symbol(&c, "Id").kind, SymbolKind::TypeAlias);
    assert_eq!(symbol(&c, "Point").kind, SymbolKind::TypeAlias);
    // The tagged struct inside the typedef is still extracted.
    assert_eq!(symbol(&c, "Point").kind, SymbolKind::TypeAlias);
    assert!(c
        .symbols
        .iter()
        .any(|symbol| symbol.kind == SymbolKind::Struct && symbol.name == "Point"));

    let cpp = parse(
        Language::Cpp,
        "types.cpp",
        "typedef unsigned long Id;\nusing Count = int;\n",
    );
    assert_eq!(symbol(&cpp, "Id").kind, SymbolKind::TypeAlias);
    assert_eq!(symbol(&cpp, "Count").kind, SymbolKind::TypeAlias);
}

#[test]
fn csharp_preprocessor_conditionals_do_not_hide_declarations() {
    let unit = parse(
        Language::CSharp,
        "Conditional.cs",
        r#"
#if FEATURE
namespace Sample
{
    public class Visible
    {
        public const int Max = 3;
        public void Run() { }
    }
}
#endif
"#,
    );
    assert!(
        maybe_symbol(&unit, "Sample.Visible").is_some(),
        "{:?}",
        unit.symbols
    );
    let method = unit
        .symbols
        .iter()
        .find(|symbol| symbol.kind == SymbolKind::Method && symbol.name == "Run");
    assert!(method.is_some(), "{:?}", unit.symbols);
    let constant = unit
        .symbols
        .iter()
        .find(|symbol| symbol.kind == SymbolKind::Const && symbol.name == "Max");
    assert!(constant.is_some(), "{:?}", unit.symbols);
    assert!(containers(&unit, ContainerKind::Namespace)
        .iter()
        .any(|container| container.qualified_name == "Sample"));
}

// ---------------------------------------------------------------------------
// C/C++ macros, typedefs, preprocessor branches
// ---------------------------------------------------------------------------

#[test]
fn c_macros_are_extracted_with_signature_and_body() {
    let unit = parse(
        Language::C,
        "a.h",
        "#define MAX 10\n#define SQUARE(x) ((x) * (x))\n#define FLAG\n",
    );
    let max = symbol(&unit, "MAX");
    assert_eq!(max.kind, SymbolKind::Macro);
    assert_eq!(max.signature_text, "#define MAX");
    let square = symbol(&unit, "SQUARE");
    assert_eq!(square.kind, SymbolKind::Macro);
    assert_eq!(square.signature_text, "#define SQUARE(x)");
    assert!(maybe_symbol(&unit, "FLAG").is_some());
}

#[test]
fn c_multiple_typedef_declarators_and_function_pointers_are_extracted() {
    let unit = parse(
        Language::C,
        "a.h",
        "typedef int A, *B;\ntypedef void (*callback_t)(int);\ntypedef int matrix_t[3][4];\n",
    );
    let a = symbol(&unit, "A");
    assert_eq!(a.kind, SymbolKind::TypeAlias);
    let b = symbol(&unit, "B");
    assert_eq!(b.kind, SymbolKind::TypeAlias);
    assert!(b.signature_text.contains('*'));
    let callback = symbol(&unit, "callback_t");
    assert_eq!(callback.kind, SymbolKind::TypeAlias);
    assert!(callback.signature_text.contains("(*callback_t)"));
    let matrix = symbol(&unit, "matrix_t");
    assert!(matrix.signature_text.contains("[3][4]"));
}

#[test]
fn c_function_pointer_variables_are_extracted() {
    let unit = parse(
        Language::C,
        "a.c",
        "void (*handler)(int) = 0;\nint (*handlers[2])(int) = { 0, 0 };\n",
    );
    assert_eq!(symbol(&unit, "handler").kind, SymbolKind::Var);
    assert_eq!(symbol(&unit, "handlers").kind, SymbolKind::Var);
}

#[test]
fn c_preprocessor_branches_keep_both_definitions_and_their_conditions() {
    let unit = parse(
        Language::C,
        "a.c",
        "#ifdef FEATURE\nint value(void) { return 1; }\n#else\nint value(void) { return 2; }\n#endif\n",
    );
    let values: Vec<&Symbol> = unit
        .symbols
        .iter()
        .filter(|symbol| symbol.name == "value")
        .collect();
    assert_eq!(values.len(), 2, "{:?}", values);
    assert_eq!(values[0].branch.as_deref(), Some("#ifdef FEATURE"));
    assert_eq!(values[1].branch.as_deref(), Some("#ifdef FEATURE > #else"));
}

#[test]
fn cpp_macros_and_branches_are_extracted() {
    let unit = parse(
        Language::Cpp,
        "a.hpp",
        "#define API(x) x\n#ifdef USE_A\nint pick() { return 1; }\n#else\nint pick() { return 2; }\n#endif\n",
    );
    assert_eq!(symbol(&unit, "API").kind, SymbolKind::Macro);
    let picks: Vec<&Symbol> = unit
        .symbols
        .iter()
        .filter(|symbol| symbol.name == "pick")
        .collect();
    assert_eq!(picks.len(), 2);
    assert!(picks.iter().all(|symbol| symbol.branch.is_some()));
}

#[test]
fn swift_macros_are_extracted_and_modified() {
    let old = parse(
        Language::Swift,
        "A.swift",
        "@freestanding(expression)\npublic macro stringify<T>(_ value: T) -> (T, String) = #externalMacro(module: \"M\", type: \"S\")\n",
    );
    let new = parse(
        Language::Swift,
        "A.swift",
        "@freestanding(expression)\npublic macro stringify<T>(_ value: T) -> (T, String) = #externalMacro(module: \"N\", type: \"S\")\n",
    );
    assert_eq!(symbol(&old, "stringify").kind, SymbolKind::Macro);
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Modify);
    assert_eq!(result.changes[0].name, "stringify");
}
