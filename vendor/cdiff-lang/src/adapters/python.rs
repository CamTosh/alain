use std::collections::HashMap;

use cdiff_core::model::{
    FileUnit, Language, ParseQuality, Symbol, SymbolKind, SymbolMetadata, Token,
};
use rayon::prelude::*;
use tree_sitter::{Node, Parser};

use crate::common::{
    collect_tokens, collect_tokens_with_local_hook, field_text, generic_params, is_public_python,
    make_symbol, metadata_texts, node_text, normalized_text, range, SymbolParts, TokenOptions,
};
use crate::{Capabilities, LanguageAdapter, Support};

const CLASS_BODY_SKIP: &[&str] = &[
    "function_definition",
    "decorated_definition",
    "class_definition",
    "expression_statement",
];

pub fn parse(path: &str, source: &str) -> FileUnit {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .expect("failed to load Python grammar");
    let tree = parser
        .parse(source, None)
        .expect("tree-sitter returned no tree");
    let root = tree.root_node();
    let mut cursor = root.walk();
    let top_level: Vec<Node<'_>> = root.children(&mut cursor).collect();
    let mut symbols = if top_level.len() >= 16 {
        top_level
            .par_iter()
            .map(|child| {
                let mut out = Vec::new();
                walk_top_level(*child, source, path, None, &mut out);
                out
            })
            .collect::<Vec<Vec<Symbol>>>()
            .into_iter()
            .flatten()
            .collect()
    } else {
        let mut out = Vec::new();
        for child in top_level {
            walk_top_level(child, source, path, None, &mut out);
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
        for symbol in &mut symbols {
            symbol.parse_quality = ParseQuality::Degraded;
        }
    }
    crate::common::dedupe_symbols(&mut symbols);
    FileUnit::new(
        path,
        Language::Python,
        source,
        symbols,
        parse_quality,
        warnings,
    )
}

fn walk_top_level(
    node: Node<'_>,
    source: &str,
    file: &str,
    parent: Option<&str>,
    out: &mut Vec<Symbol>,
) {
    match node.kind() {
        "function_definition" => {
            if let Some(symbol) = extract_function(node, node, &[], source, file, parent) {
                out.push(symbol);
            }
        }
        "class_definition" => {
            extract_class(node, node, &[], source, file, parent, out);
        }
        "decorated_definition" => {
            let decorators = collect_decorators(node);
            if let Some(def) = node.child_by_field_name("definition") {
                match def.kind() {
                    "function_definition" => {
                        if let Some(symbol) =
                            extract_function(def, node, &decorators, source, file, parent)
                        {
                            out.push(symbol);
                        }
                    }
                    "class_definition" => {
                        extract_class(def, node, &decorators, source, file, parent, out);
                    }
                    _ => {}
                }
            }
        }
        // Python has no top-level `const`/`var` syntax: a module-level
        // assignment to a plain identifier is the declaration. Class-body
        // assignments are handled by `extract_class` as fields, and assignments
        // inside functions or compound module statements (`if`, `try`, ...) are
        // locals/nested state, not globals — those nodes never reach here.
        "expression_statement" => {
            if let Some(symbol) = extract_module_assignment(node, source, file) {
                out.push(symbol);
            }
        }
        // PEP 695 `type Name[T] = ...`
        "type_alias_statement" => {
            if let Some(symbol) = extract_type_alias(node, source, file) {
                out.push(symbol);
            }
        }
        _ => {}
    }
}

fn extract_function(
    node: Node<'_>,
    range_node: Node<'_>,
    decorators: &[Node<'_>],
    source: &str,
    file: &str,
    parent: Option<&str>,
) -> Option<Symbol> {
    let name = field_text(node, "name", source)?.to_string();
    let qualified_name = qualify(parent, &name);
    let signature_tokens = signature_tokens(node, source);
    let locals = local_names(node, source);
    let body_tokens = node
        .child_by_field_name("body")
        .map(|n| {
            collect_tokens_with_local_hook(
                n,
                source,
                &TokenOptions::NONE,
                &mut locals.clone(),
                |_, _| {},
            )
        })
        .unwrap_or_default();
    let signature_text = function_signature_text(&name, node, source);
    Some(make_symbol(SymbolParts {
        kind: if parent.is_some() {
            SymbolKind::Method
        } else {
            SymbolKind::Function
        },
        name: name.clone(),
        qualified_name,
        parent: parent.map(str::to_string),
        file: file.to_string(),
        range: range(range_node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: is_public_python(node, &name),
        metadata: declaration_metadata(node, decorators, source),
        container: None,
    }))
}

fn extract_class(
    node: Node<'_>,
    range_node: Node<'_>,
    decorators: &[Node<'_>],
    source: &str,
    file: &str,
    parent: Option<&str>,
    out: &mut Vec<Symbol>,
) {
    let Some(name) = field_text(node, "name", source).map(str::to_string) else {
        return;
    };
    let qualified_name = qualify(parent, &name);
    let signature_tokens = class_signature_tokens(node, source);
    let body = node.child_by_field_name("body");
    let body_tokens = body
        .map(|n| {
            collect_tokens(
                n,
                source,
                &TokenOptions {
                    replace_identifiers: false,
                    skip_kinds: CLASS_BODY_SKIP,
                },
            )
        })
        .unwrap_or_default();
    let signature_text = class_signature_text(&name, node, source);
    let class_public = is_public_python(node, &name);
    out.push(make_symbol(SymbolParts {
        kind: SymbolKind::Class,
        name: name.clone(),
        qualified_name: qualified_name.clone(),
        parent: parent.map(str::to_string),
        file: file.to_string(),
        range: range(range_node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: class_public,
        metadata: declaration_metadata(node, decorators, source),
        container: None,
    }));

    if let Some(body) = body {
        let mut cursor = body.walk();
        for child in body.children(&mut cursor) {
            match child.kind() {
                "function_definition" => {
                    if let Some(method) =
                        extract_function(child, child, &[], source, file, Some(&qualified_name))
                    {
                        out.push(method);
                    }
                }
                "decorated_definition" => {
                    let method_decorators = collect_decorators(child);
                    if let Some(def) = child.child_by_field_name("definition") {
                        if def.kind() == "function_definition" {
                            if let Some(method) = extract_function(
                                def,
                                child,
                                &method_decorators,
                                source,
                                file,
                                Some(&qualified_name),
                            ) {
                                out.push(method);
                            }
                        }
                    }
                }
                "expression_statement" => {
                    if let Some(field) = extract_class_field(child, source, file, &qualified_name) {
                        out.push(field);
                    }
                }
                _ => {}
            }
        }
    }
}

fn extract_class_field(
    node: Node<'_>,
    source: &str,
    file: &str,
    class_name: &str,
) -> Option<Symbol> {
    let assignment = node
        .named_child(0)
        .filter(|child| child.kind() == "assignment")?;
    let left = assignment.child_by_field_name("left")?;
    if left.kind() != "identifier" {
        return None;
    }
    let name = node_text(left, source);
    if name.is_empty() {
        return None;
    }
    let qualified_name = format!("{class_name}.{name}");
    let signature_tokens = collect_tokens(assignment, source, &TokenOptions::NONE);
    let mut body_tokens: Vec<Token> = signature_tokens
        .iter()
        .filter(|token| token.text.as_ref() != name)
        .cloned()
        .collect();
    while body_tokens.len() < 6 {
        body_tokens.push(Token::new("field", "field", false));
    }
    Some(make_symbol(SymbolParts {
        kind: SymbolKind::Field,
        name: name.clone(),
        qualified_name,
        parent: Some(class_name.to_string()),
        file: file.to_string(),
        range: range(node),
        signature_text: node_text(assignment, source),
        signature_tokens,
        body_tokens,
        is_public: !name.starts_with('_'),
        metadata: SymbolMetadata::default(),
        container: None,
    }))
}

/// A module-level assignment is Python's only constant/global declaration
/// form: `NAME = value`, `NAME: int = value` or the annotation-only
/// `NAME: int`. Only plain identifier targets count — attribute, subscript and
/// destructuring (`a, b = ...`) targets are not declarations.
fn extract_module_assignment(statement: Node<'_>, source: &str, file: &str) -> Option<Symbol> {
    let assignment = statement
        .named_child(0)
        .filter(|child| child.kind() == "assignment")?;
    let left = assignment.child_by_field_name("left")?;
    if left.kind() != "identifier" {
        return None;
    }
    let name = node_text(left, source);
    if name.is_empty() {
        return None;
    }
    let annotation = assignment.child_by_field_name("type");
    let right = assignment.child_by_field_name("right");
    // Legacy assignment-style alias: `Alias = Original`,
    // `Alias = package.Original`, `Alias = list[int]`. ALL_CAPS names stay
    // constants, and calls/literals stay values.
    if !is_constant_name(&name)
        && right
            .map(|right| is_type_expression(right, source))
            .unwrap_or(false)
    {
        let body_tokens = collect_tokens(right.unwrap(), source, &TokenOptions::NONE);
        return Some(make_symbol(SymbolParts {
            kind: SymbolKind::TypeAlias,
            name: name.clone(),
            qualified_name: qualify(None, &name),
            parent: None,
            file: file.to_string(),
            range: range(statement),
            signature_text: format!(
                "{name} = {}",
                right
                    .map(|right| normalized_text(right, source))
                    .unwrap_or_default()
            ),
            signature_tokens: Vec::new(),
            body_tokens,
            is_public: is_public_python(statement, &name),
            metadata: SymbolMetadata::default(),
            container: None,
        }));
    }
    let kind = if is_constant_name(&name) {
        SymbolKind::Const
    } else {
        SymbolKind::Var
    };
    let annotation_tokens = annotation
        .map(|node| collect_tokens(node, source, &TokenOptions::NONE))
        .unwrap_or_default();
    let mut signature_tokens = annotation_tokens.clone();
    signature_tokens.push(Token::new("keyword", kind.as_str(), false));
    let signature_text = match annotation {
        Some(node) => format!("{name}: {}", normalized_text(node, source)),
        None => name.clone(),
    };
    let value_tokens = assignment
        .child_by_field_name("right")
        .map(|node| collect_tokens(node, source, &TokenOptions::NONE))
        .unwrap_or_default();
    // Annotation-only declarations have no value; fingerprint them from the
    // annotation (padded to six tokens) so renaming a stub constant still pairs
    // through the exact-body matcher stage.
    let body_tokens = if value_tokens.is_empty() {
        abstract_body_fingerprint(&annotation_tokens)
    } else {
        value_tokens
    };
    Some(make_symbol(SymbolParts {
        kind,
        name: name.clone(),
        qualified_name: qualify(None, &name),
        parent: None,
        file: file.to_string(),
        range: range(statement),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: is_public_python(statement, &name),
        metadata: SymbolMetadata::default(),
        container: None,
    }))
}

/// A name/attribute/subscript expression that can denote a type. This is the
/// RHS shape used by legacy `Alias = Original` declarations.
fn is_type_expression(node: Node<'_>, source: &str) -> bool {
    match node.kind() {
        "identifier" => !matches!(node_text(node, source).as_str(), "True" | "False" | "None"),
        "attribute" => node
            .child_by_field_name("object")
            .map(|object| is_type_expression(object, source))
            .unwrap_or(false),
        "subscript" => node
            .child_by_field_name("value")
            .map(|value| is_type_expression(value, source))
            .unwrap_or(false),
        "generic_type" => true,
        _ => false,
    }
}

/// PEP 8 constant name: at least one letter, every cased letter uppercase;
/// digits and underscores allowed.
fn is_constant_name(name: &str) -> bool {
    let mut has_letter = false;
    for ch in name.chars() {
        if ch.is_alphabetic() {
            has_letter = true;
            if ch.is_lowercase() {
                return false;
            }
        } else if !(ch.is_ascii_digit() || ch == '_') {
            return false;
        }
    }
    has_letter
}

fn abstract_body_fingerprint(annotation_tokens: &[Token]) -> Vec<Token> {
    let mut tokens = annotation_tokens.to_vec();
    while tokens.len() < 6 {
        tokens.push(Token::new("body", "abstract", false));
    }
    tokens
}

/// Structured metadata for a function/class declaration: decorators
/// (normalized source text, `@` included) and PEP 695 generic parameters.
///
/// Decorators live only in metadata: `make_symbol` already prepends them to the
/// displayed signature text and folds `SymbolMetadata::canonical` into the
/// signature hash, so keeping them in the signature tokens too would display
/// and hash them twice.
fn declaration_metadata(node: Node<'_>, decorators: &[Node<'_>], source: &str) -> SymbolMetadata {
    SymbolMetadata {
        decorators: metadata_texts(decorators, source),
        generics: generic_params(node.child_by_field_name("type_parameters"), source),
    }
}

fn extract_type_alias(node: Node<'_>, source: &str, file: &str) -> Option<Symbol> {
    let left = node.child_by_field_name("left")?;
    let name = find_identifier(left, source)?;
    if name.is_empty() {
        return None;
    }
    let qualified_name = qualify(None, &name);
    let generics = type_alias_generics(left, source);
    let mut signature_tokens = Vec::new();
    if let Some(generic_type) = find_child_kind(left, "generic_type") {
        signature_tokens.extend(collect_tokens(generic_type, source, &TokenOptions::NONE));
    }
    let body_tokens = node
        .child_by_field_name("right")
        .map(|right| collect_tokens(right, source, &TokenOptions::NONE))
        .unwrap_or_default();
    let generic_text = if generics.is_empty() {
        String::new()
    } else {
        format!("[{}]", generics.join(", "))
    };
    Some(make_symbol(SymbolParts {
        kind: SymbolKind::TypeAlias,
        name: name.clone(),
        qualified_name,
        parent: None,
        file: file.to_string(),
        range: range(node),
        signature_text: format!("type {name}{generic_text}"),
        signature_tokens,
        body_tokens,
        is_public: is_public_python(node, &name),
        metadata: SymbolMetadata {
            decorators: Vec::new(),
            generics,
        },
        container: None,
    }))
}

fn find_identifier<'a>(node: Node<'a>, source: &str) -> Option<String> {
    if node.kind() == "identifier" {
        return Some(node_text(node, source));
    }
    let mut cursor = node.walk();
    let children: Vec<Node<'a>> = node.children(&mut cursor).collect();
    for child in children {
        if let Some(found) = find_identifier(child, source) {
            return Some(found);
        }
    }
    None
}

fn find_child_kind<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    if node.kind() == kind {
        return Some(node);
    }
    let mut cursor = node.walk();
    let children: Vec<Node<'a>> = node.children(&mut cursor).collect();
    for child in children {
        if let Some(found) = find_child_kind(child, kind) {
            return Some(found);
        }
    }
    None
}

/// PEP 695 parameters live under `generic_type -> type_parameter "[T]"` on the
/// alias target, not under a `type_parameters` field.
fn type_alias_generics(left: Node<'_>, source: &str) -> Vec<String> {
    let Some(generic_type) = find_child_kind(left, "generic_type") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut cursor = generic_type.walk();
    let children: Vec<Node<'_>> = generic_type.children(&mut cursor).collect();
    for child in children {
        if child.kind() != "type_parameter" {
            continue;
        }
        let text = normalized_text(child, source);
        let trimmed = text
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']')
            .trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn signature_tokens(node: Node<'_>, source: &str) -> Vec<Token> {
    let mut out = Vec::new();
    for child in all_children(node) {
        if child.kind() == "async" {
            out.extend(collect_tokens(child, source, &TokenOptions::NONE));
        }
    }
    for field in ["type_parameters", "parameters", "return_type"] {
        if let Some(child) = node.child_by_field_name(field) {
            out.extend(collect_tokens(child, source, &TokenOptions::NONE));
        }
    }
    out
}

fn class_signature_tokens(node: Node<'_>, source: &str) -> Vec<Token> {
    let mut out = Vec::new();
    for field in ["type_parameters", "superclasses"] {
        if let Some(child) = node.child_by_field_name(field) {
            out.extend(collect_tokens(child, source, &TokenOptions::NONE));
        }
    }
    out
}

fn function_signature_text(name: &str, node: Node<'_>, source: &str) -> String {
    let is_async = all_children(node).iter().any(|n| n.kind() == "async");
    let type_params = field_text(node, "type_parameters", source).unwrap_or("");
    let params = field_text(node, "parameters", source).unwrap_or("()");
    let ret = field_text(node, "return_type", source).unwrap_or("");
    let async_prefix = if is_async { "async " } else { "" };
    format!("{async_prefix}{name}{type_params}{params}{ret}")
}

fn class_signature_text(name: &str, node: Node<'_>, source: &str) -> String {
    let type_params = field_text(node, "type_parameters", source).unwrap_or("");
    let supers = field_text(node, "superclasses", source).unwrap_or("");
    format!("class {name}{type_params}{supers}")
}

fn collect_decorators(node: Node<'_>) -> Vec<Node<'_>> {
    named_children(node)
        .into_iter()
        .filter(|child| child.kind() == "decorator")
        .collect()
}

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    all_children(node)
        .into_iter()
        .filter(|child| child.is_named())
        .collect()
}

fn all_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

fn local_names(function_node: Node<'_>, source: &str) -> HashMap<String, String> {
    let mut names = Vec::new();
    if let Some(parameters) = function_node.child_by_field_name("parameters") {
        collect_parameter_bindings(parameters, source, &mut names);
    }
    if let Some(body) = function_node.child_by_field_name("body") {
        collect_declaration_bindings(body, source, &mut names);
    }
    let mut globals = Vec::new();
    if let Some(body) = function_node.child_by_field_name("body") {
        collect_global_names(body, source, &mut globals);
    }
    let mut map = canonicalize(names);
    for name in globals {
        map.remove(&name);
    }
    map
}

fn collect_parameter_bindings(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    match node.kind() {
        "identifier" => push_name(node, source, names),
        "default_parameter" | "typed_default_parameter" => {
            if let Some(name) = node.child_by_field_name("name") {
                collect_binding(name, source, names);
            }
        }
        "typed_parameter" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() != "type" {
                    collect_binding(child, source, names);
                }
            }
        }
        "list_splat_pattern" | "dictionary_splat_pattern" => {
            collect_binding(node, source, names);
        }
        "parameters" | "lambda_parameters" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                collect_parameter_bindings(child, source, names);
            }
        }
        _ => {}
    }
}

fn collect_declaration_bindings(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    match node.kind() {
        "assignment" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_binding(left, source, names);
            }
        }
        "for_statement" | "for_in_clause" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_binding(left, source, names);
            }
        }
        "named_expression" => {
            if let Some(name) = node.child_by_field_name("name") {
                collect_binding(name, source, names);
            }
        }
        "except_clause" => {
            if let Some(alias) = node.child_by_field_name("alias") {
                collect_binding(alias, source, names);
            }
        }
        "as_pattern" => {
            if let Some(alias) = node.child_by_field_name("alias") {
                collect_binding(alias, source, names);
            }
        }
        "lambda" => {
            if let Some(parameters) = node.child_by_field_name("parameters") {
                collect_parameter_bindings(parameters, source, names);
            }
        }
        _ => {}
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_declaration_bindings(child, source, names);
    }
}

fn collect_binding(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    match node.kind() {
        "identifier" => push_name(node, source, names),
        "list_splat_pattern" | "dictionary_splat_pattern" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.kind() == "identifier" {
                    push_name(child, source, names);
                }
            }
        }
        "pattern_list" | "tuple_pattern" | "list_pattern" | "parenthesized_expression" => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                collect_binding(child, source, names);
            }
        }
        "as_pattern" => {
            if let Some(alias) = node.child_by_field_name("alias") {
                collect_binding(alias, source, names);
            }
        }
        "attribute" | "subscript" => {}
        _ => {}
    }
}

fn collect_global_names(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    if matches!(node.kind(), "global_statement" | "nonlocal_statement") {
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() == "identifier" {
                push_name(child, source, names);
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_global_names(child, source, names);
    }
}

fn push_name(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    if let Ok(text) = node.utf8_text(source.as_bytes()) {
        if !text.is_empty() {
            names.push(text.to_string());
        }
    }
}

fn canonicalize(names: Vec<String>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for name in names {
        let next = map.len();
        map.entry(name).or_insert_with(|| format!("$v{next}"));
    }
    map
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

pub(crate) struct PythonAdapter;

impl LanguageAdapter for PythonAdapter {
    fn language(&self) -> Language {
        Language::Python
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_python::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> FileUnit {
        parse(path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

const CAPABILITIES: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::NotApplicable,
    enums: Support::NotApplicable,
    // PEP 695 `type X[T] = ...` statements are extracted; legacy
    // assignment/`TypeVar` aliases are not distinguished from values.
    type_aliases: Support::Partial,
    constructors: Support::Full,
    fields: Support::Full,
    // Module-level plain-identifier assignments only; assignments inside
    // compound statements and destructuring targets are not declarations.
    constants: Support::Partial,
    modules: Support::NotApplicable,
    macros: Support::NotApplicable,
    decorators: Support::Full,
    // PEP 695 `type_parameters` only; `TypeVar`/`Generic[...]` are not
    // structured metadata.
    generics: Support::Partial,
    containers: Support::NotApplicable,
};
