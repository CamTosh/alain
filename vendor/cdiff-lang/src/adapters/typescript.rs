use std::collections::HashMap;

use cdiff_core::model::{
    Container, ContainerKind, ContainerOrigin, FileUnit, Language, ParseQuality, Symbol,
    SymbolKind, SymbolMetadata, Token,
};
use rayon::prelude::*;
use tree_sitter::{Node, Parser};

use crate::common::{
    collect_tokens, collect_tokens_with_local_hook, field_text, generic_params, insert_bindings,
    make_container, make_symbol, metadata_texts, node_text, range, SymbolParts, TokenOptions,
};
use crate::{Capabilities, LanguageAdapter, Support};

const CLASS_BODY_SKIP: &[&str] = &[
    "method_definition",
    "abstract_method_signature",
    "method_signature",
    "class_declaration",
    "class",
    "public_field_definition",
    "property_signature",
    "field_definition",
    "decorator",
];

/// Decorators are structured metadata (`SymbolMetadata::decorators`), so they
/// must not also appear in the tokens that feed the body/signature hashes.
const FIELD_TOKEN_SKIP: &[&str] = &["decorator"];

/// Where a declaration sits: its qualified parent name, the nearest container,
/// and whether the enclosing namespace chain is exported.
#[derive(Clone, Debug, Default)]
struct Scope {
    parent: Option<String>,
    container: Option<String>,
    scope_public: bool,
    in_namespace: bool,
}

impl Scope {
    fn root() -> Self {
        Self {
            scope_public: true,
            ..Self::default()
        }
    }

    fn namespace_child(parent: String, container: String, scope_public: bool) -> Self {
        Self {
            parent: Some(parent),
            container: Some(container),
            scope_public,
            in_namespace: true,
        }
    }
}

#[derive(Default)]
struct Extraction {
    symbols: Vec<Symbol>,
    containers: Vec<Container>,
}

pub fn parse(path: &str, source: &str, tsx: bool) -> FileUnit {
    let (language, grammar) = if tsx {
        (Language::Tsx, tree_sitter_typescript::LANGUAGE_TSX.into())
    } else {
        (
            Language::TypeScript,
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        )
    };
    parse_with_language(path, source, grammar, language)
}

pub fn parse_javascript(path: &str, source: &str) -> FileUnit {
    parse_with_language(
        path,
        source,
        tree_sitter_javascript::LANGUAGE.into(),
        Language::JavaScript,
    )
}

fn parse_with_language(
    path: &str,
    source: &str,
    grammar: tree_sitter::Language,
    language: Language,
) -> FileUnit {
    let mut parser = Parser::new();
    parser
        .set_language(&grammar)
        .expect("failed to load JavaScript/TypeScript grammar");
    // tree-sitter-typescript 0.23 does not know two valid TypeScript-only
    // constructs. Neither declares a symbol, so blank them byte-for-byte before
    // parsing; extraction still reads the original source through the tree's
    // (unchanged) byte offsets.
    let parse_source = if language == Language::JavaScript {
        source.to_string()
    } else {
        parseable_typescript(source)
    };
    let tree = parser
        .parse(&parse_source, None)
        .expect("tree-sitter returned no tree");
    let root = tree.root_node();
    let mut cursor = root.walk();
    let top_level: Vec<Node<'_>> = root.children(&mut cursor).collect();
    let mut extraction = if top_level.len() >= 16 {
        top_level
            .par_iter()
            .map(|child| {
                let mut out = Extraction::default();
                walk_top_level(
                    *child,
                    source,
                    path,
                    &Scope::root(),
                    false,
                    None,
                    &[],
                    &mut out,
                );
                out
            })
            .collect::<Vec<Extraction>>()
            .into_iter()
            .fold(Extraction::default(), |mut out, part| {
                out.symbols.extend(part.symbols);
                out.containers.extend(part.containers);
                out
            })
    } else {
        let mut out = Extraction::default();
        for child in top_level {
            walk_top_level(
                child,
                source,
                path,
                &Scope::root(),
                false,
                None,
                &[],
                &mut out,
            );
        }
        out
    };

    let parse_quality = if root.has_error() {
        ParseQuality::Degraded
    } else {
        ParseQuality::Ok
    };
    let mut warnings = Vec::new();
    if parse_quality == ParseQuality::Degraded {
        if let Some((line, column)) = crate::common::first_syntax_error(root) {
            warnings.push(format!("{path}: syntax error at line {line}:{column}"));
        }
        for symbol in &mut extraction.symbols {
            symbol.parse_quality = ParseQuality::Degraded;
        }
    }
    let mut symbols = extraction.symbols;
    let mut containers = extraction.containers;
    crate::common::dedupe_symbols(&mut symbols);
    crate::common::dedupe_containers(&mut containers);
    FileUnit::with_containers(
        path,
        language,
        source,
        symbols,
        containers,
        parse_quality,
        warnings,
    )
}

#[allow(clippy::too_many_arguments)]
fn walk_top_level(
    node: Node<'_>,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    parent_container: Option<&Container>,
    decorators: &[Node<'_>],
    out: &mut Extraction,
) {
    match node.kind() {
        "export_statement" => {
            // `@dec export class` puts the decorator on the export wrapper;
            // `export @dec class` puts it on the class node itself.
            let wrapper_decorators = decorator_children(node);
            if let Some(declaration) = node.child_by_field_name("declaration") {
                walk_top_level(
                    declaration,
                    source,
                    file,
                    scope,
                    true,
                    parent_container,
                    &wrapper_decorators,
                    out,
                );
            }
        }
        "ambient_declaration" => {
            // `declare` wraps the real declaration in an unfielded child.
            for child in named_children(node) {
                if child.kind() == "decorator" {
                    continue;
                }
                walk_top_level(
                    child,
                    source,
                    file,
                    scope,
                    exported,
                    parent_container,
                    decorators,
                    out,
                );
            }
        }
        "expression_statement" => {
            // A `namespace N {}` at statement position is wrapped in an
            // expression statement; `export namespace N {}` is not.
            for child in named_children(node) {
                if matches!(child.kind(), "internal_module" | "module") {
                    walk_top_level(
                        child,
                        source,
                        file,
                        scope,
                        exported,
                        parent_container,
                        decorators,
                        out,
                    );
                }
            }
        }
        "internal_module" | "module" => {
            extract_module(node, source, file, scope, exported, parent_container, out);
        }
        "function_declaration" | "generator_function_declaration" => {
            extract_function(node, source, file, scope, exported, decorators, out);
        }
        "class_declaration" | "abstract_class_declaration" => {
            extract_class(node, source, file, scope, exported, decorators, out);
        }
        "interface_declaration" => {
            extract_interface(node, source, file, scope, exported, out);
        }
        "type_alias_declaration" => {
            extract_type_alias(node, source, file, scope, exported, out);
        }
        "enum_declaration" => {
            extract_enum(node, source, file, scope, exported, out);
        }
        "lexical_declaration" | "variable_declaration" => {
            extract_variables(node, source, file, scope, exported, out);
        }
        _ => {}
    }
}

/// `const`/`let`/`var` declarations. A declarator initialized with an arrow,
/// function or generator expression keeps its pre-existing `Function` symbol;
/// every other declarator becomes a `Const` (const) or `Var` (let/var) symbol.
fn extract_variables(
    node: Node<'_>,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    out: &mut Extraction,
) {
    let kind_token = node.child_by_field_name("kind");
    let is_const = kind_token
        .map(|token| node_text(token, source) == "const")
        .unwrap_or(false);
    let keyword: &'static str = if node.kind() == "variable_declaration" {
        "var"
    } else if is_const {
        "const"
    } else {
        "let"
    };
    for declarator in named_children(node) {
        if declarator.kind() != "variable_declarator" {
            continue;
        }
        if let Some(value) = declarator.child_by_field_name("value") {
            if matches!(
                value.kind(),
                "arrow_function" | "function_expression" | "generator_function"
            ) {
                extract_variable_function(declarator, value, source, file, scope, exported, out);
                continue;
            }
        }
        extract_constant(
            declarator, keyword, is_const, source, file, scope, exported, out,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_variable_function(
    declarator: Node<'_>,
    value: Node<'_>,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    out: &mut Extraction,
) {
    let Some(name) = plain_name(declarator, source) else {
        return;
    };
    let qualified_name = qualify(scope.parent.as_deref(), &name);
    let signature_tokens = signature_tokens(value, source);
    let body_tokens = value
        .child_by_field_name("body")
        .map(|body| body_tokens_with_locals(value, body, source))
        .unwrap_or_default();
    let signature_text = function_signature_text(&name, value, source);
    out.symbols.push(make_symbol(SymbolParts {
        kind: SymbolKind::Function,
        name: name.clone(),
        qualified_name,
        parent: scope.parent.clone(),
        file: file.to_string(),
        range: range(declarator),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: symbol_public(&name, scope, exported),
        metadata: declaration_metadata(value, &[], source),
        container: scope.container.clone(),
    }));
}

#[allow(clippy::too_many_arguments)]
fn extract_constant(
    declarator: Node<'_>,
    keyword: &'static str,
    is_const: bool,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    out: &mut Extraction,
) {
    let Some(name) = plain_name(declarator, source) else {
        // Destructuring (`const { a } = ...`) declares bindings, not one named
        // public declaration.
        return;
    };
    let qualified_name = qualify(scope.parent.as_deref(), &name);
    let type_node = declarator.child_by_field_name("type");
    let type_text = type_node
        .map(|node| node_text(node, source))
        .unwrap_or_default();
    let mut signature_tokens = vec![Token::new(keyword, keyword, false)];
    if let Some(type_node) = type_node {
        signature_tokens.extend(collect_tokens(type_node, source, &TokenOptions::NONE));
    }
    let mut decorators = Vec::new();
    let body_tokens = match declarator.child_by_field_name("value") {
        Some(value) if value.kind() == "class" => {
            // A decorated class expression has no declaration symbol of its
            // own: its decorators are metadata of the constant binding.
            decorators = decorator_children(value);
            value_tokens_without_decorators(value, source)
        }
        Some(value) => collect_tokens(value, source, &TokenOptions::NONE),
        None => {
            // A declaration without an initializer still needs a stable,
            // abstract body fingerprint that survives a rename.
            let mut tokens = signature_tokens.clone();
            while tokens.len() < 6 {
                tokens.push(Token::new("abstract", "abstract", false));
            }
            tokens
        }
    };
    out.symbols.push(make_symbol(SymbolParts {
        kind: if is_const {
            SymbolKind::Const
        } else {
            SymbolKind::Var
        },
        name: name.clone(),
        qualified_name,
        parent: scope.parent.clone(),
        file: file.to_string(),
        range: range(declarator),
        signature_text: format!("{keyword} {name}{type_text}"),
        signature_tokens,
        body_tokens,
        is_public: symbol_public(&name, scope, exported),
        metadata: SymbolMetadata {
            decorators: metadata_texts(&decorators, source),
            generics: Vec::new(),
        },
        container: scope.container.clone(),
    }));
}

/// Tokens of an expression minus its own top-level decorators (used for class
/// expressions, whose decorators become metadata of the binding).
fn value_tokens_without_decorators(value: Node<'_>, source: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    for child in all_children(value) {
        if child.kind() == "decorator" {
            continue;
        }
        tokens.extend(collect_tokens(child, source, &TokenOptions::NONE));
    }
    tokens
}

/// A `namespace`/`module` declaration is both a `Module` symbol and a
/// `Namespace` container. The symbol is suppressed by the matcher when the
/// container exists (the container layer owns the change); the container lets
/// renames/moves collapse the declarations inside it.
fn extract_module(
    node: Node<'_>,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    parent_container: Option<&Container>,
    out: &mut Extraction,
) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let name = module_name(name_node, source);
    if name.is_empty() {
        return;
    }
    let qualified_name = qualify(scope.parent.as_deref(), &name);
    let is_public = exported && scope.scope_public;
    let keyword = if node.kind() == "internal_module" {
        "namespace"
    } else {
        "module"
    };
    let body_tokens = node
        .child_by_field_name("body")
        .map(|body| module_body_tokens(body, source))
        .unwrap_or_default();
    out.symbols.push(make_symbol(SymbolParts {
        kind: SymbolKind::Module,
        name: name.clone(),
        qualified_name: qualified_name.clone(),
        parent: scope.parent.clone(),
        file: file.to_string(),
        range: range(node),
        signature_text: format!("{keyword} {name}"),
        signature_tokens: Vec::new(),
        body_tokens,
        is_public,
        metadata: SymbolMetadata::default(),
        container: scope.container.clone(),
    }));

    let container = make_container(
        ContainerKind::Namespace,
        name,
        ContainerOrigin::Unspecified,
        parent_container,
        file,
        range(node),
        is_public,
    );
    let container_id = container.id.clone();
    if let Some(body) = node.child_by_field_name("body") {
        let child_scope = Scope::namespace_child(qualified_name, container_id, is_public);
        for child in named_children(body) {
            walk_top_level(
                child,
                source,
                file,
                &child_scope,
                false,
                Some(&container),
                &[],
                out,
            );
        }
    }
    out.containers.push(container);
}

/// Body tokens of a namespace: braces and statements that are not themselves
/// extracted declarations, so child renames do not alter the module's body hash.
fn module_body_tokens(body: Node<'_>, source: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    for child in all_children(body) {
        if classifies_statement(child) {
            continue;
        }
        tokens.extend(collect_tokens(child, source, &TokenOptions::NONE));
    }
    tokens
}

/// Whether walking this statement produces its own symbol (or container).
fn classifies_statement(node: Node<'_>) -> bool {
    match node.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "class_declaration"
        | "abstract_class_declaration"
        | "interface_declaration"
        | "type_alias_declaration"
        | "enum_declaration"
        | "lexical_declaration"
        | "variable_declaration"
        | "internal_module"
        | "module"
        | "ambient_declaration" => true,
        "export_statement" => node
            .child_by_field_name("declaration")
            .map(classifies_statement)
            .unwrap_or(false),
        "expression_statement" => named_children(node)
            .into_iter()
            .any(|child| matches!(child.kind(), "internal_module" | "module")),
        _ => false,
    }
}

fn module_name(node: Node<'_>, source: &str) -> String {
    let text = node_text(node, source);
    if node.kind() == "string" {
        text.trim_matches(|c| c == '"' || c == '\'' || c == '`')
            .to_string()
    } else {
        text
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_function(
    node: Node<'_>,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    decorators: &[Node<'_>],
    out: &mut Extraction,
) {
    let Some(name) = field_text(node, "name", source).map(str::to_string) else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let qualified_name = qualify(scope.parent.as_deref(), &name);
    let signature_tokens = signature_tokens(node, source);
    let body_tokens = node
        .child_by_field_name("body")
        .map(|body| body_tokens_with_locals(node, body, source))
        .unwrap_or_default();
    let signature_text = function_signature_text(&name, node, source);
    out.symbols.push(make_symbol(SymbolParts {
        kind: SymbolKind::Function,
        name: name.clone(),
        qualified_name,
        parent: scope.parent.clone(),
        file: file.to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: symbol_public(&name, scope, exported),
        metadata: declaration_metadata(node, decorators, source),
        container: scope.container.clone(),
    }));
}

#[allow(clippy::too_many_arguments)]
fn extract_class(
    node: Node<'_>,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    decorators: &[Node<'_>],
    out: &mut Extraction,
) {
    let Some(name) = field_text(node, "name", source).map(str::to_string) else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let qualified_name = qualify(scope.parent.as_deref(), &name);
    let mut class_decorators: Vec<Node<'_>> = decorators.to_vec();
    class_decorators.extend(decorator_children(node));
    let signature_tokens = class_signature_tokens(node, source);
    let body = node.child_by_field_name("body");
    let body_tokens = body
        .map(|body| {
            collect_tokens(
                body,
                source,
                &TokenOptions {
                    replace_identifiers: false,
                    skip_kinds: CLASS_BODY_SKIP,
                },
            )
        })
        .unwrap_or_default();
    let signature_text = class_signature_text(&name, node, source);
    let is_public = symbol_public(&name, scope, exported);
    out.symbols.push(make_symbol(SymbolParts {
        kind: SymbolKind::Class,
        name: name.clone(),
        qualified_name: qualified_name.clone(),
        parent: scope.parent.clone(),
        file: file.to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public,
        metadata: declaration_metadata(node, &class_decorators, source),
        container: scope.container.clone(),
    }));

    let Some(body) = body else {
        return;
    };
    // Method decorators are siblings inside the class body (TS grammar), so
    // buffer them and attach them to the next member.
    let mut pending_decorators: Vec<Node<'_>> = Vec::new();
    for child in named_children(body) {
        match child.kind() {
            "decorator" => pending_decorators.push(child),
            "method_definition" | "abstract_method_signature" | "method_signature" => {
                let mut member_decorators = std::mem::take(&mut pending_decorators);
                member_decorators.extend(decorator_children(child));
                extract_method(
                    child,
                    source,
                    file,
                    &qualified_name,
                    is_public,
                    &member_decorators,
                    scope.container.as_deref(),
                    out,
                );
            }
            "public_field_definition" | "property_signature" | "field_definition" => {
                let mut member_decorators = std::mem::take(&mut pending_decorators);
                member_decorators.extend(decorator_children(child));
                extract_field(
                    child,
                    source,
                    file,
                    &qualified_name,
                    is_public,
                    &member_decorators,
                    scope.container.as_deref(),
                    out,
                );
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_method(
    node: Node<'_>,
    source: &str,
    file: &str,
    class_name: &str,
    class_public: bool,
    decorators: &[Node<'_>],
    container: Option<&str>,
    out: &mut Extraction,
) {
    let Some(name) = field_text(node, "name", source).map(str::to_string) else {
        return;
    };
    let qualified_name = format!("{class_name}.{name}");
    let signature_tokens = signature_tokens(node, source);
    let body_tokens = node
        .child_by_field_name("body")
        .map(|body| body_tokens_with_locals(node, body, source))
        .unwrap_or_default();
    let signature_text = function_signature_text(&name, node, source);
    let is_public = class_public && !has_private_modifier(node, &name, source);
    out.symbols.push(make_symbol(SymbolParts {
        kind: SymbolKind::Method,
        name,
        qualified_name,
        parent: Some(class_name.to_string()),
        file: file.to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public,
        metadata: declaration_metadata(node, decorators, source),
        container: container.map(str::to_string),
    }));
}

fn extract_type_fields(
    node: Node<'_>,
    source: &str,
    file: &str,
    parent: &str,
    parent_public: bool,
    container: Option<&str>,
    out: &mut Extraction,
) {
    let Some(body) = node.child_by_field_name("body") else {
        return;
    };
    for child in named_children(body) {
        if matches!(
            child.kind(),
            "public_field_definition" | "property_signature" | "field_definition"
        ) {
            extract_field(
                child,
                source,
                file,
                parent,
                parent_public,
                &[],
                container,
                out,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn extract_field(
    node: Node<'_>,
    source: &str,
    file: &str,
    class_name: &str,
    class_public: bool,
    decorators: &[Node<'_>],
    container: Option<&str>,
    out: &mut Extraction,
) {
    let Some(name) = field_text(node, "name", source)
        .or_else(|| field_text(node, "property", source))
        .map(str::to_string)
    else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let qualified_name = format!("{class_name}.{name}");
    let signature_tokens = collect_tokens(
        node,
        source,
        &TokenOptions {
            replace_identifiers: false,
            skip_kinds: FIELD_TOKEN_SKIP,
        },
    );
    let mut body_tokens: Vec<Token> = signature_tokens
        .iter()
        .filter(|token| token.text.as_ref() != name)
        .cloned()
        .collect();
    while body_tokens.len() < 6 {
        body_tokens.push(Token::new("field", "field", false));
    }
    let signature_text = text_without_decorators(node, source);
    let is_public = class_public && !has_private_modifier(node, &name, source);
    out.symbols.push(make_symbol(SymbolParts {
        kind: SymbolKind::Field,
        name,
        qualified_name,
        parent: Some(class_name.to_string()),
        file: file.to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public,
        metadata: declaration_metadata(node, decorators, source),
        container: container.map(str::to_string),
    }));
}

fn extract_interface(
    node: Node<'_>,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    out: &mut Extraction,
) {
    let Some(name) = field_text(node, "name", source).map(str::to_string) else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let qualified_name = qualify(scope.parent.as_deref(), &name);
    let signature_tokens = class_signature_tokens(node, source);
    let body_tokens = node
        .child_by_field_name("body")
        .map(|body| collect_tokens(body, source, &TokenOptions::NONE))
        .unwrap_or_default();
    let signature_text = format!("interface {}{}", name, type_parameters_suffix(node, source));
    let is_public = symbol_public(&name, scope, exported);
    out.symbols.push(make_symbol(SymbolParts {
        kind: SymbolKind::Interface,
        name: name.clone(),
        qualified_name: qualified_name.clone(),
        parent: scope.parent.clone(),
        file: file.to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public,
        metadata: declaration_metadata(node, &[], source),
        container: scope.container.clone(),
    }));
    extract_type_fields(
        node,
        source,
        file,
        &qualified_name,
        is_public,
        scope.container.as_deref(),
        out,
    );
}

fn extract_type_alias(
    node: Node<'_>,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    out: &mut Extraction,
) {
    let Some(name) = field_text(node, "name", source).map(str::to_string) else {
        return;
    };
    if name.is_empty() {
        return;
    }
    let qualified_name = qualify(scope.parent.as_deref(), &name);
    let signature_tokens = signature_tokens(node, source);
    let body_tokens = node
        .child_by_field_name("value")
        .map(|value| collect_tokens(value, source, &TokenOptions::NONE))
        .unwrap_or_default();
    let signature_text = format!("type {}{}", name, type_parameters_suffix(node, source));
    out.symbols.push(make_symbol(SymbolParts {
        kind: SymbolKind::TypeAlias,
        name: name.clone(),
        qualified_name,
        parent: scope.parent.clone(),
        file: file.to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: symbol_public(&name, scope, exported),
        metadata: declaration_metadata(node, &[], source),
        container: scope.container.clone(),
    }));
}

fn extract_enum(
    node: Node<'_>,
    source: &str,
    file: &str,
    scope: &Scope,
    exported: bool,
    out: &mut Extraction,
) {
    let Some(name) = field_text(node, "name", source).map(str::to_string) else {
        return;
    };
    let qualified_name = qualify(scope.parent.as_deref(), &name);
    let body_tokens = node
        .child_by_field_name("body")
        .map(|body| collect_tokens(body, source, &TokenOptions::NONE))
        .unwrap_or_default();
    out.symbols.push(make_symbol(SymbolParts {
        kind: SymbolKind::Enum,
        name: name.clone(),
        qualified_name,
        parent: scope.parent.clone(),
        file: file.to_string(),
        range: range(node),
        signature_text: format!("enum {name}"),
        signature_tokens: Vec::new(),
        body_tokens,
        is_public: symbol_public(&name, scope, exported),
        metadata: SymbolMetadata::default(),
        container: scope.container.clone(),
    }));
}

/// Visibility rule: at file scope a declaration is public only when exported;
/// inside a namespace the exported namespace chain carries visibility, so an
/// exported namespace exposes its children. A leading `_` is always private.
fn symbol_public(name: &str, scope: &Scope, exported: bool) -> bool {
    if name.starts_with('_') || !scope.scope_public {
        return false;
    }
    scope.in_namespace || exported
}

/// Decorators (normalized source text) and generic parameters of one
/// declaration. Decorators live only in metadata: `make_symbol` prepends them
/// to the displayed signature text and folds the metadata into the signature
/// hash, so keeping them in the tokens too would hash them twice.
fn declaration_metadata(node: Node<'_>, decorators: &[Node<'_>], source: &str) -> SymbolMetadata {
    SymbolMetadata {
        decorators: metadata_texts(decorators, source),
        generics: generic_params(node.child_by_field_name("type_parameters"), source),
    }
}

fn signature_tokens(node: Node<'_>, source: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut parameter_names = Vec::new();
    if let Some(parameters) = node.child_by_field_name("parameters") {
        collect_parameter_bindings(parameters, source, &mut parameter_names);
    }
    if let Some(parameter) = node.child_by_field_name("parameter") {
        collect_pattern_bindings(parameter, source, &mut parameter_names);
    }
    let mut parameter_bindings = HashMap::new();
    insert_bindings(&mut parameter_bindings, parameter_names);

    for field in ["type_parameters", "return_type"] {
        if let Some(child) = node.child_by_field_name(field) {
            out.extend(collect_tokens(child, source, &TokenOptions::NONE));
        }
    }
    for field in ["parameters", "parameter"] {
        if let Some(child) = node.child_by_field_name(field) {
            out.extend(collect_tokens_with_local_hook(
                child,
                source,
                &TokenOptions::NONE,
                &mut parameter_bindings,
                |_, _| {},
            ));
        }
    }
    for child in named_children(node) {
        match child.kind() {
            "accessibility_modifier"
            | "override_modifier"
            | "static"
            | "async"
            | "abstract"
            | "readonly"
            | "declare"
            | "get"
            | "set" => {
                out.extend(collect_tokens(child, source, &TokenOptions::NONE));
            }
            _ => {}
        }
    }
    out
}

fn class_signature_tokens(node: Node<'_>, source: &str) -> Vec<Token> {
    let mut out = Vec::new();
    if let Some(child) = node.child_by_field_name("type_parameters") {
        out.extend(collect_tokens(child, source, &TokenOptions::SIGNATURE));
    }
    for child in named_children(node) {
        match child.kind() {
            "class_heritage" | "extends_type_clause" => {
                out.extend(collect_tokens(child, source, &TokenOptions::NONE));
            }
            _ => {}
        }
    }
    out
}

fn function_signature_text(name: &str, node: Node<'_>, source: &str) -> String {
    let type_params = field_text(node, "type_parameters", source).unwrap_or("");
    let params = if let Some(params) = field_text(node, "parameters", source) {
        params.to_string()
    } else if let Some(param) = field_text(node, "parameter", source) {
        format!("({param})")
    } else {
        "()".to_string()
    };
    let ret = field_text(node, "return_type", source).unwrap_or("");
    format!("{name}{type_params}{params}{ret}")
}

fn class_signature_text(name: &str, node: Node<'_>, source: &str) -> String {
    let type_params = type_parameters_suffix(node, source);
    let heritage = named_children(node)
        .into_iter()
        .find(|n| n.kind() == "class_heritage")
        .map(|n| node_text(n, source))
        .unwrap_or_default();
    if heritage.is_empty() {
        format!("class {name}{type_params}")
    } else {
        format!("class {name}{type_params} {heritage}")
    }
}

fn type_parameters_suffix(node: Node<'_>, source: &str) -> String {
    field_text(node, "type_parameters", source)
        .map(str::to_string)
        .unwrap_or_default()
}

fn has_private_modifier(node: Node<'_>, name: &str, source: &str) -> bool {
    if name.starts_with('#') {
        return true;
    }
    for child in named_children(node) {
        if child.kind() == "accessibility_modifier" {
            let text = child.utf8_text(source.as_bytes()).unwrap_or("");
            if matches!(text, "private" | "protected") {
                return true;
            }
        }
    }
    false
}

fn decorator_children(node: Node<'_>) -> Vec<Node<'_>> {
    named_children(node)
        .into_iter()
        .filter(|child| child.kind() == "decorator")
        .collect()
}

/// Source text of a declaration with its (leading, child) decorators removed.
fn text_without_decorators(node: Node<'_>, source: &str) -> String {
    let mut out = String::new();
    let mut offset = node.start_byte();
    for child in named_children(node) {
        if child.kind() != "decorator" {
            continue;
        }
        if child.start_byte() > offset {
            out.push_str(&source[offset..child.start_byte()]);
        }
        offset = child.end_byte();
    }
    if offset < node.end_byte() {
        out.push_str(&source[offset..node.end_byte()]);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|child| child.is_named())
        .collect()
}

fn all_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

fn plain_name(declarator: Node<'_>, source: &str) -> Option<String> {
    let name = declarator.child_by_field_name("name")?;
    if name.kind() != "identifier" {
        return None;
    }
    let text = node_text(name, source);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn body_tokens_with_locals(function_node: Node<'_>, body: Node<'_>, source: &str) -> Vec<Token> {
    let mut locals = HashMap::new();
    let mut parameter_names = Vec::new();
    if let Some(parameters) = function_node.child_by_field_name("parameters") {
        collect_parameter_bindings(parameters, source, &mut parameter_names);
    }
    if let Some(parameter) = function_node.child_by_field_name("parameter") {
        collect_pattern_bindings(parameter, source, &mut parameter_names);
    }
    insert_bindings(&mut locals, parameter_names);

    collect_tokens_with_local_hook(
        body,
        source,
        &TokenOptions::NONE,
        &mut locals,
        |node, locals| {
            let mut names = Vec::new();
            match node.kind() {
                "variable_declarator" => {
                    if let Some(name) = node.child_by_field_name("name") {
                        collect_pattern_bindings(name, source, &mut names);
                    }
                }
                "catch_clause" => {
                    if let Some(parameter) = node.child_by_field_name("parameter") {
                        collect_pattern_bindings(parameter, source, &mut names);
                    }
                }
                "for_in_statement" => {
                    if let Some(left) = node.child_by_field_name("left") {
                        collect_pattern_bindings(left, source, &mut names);
                    }
                }
                "required_parameter" | "optional_parameter" => {
                    if let Some(pattern) = node
                        .child_by_field_name("pattern")
                        .or_else(|| node.child_by_field_name("name"))
                    {
                        collect_pattern_bindings(pattern, source, &mut names);
                    }
                }
                _ => {}
            }
            if !names.is_empty() {
                insert_bindings(locals, names);
            }
        },
    )
}

fn collect_parameter_bindings(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    if matches!(node.kind(), "required_parameter" | "optional_parameter") {
        if let Some(pattern) = node
            .child_by_field_name("pattern")
            .or_else(|| node.child_by_field_name("name"))
        {
            collect_pattern_bindings(pattern, source, names);
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_parameter_bindings(child, source, names);
    }
}

fn collect_pattern_bindings(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    match node.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            if let Ok(text) = node.utf8_text(source.as_bytes()) {
                if !text.is_empty() {
                    names.push(text.to_string());
                }
            }
            return;
        }
        "type_annotation" | "type_arguments" | "type_parameters" => return,
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_pattern_bindings(child, source, names);
    }
}

fn qualify(parent: Option<&str>, name: &str) -> String {
    match parent {
        Some(parent) => format!("{parent}.{name}"),
        None => name.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Adapter registration
// ---------------------------------------------------------------------------

/// TypeScript, TSX and JavaScript share one implementation; only the grammar
/// and the supported declaration classes differ.
pub(crate) struct TypeScriptAdapter;
pub(crate) struct TsxAdapter;
pub(crate) struct JavaScriptAdapter;

impl LanguageAdapter for TypeScriptAdapter {
    fn language(&self) -> Language {
        Language::TypeScript
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
    }

    fn parse(&self, path: &str, source: &str) -> FileUnit {
        parse(path, source, false)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES_TYPESCRIPT
    }
}

impl LanguageAdapter for TsxAdapter {
    fn language(&self) -> Language {
        Language::Tsx
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_typescript::LANGUAGE_TSX.into()
    }

    fn parse(&self, path: &str, source: &str) -> FileUnit {
        parse(path, source, true)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES_TSX
    }
}

impl LanguageAdapter for JavaScriptAdapter {
    fn language(&self) -> Language {
        Language::JavaScript
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_javascript::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> FileUnit {
        parse_javascript(path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES_JAVASCRIPT
    }
}

const CAPABILITIES_TYPESCRIPT: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::Full,
    enums: Support::Full,
    type_aliases: Support::Full,
    constructors: Support::Full,
    fields: Support::Full,
    // `const { a, b } = value` destructuring declares bindings, not one named
    // declaration, and is deliberately skipped.
    constants: Support::Partial,
    modules: Support::Full,
    macros: Support::NotApplicable,
    decorators: Support::Full,
    generics: Support::Full,
    containers: Support::Full,
};

const CAPABILITIES_TSX: Capabilities = CAPABILITIES_TYPESCRIPT;

const CAPABILITIES_JAVASCRIPT: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::NotApplicable,
    enums: Support::NotApplicable,
    type_aliases: Support::NotApplicable,
    constructors: Support::Full,
    fields: Support::Full,
    constants: Support::Partial,
    modules: Support::NotApplicable,
    macros: Support::NotApplicable,
    decorators: Support::Full,
    generics: Support::NotApplicable,
    containers: Support::NotApplicable,
};

/// Rewrite the two valid TypeScript constructs that tree-sitter-typescript
/// 0.23 reports as syntax errors. Every replacement is the same number of bytes
/// (ASCII space for ASCII byte), so tree-sitter's byte offsets still address the
/// original source, which extraction keeps using.
fn parseable_typescript(source: &str) -> String {
    let mut bytes = source.as_bytes().to_vec();
    blank_export_type_star(&mut bytes);
    blank_variance_annotations(&mut bytes);
    blank_tagged_template_type_arguments(&mut bytes);
    String::from_utf8(bytes).expect("space replacement kept UTF-8")
}

/// `db.queryRow<{ id: string }>\`...\`` (type arguments on a tagged template)
/// is valid TypeScript but tree-sitter-typescript 0.23 reports the backtick as
/// an error. The type arguments are type-only metadata, so blank them and let
/// the tagged template parse normally.
fn blank_tagged_template_type_arguments(bytes: &mut [u8]) {
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'<' {
            index += 1;
            continue;
        }
        let callee_ok = index > 0
            && (is_ident_byte(bytes[index - 1]) || matches!(bytes[index - 1], b')' | b']' | b'>'));
        if !callee_ok {
            index += 1;
            continue;
        }
        let mut depth = 0i32;
        let mut close = index;
        let mut balanced = false;
        while close < bytes.len() {
            match bytes[close] {
                b'<' => depth += 1,
                b'>' => {
                    // `=>` inside an object/function type is not a closing
                    // angle bracket.
                    if close > index && bytes[close - 1] == b'=' {
                        close += 1;
                        continue;
                    }
                    depth -= 1;
                    if depth == 0 {
                        balanced = true;
                        break;
                    }
                }
                _ => {}
            }
            close += 1;
        }
        if !balanced {
            index += 1;
            continue;
        }
        let mut after = close + 1;
        while after < bytes.len() && matches!(bytes[after], b' ' | b'\t') {
            after += 1;
        }
        if bytes.get(after) == Some(&b'`') {
            for byte in &mut bytes[index..=close] {
                *byte = b' ';
            }
            index = after;
        } else {
            index += 1;
        }
    }
}

/// `export type * from "./x";` and `export type * as ns from "./x";` declare no
/// symbols. Blank the statement so the parser does not flag the file; the
/// separate textual import extractor still sees the original source.
fn blank_export_type_star(bytes: &mut [u8]) {
    const PREFIX: &[u8] = b"export type *";
    let mut line_start = 0;
    while line_start < bytes.len() {
        let line_end = bytes[line_start..]
            .iter()
            .position(|&byte| byte == b'\n')
            .map(|offset| line_start + offset)
            .unwrap_or(bytes.len());
        let mut start = line_start;
        while start < line_end && matches!(bytes[start], b' ' | b'\t' | b'\r') {
            start += 1;
        }
        let boundary_ok = bytes
            .get(start + PREFIX.len())
            .map(|&byte| !is_ident_byte(byte))
            .unwrap_or(true);
        if boundary_ok && bytes[start..].starts_with(PREFIX) {
            let end = bytes[start..line_end]
                .iter()
                .position(|&byte| byte == b';')
                .map(|offset| start + offset + 1)
                .unwrap_or(line_end);
            for byte in &mut bytes[start..end] {
                *byte = b' ';
            }
        }
        line_start = line_end.saturating_add(1);
    }
}

/// `interface I<in T, out U>` / `type T<in X>`: variance annotations are type
/// system metadata, not declarations. Blank the modifiers inside a declaration's
/// type-parameter list.
fn blank_variance_annotations(bytes: &mut [u8]) {
    let mut index = 0;
    while index < bytes.len() {
        let keyword = [
            b"interface".as_slice(),
            b"type".as_slice(),
            b"class".as_slice(),
        ]
        .into_iter()
        .find(|keyword| {
            bytes[index..].starts_with(keyword)
                && (index == 0 || !is_ident_byte(bytes[index - 1]))
                && bytes
                    .get(index + keyword.len())
                    .map(|&byte| !is_ident_byte(byte))
                    .unwrap_or(true)
        });
        let Some(keyword) = keyword else {
            index += 1;
            continue;
        };
        let mut cursor = index + keyword.len();
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        while cursor < bytes.len() && is_ident_byte(bytes[cursor]) {
            cursor += 1;
        }
        while cursor < bytes.len() && matches!(bytes[cursor], b' ' | b'\t') {
            cursor += 1;
        }
        if cursor >= bytes.len() || bytes[cursor] != b'<' {
            index += 1;
            continue;
        }
        let mut depth = 0i32;
        let mut close = cursor;
        while close < bytes.len() {
            match bytes[close] {
                b'<' => depth += 1,
                b'>' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                b'\n' if depth == 0 => break,
                _ => {}
            }
            close += 1;
        }
        if depth == 0 && close < bytes.len() && bytes[close] == b'>' {
            blank_in_out(bytes, cursor + 1, close);
            index = close + 1;
        } else {
            index += 1;
        }
    }
}

fn blank_in_out(bytes: &mut [u8], start: usize, end: usize) {
    let mut cursor = start;
    while cursor < end {
        if !is_ident_byte(bytes[cursor]) {
            cursor += 1;
            continue;
        }
        let word_start = cursor;
        while cursor < end && is_ident_byte(bytes[cursor]) {
            cursor += 1;
        }
        let boundary_ok = (word_start == start || !is_ident_byte(bytes[word_start - 1]))
            && (cursor == end || !is_ident_byte(bytes[cursor]));
        let variance = &bytes[word_start..cursor] == b"in" || &bytes[word_start..cursor] == b"out";
        if boundary_ok && variance {
            for byte in &mut bytes[word_start..cursor] {
                *byte = b' ';
            }
        }
    }
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}
