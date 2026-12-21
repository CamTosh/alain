use std::collections::HashMap;

use cdiff_core::hash::{hash_identity, hash_tokens, shingles};
use cdiff_core::model::{
    Container, ContainerKind, ContainerOrigin, SourceRange, Symbol, SymbolKind, SymbolMetadata,
    Token,
};
use tree_sitter::Node;

pub struct TokenOptions {
    pub replace_identifiers: bool,
    pub skip_kinds: &'static [&'static str],
}

impl TokenOptions {
    pub const NONE: Self = Self {
        replace_identifiers: false,
        skip_kinds: &[],
    };

    pub const SIGNATURE: Self = Self {
        replace_identifiers: true,
        skip_kinds: &[],
    };
}

pub fn collect_tokens(node: Node<'_>, source: &str, options: &TokenOptions) -> Vec<Token> {
    collect_tokens_with_local_hook(node, source, options, &mut HashMap::new(), |_, _| {})
}

pub fn collect_tokens_with_local_hook<F>(
    node: Node<'_>,
    source: &str,
    options: &TokenOptions,
    locals: &mut HashMap<String, String>,
    mut on_node: F,
) -> Vec<Token>
where
    F: FnMut(Node<'_>, &mut HashMap<String, String>),
{
    let mut out = Vec::new();
    collect_into_with_hook(node, source, options, locals, &mut on_node, &mut out);
    strip_trailing_commas(&mut out);
    out
}

pub fn insert_bindings(locals: &mut HashMap<String, String>, names: Vec<String>) {
    for name in names {
        let next = locals.len();
        locals.entry(name).or_insert_with(|| format!("$v{next}"));
    }
}

fn collect_into_with_hook<F>(
    node: Node<'_>,
    source: &str,
    options: &TokenOptions,
    locals: &mut HashMap<String, String>,
    on_node: &mut F,
    out: &mut Vec<Token>,
) where
    F: FnMut(Node<'_>, &mut HashMap<String, String>),
{
    on_node(node, locals);
    let kind = node.kind();
    if is_comment(kind) || options.skip_kinds.contains(&kind) {
        return;
    }

    if is_atomic(kind) {
        if let Some(text) = atomic_text(kind, node, source) {
            out.push(Token::new(kind, text, is_ident_kind(kind)));
        }
        return;
    }

    if node.child_count() == 0 {
        if let Ok(text) = node.utf8_text(source.as_bytes()) {
            let text = text.trim();
            if !text.is_empty() {
                let text = if options.replace_identifiers && kind == "identifier" {
                    "$param".to_string()
                } else if kind == "identifier" && !is_non_binding_identifier(node) {
                    locals
                        .get(text)
                        .cloned()
                        .unwrap_or_else(|| text.to_string())
                } else {
                    text.to_string()
                };
                out.push(Token::new(kind, text, is_ident_kind(kind)));
            }
        }
        return;
    }

    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_into_with_hook(child, source, options, locals, on_node, out);
    }
}

fn strip_trailing_commas(tokens: &mut Vec<Token>) {
    if tokens.len() < 2 {
        return;
    }
    let mut out = Vec::with_capacity(tokens.len());
    for (idx, token) in tokens.iter().enumerate() {
        if token.text.as_ref() == ","
            && tokens
                .get(idx + 1)
                .map(|next| matches!(next.text.as_ref(), ")" | "]" | "}"))
                .unwrap_or(false)
        {
            continue;
        }
        out.push(token.clone());
    }
    *tokens = out;
}

fn is_non_binding_identifier(node: Node<'_>) -> bool {
    let Some(parent) = node.parent() else {
        return false;
    };
    if parent.kind() == "attribute" {
        if let Some(attribute) = parent.child_by_field_name("attribute") {
            if attribute.start_byte() == node.start_byte()
                && attribute.end_byte() == node.end_byte()
            {
                return true;
            }
        }
    }
    if parent.kind() == "keyword_argument" {
        if let Some(name) = parent.child_by_field_name("name") {
            if name.start_byte() == node.start_byte() && name.end_byte() == node.end_byte() {
                return true;
            }
        }
    }
    let mut ancestor = Some(parent);
    while let Some(current) = ancestor {
        if matches!(current.kind(), "type" | "return_type") {
            return true;
        }
        ancestor = current.parent();
    }
    false
}

pub fn node_text(node: Node<'_>, source: &str) -> String {
    node.utf8_text(source.as_bytes())
        .unwrap_or("")
        .trim()
        .to_string()
}

pub fn range(node: Node<'_>) -> SourceRange {
    let start = node.start_position();
    let end = node.end_position();
    // A node that ends at column 0 on the next line ends at the end of the
    // previous line; reporting the next line would make one-line macros and
    // directives swallow their following line (and hunk clipping with them).
    let end_line = if end.column == 0 && end.row > 0 {
        end.row
    } else {
        end.row + 1
    };
    SourceRange {
        start_line: (start.row + 1) as u32,
        start_column: (start.column + 1) as u32,
        end_line: end_line as u32,
        end_column: (end.column + 1) as u32,
    }
}

pub struct SymbolParts {
    pub kind: SymbolKind,
    pub name: String,
    pub qualified_name: String,
    pub parent: Option<String>,
    pub file: String,
    pub range: SourceRange,
    pub signature_text: String,
    pub signature_tokens: Vec<Token>,
    pub body_tokens: Vec<Token>,
    pub is_public: bool,
    pub metadata: SymbolMetadata,
    pub container: Option<String>,
}

pub fn make_symbol(parts: SymbolParts) -> Symbol {
    let mut signature_text = parts.signature_text;
    if !parts.metadata.decorators.is_empty() {
        let decorators = parts.metadata.decorators.join(" ");
        if !signature_text.starts_with(&decorators) {
            signature_text = format!("{decorators} {signature_text}");
        }
    }
    let signature_hash = hash_tokens(
        &format!("sig:{}:{}", parts.kind.as_str(), parts.metadata.canonical()),
        &parts.signature_tokens,
    );
    let body_hash = hash_tokens(&format!("body:{}", parts.kind.as_str()), &parts.body_tokens);
    let identity_hash = hash_identity(
        parts.kind.as_str(),
        &parts.name,
        &signature_hash,
        &body_hash,
    );
    let shingles = shingles(&parts.body_tokens, 3);
    let id = format!(
        "sym_{}",
        short_hash(&format!(
            "{}:{}:{}",
            parts.file, parts.qualified_name, parts.range.start_line
        ))
    );
    Symbol {
        id,
        kind: parts.kind,
        name: parts.name,
        qualified_name: parts.qualified_name,
        parent: parts.parent,
        metadata: parts.metadata,
        container: parts.container,
        file: parts.file,
        range: parts.range,
        signature_text,
        signature_tokens: parts.signature_tokens,
        body_tokens: parts.body_tokens,
        signature_hash,
        body_hash,
        identity_hash,
        shingles,
        is_public: parts.is_public,
        branch: None,
        parse_quality: cdiff_core::model::ParseQuality::Ok,
    }
}

/// Normalize source text for the metadata fields: trim and collapse runs of
/// whitespace. Metadata is part of the signature hash, so formatting-only
/// changes must not change it.
pub fn normalized_text(node: Node<'_>, source: &str) -> String {
    node_text(node, source)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Decorator/annotation/attribute text in source order.
pub fn metadata_texts(nodes: &[Node<'_>], source: &str) -> Vec<String> {
    nodes
        .iter()
        .map(|node| normalized_text(*node, source))
        .filter(|text| !text.is_empty())
        .collect()
}

/// Generic/type parameters as individual entries, without the angle brackets.
///
/// Every grammar we use makes each parameter a named child of the parameter
/// list, so a single generic traversal covers TS, Python (PEP 695), Go, Rust,
/// Java, C#, Swift and C++.
pub fn generic_params(node: Option<Node<'_>>, source: &str) -> Vec<String> {
    let Some(node) = node else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.is_named() {
            let text = normalized_text(child, source);
            if !text.is_empty() {
                out.push(text);
            }
        }
    }
    if out.is_empty() {
        let text = normalized_text(node, source);
        let trimmed = text
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub fn generic_params_field(node: Node<'_>, field: &str, source: &str) -> Vec<String> {
    generic_params(node.child_by_field_name(field), source)
}

/// Build a container from the pieces the language adapters already have.
#[allow(clippy::too_many_arguments)]
/// Drop declarations that are reported twice by the same file, which happens
/// when mutually exclusive preprocessor branches declare the same thing (a
/// common C/C++ pattern). Two overloads differ in signature and are kept.
pub fn dedupe_symbols(symbols: &mut Vec<Symbol>) {
    if symbols.len() < 2 {
        return;
    }
    let mut seen_overloads = std::collections::HashSet::new();
    let mut seen_declarations = std::collections::HashSet::new();
    symbols.retain(|symbol| {
        // Only callables can legitimately repeat the same qualified name
        // (overloads); for other declarations two equal names in one scope are
        // preprocessor alternatives or a redefinition, so keep the first.
        if matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method) {
            seen_overloads.insert((
                symbol.kind,
                symbol.name.clone(),
                symbol.qualified_name.clone(),
                symbol.file.clone(),
                symbol.container.clone(),
                symbol.signature_hash,
                symbol.body_hash,
            ))
        } else {
            // The qualified name encodes the scope. Preprocessor branch
            // alternatives legitimately share it, so branch is part of the key.
            seen_declarations.insert((
                symbol.kind,
                symbol.qualified_name.clone(),
                symbol.file.clone(),
                symbol.branch.clone(),
            ))
        }
    });
}

/// Same as [`dedupe_symbols`], for containers. Two preprocessor alternatives
/// that declare the same namespace/impl are one logical container.
pub fn dedupe_containers(containers: &mut Vec<Container>) {
    if containers.len() < 2 {
        return;
    }
    let mut seen = std::collections::HashSet::new();
    containers.retain(|container| {
        seen.insert((
            container.kind,
            container.name.clone(),
            container.qualified_name.clone(),
            container.file.clone(),
            container.parent.clone(),
            container.origin_label(),
            container.signature_hash,
        ))
    });
}

pub fn make_container(
    kind: ContainerKind,
    name: impl Into<String>,
    origin: ContainerOrigin,
    parent: Option<&Container>,
    file: &str,
    range: SourceRange,
    is_public: bool,
) -> Container {
    Container::new(kind, name, origin, parent, file, range, is_public)
}

pub fn short_hash(input: &str) -> String {
    let hash = blake3::hash(input.as_bytes());
    hash.to_hex()[..12].to_string()
}

pub fn field_text<'a>(node: Node<'_>, field: &str, source: &'a str) -> Option<&'a str> {
    node.child_by_field_name(field)
        .and_then(|n| n.utf8_text(source.as_bytes()).ok())
}

pub fn is_public_python(_node: Node<'_>, name: &str) -> bool {
    !name.starts_with('_')
}

pub fn is_public_go(name: &str) -> bool {
    name.chars()
        .next()
        .map(|c| c.is_uppercase())
        .unwrap_or(false)
}

fn is_comment(kind: &str) -> bool {
    matches!(kind, "comment" | "line_comment" | "block_comment")
}

fn is_atomic(kind: &str) -> bool {
    matches!(
        kind,
        "string"
            | "template_string"
            | "regex"
            | "interpreted_string_literal"
            | "raw_string_literal"
            | "rune_literal"
            | "char_literal"
            | "jsx_text"
    )
}

fn atomic_text(kind: &str, node: Node<'_>, source: &str) -> Option<String> {
    let text = node.utf8_text(source.as_bytes()).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    Some(match kind {
        "string" | "interpreted_string_literal" | "char_literal" | "rune_literal" => {
            normalize_quoted(text)
        }
        _ => text.to_string(),
    })
}

fn normalize_quoted(text: &str) -> String {
    for quote in ["\"\"\"", "'''", "\"", "'", "`"] {
        if text.len() >= quote.len() * 2 && text.starts_with(quote) && text.ends_with(quote) {
            return text[quote.len()..text.len() - quote.len()].to_string();
        }
    }
    text.to_string()
}

fn is_ident_kind(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "property_identifier"
            | "field_identifier"
            | "type_identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern"
            | "package_identifier"
            | "namespace_identifier"
            | "self"
            | "this"
            | "super"
            | "true"
            | "false"
            | "null"
            | "undefined"
            | "none"
            | "nil"
    )
}

/// First syntax error (or missing token) position, 1-based, for a degraded
/// parse warning. Returns `None` when the tree parses cleanly.
pub fn first_syntax_error(root: Node<'_>) -> Option<(u32, u32)> {
    fn visit(node: Node<'_>) -> Option<(u32, u32)> {
        if node.is_error() || node.is_missing() {
            let position = node.start_position();
            return Some((position.row as u32 + 1, position.column as u32 + 1));
        }
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if let Some(found) = visit(child) {
                return Some(found);
            }
        }
        None
    }
    root.has_error().then(|| visit(root)).flatten()
}
