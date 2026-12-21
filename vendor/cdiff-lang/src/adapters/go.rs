use std::collections::HashMap;

use cdiff_core::model::{
    FileUnit, Language, ParseQuality, Symbol, SymbolKind, SymbolMetadata, Token,
};
use rayon::prelude::*;
use tree_sitter::{Node, Parser};

use crate::common::{
    collect_tokens, collect_tokens_with_local_hook, field_text, generic_params_field,
    insert_bindings, is_public_go, make_symbol, node_text, normalized_text, range, SymbolParts,
    TokenOptions,
};
use crate::{Capabilities, LanguageAdapter, Support};

pub fn parse(path: &str, source: &str) -> FileUnit {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_go::LANGUAGE.into())
        .expect("failed to load Go grammar");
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
                walk_top_level(*child, source, path, &mut out);
                out
            })
            .collect::<Vec<Vec<Symbol>>>()
            .into_iter()
            .flatten()
            .collect()
    } else {
        let mut out = Vec::new();
        for child in top_level {
            walk_top_level(child, source, path, &mut out);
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
    FileUnit::new(path, Language::Go, source, symbols, parse_quality, warnings)
}

fn walk_top_level(node: Node<'_>, source: &str, file: &str, out: &mut Vec<Symbol>) {
    match node.kind() {
        "package_clause" => {
            if let Some(symbol) = extract_package(node, source, file) {
                out.push(symbol);
            }
        }
        "function_declaration" => {
            if let Some(symbol) = extract_function(node, source, file) {
                out.push(symbol);
            }
        }
        "method_declaration" => {
            if let Some(symbol) = extract_method(node, source, file) {
                out.push(symbol);
            }
        }
        "type_declaration" => {
            for child in named_children(node) {
                if matches!(child.kind(), "type_spec" | "type_alias") {
                    if let Some(symbol) = extract_type(child, source, file) {
                        let parent = symbol.qualified_name.clone();
                        out.push(symbol);
                        extract_fields(child, source, file, &parent, out);
                    }
                }
            }
        }
        "const_declaration" | "var_declaration" => {
            extract_values(node, source, file, out);
        }
        _ => {}
    }
}

/// The file's `package` clause is its module declaration. The package name is
/// part of every import path, so a package rename is a public/breaking Module
/// change. Other symbols stay top-level: this symbol is a declaration only and
/// is deliberately not used as a scope, so existing qualified names are kept.
fn extract_package(node: Node<'_>, source: &str, file: &str) -> Option<Symbol> {
    let name = named_children(node)
        .into_iter()
        .find(|child| child.kind() == "package_identifier")
        .map(|child| node_text(child, source))?;
    if name.is_empty() {
        return None;
    }
    Some(make_symbol(SymbolParts {
        kind: SymbolKind::Module,
        name: name.clone(),
        qualified_name: name.clone(),
        parent: None,
        file: file.to_string(),
        range: range(node),
        signature_text: format!("package {name}"),
        signature_tokens: collect_tokens(node, source, &TokenOptions::NONE),
        body_tokens: module_fingerprint_tokens(),
        is_public: true,
        metadata: SymbolMetadata::default(),
        container: None,
    }))
}

/// A constant abstract body fingerprint for package modules. It intentionally
/// does not contain the package name: the name lives in `name` and the
/// signature, and an unchanged body is what lets the matcher pair the module
/// across a rename instead of reporting an add plus a remove.
fn module_fingerprint_tokens() -> Vec<Token> {
    vec![
        Token::new("keyword", "package", false),
        Token::new("declaration", "module", false),
        Token::new("fingerprint", "abstract", false),
    ]
}

fn extract_function(node: Node<'_>, source: &str, file: &str) -> Option<Symbol> {
    let name = field_text(node, "name", source)?.to_string();
    let signature_tokens = signature_tokens(node, source, false);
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
    let signature_text = function_signature_text(&name, node, source, None);
    let generics = generic_params_field(node, "type_parameters", source);
    Some(make_symbol(SymbolParts {
        kind: SymbolKind::Function,
        name: name.clone(),
        qualified_name: name.clone(),
        parent: None,
        file: file.to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: is_public_go(&name),
        metadata: SymbolMetadata {
            decorators: Vec::new(),
            generics,
        },
        container: None,
    }))
}

fn extract_method(node: Node<'_>, source: &str, file: &str) -> Option<Symbol> {
    let name = field_text(node, "name", source)?.to_string();
    let receiver = receiver_type(node, source);
    let qualified_name = match &receiver {
        Some(receiver) => format!("{receiver}.{name}"),
        None => name.clone(),
    };
    let signature_tokens = signature_tokens(node, source, true);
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
    let receiver_text = field_text(node, "receiver", source);
    let signature_text = function_signature_text(&name, node, source, receiver_text);
    // Go methods cannot declare their own type parameters, but a future grammar
    // may expose them; keep the same rule as functions rather than assuming.
    let generics = generic_params_field(node, "type_parameters", source);
    Some(make_symbol(SymbolParts {
        kind: SymbolKind::Method,
        name: name.clone(),
        qualified_name,
        parent: receiver,
        file: file.to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: is_public_go(&name),
        metadata: SymbolMetadata {
            decorators: Vec::new(),
            generics,
        },
        container: None,
    }))
}

fn extract_type(node: Node<'_>, source: &str, file: &str) -> Option<Symbol> {
    let name = field_text(node, "name", source)?.to_string();
    let ty = node.child_by_field_name("type");
    let kind = match ty.map(|n| n.kind()) {
        Some("struct_type") => SymbolKind::Struct,
        Some("interface_type") => SymbolKind::Interface,
        _ => SymbolKind::TypeAlias,
    };
    let signature_tokens = signature_tokens(node, source, false);
    let body_tokens = vec![Token::new("type", "type", false)];
    let type_params = field_text(node, "type_parameters", source).unwrap_or("");
    let generics = generic_params_field(node, "type_parameters", source);
    let kind_word = match kind {
        SymbolKind::Struct => "struct",
        SymbolKind::Interface => "interface",
        _ => "type",
    };
    Some(make_symbol(SymbolParts {
        kind,
        name: name.clone(),
        qualified_name: name.clone(),
        parent: None,
        file: file.to_string(),
        range: range(node),
        signature_text: format!("type {name}{type_params} {kind_word}"),
        signature_tokens,
        body_tokens,
        is_public: is_public_go(&name),
        metadata: SymbolMetadata {
            decorators: Vec::new(),
            generics,
        },
        container: None,
    }))
}

fn extract_fields(
    type_spec: Node<'_>,
    source: &str,
    file: &str,
    parent: &str,
    out: &mut Vec<Symbol>,
) {
    let Some(ty) = type_spec.child_by_field_name("type") else {
        return;
    };
    if ty.kind() != "struct_type" {
        return;
    }
    let mut type_cursor = ty.walk();
    let Some(fields) = ty
        .children(&mut type_cursor)
        .find(|child| child.kind() == "field_declaration_list")
    else {
        return;
    };
    let mut cursor = fields.walk();
    for field in fields.children(&mut cursor) {
        if field.kind() != "field_declaration" {
            continue;
        }
        let names = field_names(field, source);
        if names.is_empty() {
            // Embedded fields (`type User struct { Base }`) have no name; the
            // type itself is already part of the struct's signature.
            continue;
        }
        // Go has no declaration decorators, but a struct tag (`json:"id"`) is
        // part of the serialization contract: keep it as field metadata so a
        // tag change is a metadata/signature change.
        let decorators: Vec<String> = field_tag(field, source).into_iter().collect();
        let mut signature_tokens = Vec::new();
        if let Some(field_type) = field.child_by_field_name("type") {
            signature_tokens.extend(collect_tokens(field_type, source, &TokenOptions::NONE));
        }
        let signature_text = node_text(field, source);
        for name in names {
            out.push(make_symbol(SymbolParts {
                kind: SymbolKind::Field,
                name: name.clone(),
                qualified_name: format!("{parent}.{name}"),
                parent: Some(parent.to_string()),
                file: file.to_string(),
                range: range(field),
                signature_text: signature_text.clone(),
                signature_tokens: signature_tokens.clone(),
                body_tokens: vec![Token::new("field", "go", false)],
                is_public: is_public_go(&name),
                metadata: SymbolMetadata {
                    decorators: decorators.clone(),
                    generics: Vec::new(),
                },
                container: None,
            }));
        }
    }
}

/// The normalized struct tag (`json:"id"` including backticks), if present.
///
/// Depending on the grammar revision the tag is either the named field `tag`
/// or an unfielded `raw_string_literal` child of the field declaration.
fn field_tag(field: Node<'_>, source: &str) -> Option<String> {
    let tag = field.child_by_field_name("tag").or_else(|| {
        named_children(field)
            .into_iter()
            .find(|child| child.kind() == "raw_string_literal")
    })?;
    let text = normalized_text(tag, source);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// All names of a declaration that repeats the `name` field (`const A, B =
/// 1, 2`, `var a, b int`, `X, Y int` in a struct). Separator tokens also
/// carry the field name in the Go grammar, so filter by node kind.
fn field_names(node: Node<'_>, source: &str) -> Vec<String> {
    let mut name_nodes = Vec::new();
    let mut cursor = node.walk();
    for child in node.children_by_field_name("name", &mut cursor) {
        if matches!(
            child.kind(),
            "identifier" | "field_identifier" | "type_identifier"
        ) {
            name_nodes.push(child);
        }
    }
    name_nodes
        .into_iter()
        .map(|name| node_text(name, source))
        .filter(|name| !name.is_empty())
        .collect()
}

fn extract_values(node: Node<'_>, source: &str, file: &str, out: &mut Vec<Symbol>) {
    let is_const = node.kind() == "const_declaration";
    for child in named_children(node) {
        match child.kind() {
            "const_spec" | "var_spec" => {
                extract_value_spec(child, source, file, is_const, out);
            }
            // Grouped `var (...)` wraps its specs in a list node; grouped
            // `const (...)` exposes `const_spec` children directly.
            "var_spec_list" => {
                for spec in named_children(child) {
                    if spec.kind() == "var_spec" {
                        extract_value_spec(spec, source, file, false, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// Emit one symbol per declared name. A spec repeats the `name` field
/// (`const A, B int = 1, 2`), so looking up a single name drops every name
/// after the first.
fn extract_value_spec(
    node: Node<'_>,
    source: &str,
    file: &str,
    is_const: bool,
    out: &mut Vec<Symbol>,
) {
    let names = field_names(node, source);
    if names.is_empty() {
        return;
    }
    let ty = node.child_by_field_name("type");
    let value = node.child_by_field_name("value");
    let mut signature_tokens = Vec::new();
    if let Some(ty) = ty {
        signature_tokens.extend(collect_tokens(ty, source, &TokenOptions::SIGNATURE));
    }
    let kind = if is_const {
        SymbolKind::Const
    } else {
        SymbolKind::Var
    };
    let body_tokens = match value.or(ty) {
        Some(tokens) => collect_tokens(tokens, source, &TokenOptions::NONE),
        // A const spec may repeat the previous expression (`const (A = iota;
        // B)`): there are no value tokens to hash, so use a stable abstract
        // fingerprint instead of an empty body.
        None => abstract_value_fingerprint(kind),
    };
    let type_text = ty.map(|n| node_text(n, source)).unwrap_or_default();
    let kind_word = kind.as_str();
    for name in names {
        let signature_text = if type_text.is_empty() {
            format!("{kind_word} {name}")
        } else {
            format!("{kind_word} {name} {type_text}")
        };
        out.push(make_symbol(SymbolParts {
            kind,
            name: name.clone(),
            qualified_name: name.clone(),
            parent: None,
            file: file.to_string(),
            range: range(node),
            signature_text,
            signature_tokens: signature_tokens.clone(),
            body_tokens: body_tokens.clone(),
            is_public: is_public_go(&name),
            metadata: SymbolMetadata::default(),
            container: None,
        }));
    }
}

fn abstract_value_fingerprint(kind: SymbolKind) -> Vec<Token> {
    vec![
        Token::new("declaration", kind.as_str(), false),
        Token::new("value", "abstract", false),
    ]
}

fn signature_tokens(node: Node<'_>, source: &str, method: bool) -> Vec<Token> {
    let mut out = Vec::new();
    let mut parameter_names = Vec::new();
    if method {
        if let Some(receiver) = node.child_by_field_name("receiver") {
            collect_parameter_names(receiver, source, &mut parameter_names);
        }
    }
    if let Some(parameters) = node.child_by_field_name("parameters") {
        collect_parameter_names(parameters, source, &mut parameter_names);
    }
    let mut parameter_bindings = HashMap::new();
    insert_bindings(&mut parameter_bindings, parameter_names);

    if let Some(type_parameters) = node.child_by_field_name("type_parameters") {
        out.extend(collect_tokens(type_parameters, source, &TokenOptions::NONE));
    }
    if let Some(result) = node.child_by_field_name("result") {
        out.extend(collect_tokens(result, source, &TokenOptions::NONE));
    }
    if method {
        if let Some(receiver) = node.child_by_field_name("receiver") {
            out.extend(collect_tokens_with_local_hook(
                receiver,
                source,
                &TokenOptions::NONE,
                &mut parameter_bindings,
                |_, _| {},
            ));
        }
    }
    if let Some(parameters) = node.child_by_field_name("parameters") {
        out.extend(collect_tokens_with_local_hook(
            parameters,
            source,
            &TokenOptions::NONE,
            &mut parameter_bindings,
            |_, _| {},
        ));
    }
    out
}

fn function_signature_text(
    name: &str,
    node: Node<'_>,
    source: &str,
    receiver: Option<&str>,
) -> String {
    let type_params = field_text(node, "type_parameters", source).unwrap_or("");
    let params = field_text(node, "parameters", source).unwrap_or("()");
    let result = field_text(node, "result", source).unwrap_or("");
    let recv = receiver
        .map(|receiver| format!("{receiver} "))
        .unwrap_or_default();
    if result.is_empty() {
        format!("func {recv}{name}{type_params}{params}")
    } else {
        format!("func {recv}{name}{type_params}{params} {result}")
    }
}

fn local_names(function_node: Node<'_>, source: &str) -> HashMap<String, String> {
    let mut names = Vec::new();
    if let Some(receiver) = function_node.child_by_field_name("receiver") {
        collect_parameter_names(receiver, source, &mut names);
    }
    if let Some(parameters) = function_node.child_by_field_name("parameters") {
        collect_parameter_names(parameters, source, &mut names);
    }
    if let Some(body) = function_node.child_by_field_name("body") {
        collect_declaration_bindings(body, source, &mut names);
    }
    canonicalize(names)
}

fn collect_parameter_names(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    match node.kind() {
        "parameter_declaration" | "variadic_parameter_declaration" => {
            for child in named_children(node) {
                if child.kind() == "identifier" {
                    push_name(child, source, names);
                }
            }
        }
        "parameter_list" => {
            for child in named_children(node) {
                collect_parameter_names(child, source, names);
            }
        }
        _ => {}
    }
}

fn collect_declaration_bindings(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    match node.kind() {
        "short_var_declaration" | "range_clause" => {
            if let Some(left) = node.child_by_field_name("left") {
                collect_identifiers(left, source, names);
            }
        }
        "var_spec" | "const_spec" => {
            names.extend(field_names(node, source));
        }
        _ => {}
    }
    for child in named_children(node) {
        collect_declaration_bindings(child, source, names);
    }
}

fn collect_identifiers(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    if node.kind() == "identifier" {
        push_name(node, source, names);
        return;
    }
    for child in named_children(node) {
        collect_identifiers(child, source, names);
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

fn receiver_type(node: Node<'_>, source: &str) -> Option<String> {
    let receiver = node.child_by_field_name("receiver")?;
    for child in named_children(receiver) {
        if matches!(
            child.kind(),
            "parameter_declaration" | "variadic_parameter_declaration"
        ) {
            if let Some(ty) = child.child_by_field_name("type") {
                return find_type_identifier(ty, source);
            }
        }
    }
    None
}

fn find_type_identifier(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() == "type_identifier" {
        return Some(node_text(node, source));
    }
    for child in named_children(node) {
        if let Some(found) = find_type_identifier(child, source) {
            return Some(found);
        }
    }
    None
}

fn named_children(node: Node<'_>) -> Vec<Node<'_>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|child| child.is_named())
        .collect()
}

// ---------------------------------------------------------------------------
// Adapter registration
// ---------------------------------------------------------------------------

pub(crate) struct GoAdapter;

impl LanguageAdapter for GoAdapter {
    fn language(&self) -> Language {
        Language::Go
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_go::LANGUAGE.into()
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
    interfaces: Support::Full,
    enums: Support::NotApplicable,
    type_aliases: Support::Full,
    constructors: Support::NotApplicable,
    fields: Support::Full,
    constants: Support::Full,
    // The `package` clause is the module declaration; it is reported as a
    // module symbol and is deliberately not a scope.
    modules: Support::Full,
    macros: Support::NotApplicable,
    // Struct tags are kept as field metadata, but Go has no decorators.
    decorators: Support::NotApplicable,
    generics: Support::Full,
    containers: Support::NotApplicable,
};
