//! C adapter over the shared C-like engine.
//!
//! C declarations are mostly C/C++ declarator shapes: file-scope
//! `declaration` nodes are expanded into one symbol per declarator (constants
//! and globals), and the ordinary classification path covers functions,
//! structs/unions, enums and fields.

use cdiff_core::model::{Container, Language, SymbolKind};
use tree_sitter::Node;

use crate::clike::{
    self, abstract_body, c_family_declaration, contains_kind, declarator_text, field_children,
    named_children, qualify, signature_body_fingerprint, split_qualified, ClikeSpec, Extra, Parent,
    Walker,
};
use crate::common::{
    collect_tokens, field_text, node_text, normalized_text, range, SymbolParts, TokenOptions,
};
use crate::{Capabilities, LanguageAdapter, Support};

pub(crate) struct CAdapter;

impl LanguageAdapter for CAdapter {
    fn language(&self) -> Language {
        Language::C
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_c::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&CSpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

struct CSpec;

impl ClikeSpec for CSpec {
    type State = ();

    fn language(&self) -> Language {
        Language::C
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_c::LANGUAGE.into()
    }

    fn classify(&self, node: Node<'_>, _source: &str, parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "function_definition" => Some(SymbolKind::Function),
            "field_declaration" if parent_is_type => Some(SymbolKind::Field),
            "struct_specifier" | "union_specifier"
                if node.child_by_field_name("body").is_some() =>
            {
                Some(SymbolKind::Struct)
            }
            "enum_specifier" if node.child_by_field_name("body").is_some() => {
                Some(SymbolKind::Enum)
            }
            _ => None,
        }
    }

    fn should_recurse(&self, kind: &str) -> bool {
        matches!(kind, "linkage_specification")
    }

    fn item_override(
        &self,
        walker: &mut Walker<'_, Self>,
        node: Node<'_>,
        parent: Option<&Parent>,
        container: Option<&Container>,
        extra: Extra,
    ) -> bool {
        if preprocessor_item(walker, node, parent, container, extra.clone()) {
            return true;
        }
        match node.kind() {
            "declaration" if !parent.map(|parent| parent.is_type).unwrap_or(false) => {
                c_family_declaration(walker, node, parent, container, extra);
                true
            }
            "type_definition" => {
                extract_typedefs(walker, node, parent, container, extra);
                walker.walk_children(node, parent, container);
                true
            }
            _ => false,
        }
    }

    fn declaration_name(&self, node: Node<'_>, source: &str) -> Option<(String, Option<String>)> {
        if matches!(
            node.kind(),
            "function_definition" | "field_declaration" | "declaration" | "type_definition"
        ) {
            let declarator = node.child_by_field_name("declarator")?;
            let text = declarator_text(declarator, source)?;
            return Some(split_qualified(&text));
        }
        field_text(node, "name", source).map(split_qualified)
    }

    fn attributes(&self, node: Node<'_>, source: &str) -> Vec<String> {
        attribute_texts(node, source)
    }

    fn visibility(&self, _state: &(), _node: Node<'_>, _kind: SymbolKind, header: &str) -> bool {
        !header.contains("static ")
    }
}

/// Handle a preprocessor directive: extract a macro definition, or walk a
/// conditional branch with its condition on the branch stack.
pub(super) fn preprocessor_item<S: ClikeSpec>(
    walker: &mut Walker<'_, S>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) -> bool {
    match node.kind() {
        "preproc_def" | "preproc_function_def" => {
            extract_macro(walker, node, parent, container, extra);
            true
        }
        "preproc_if" | "preproc_ifdef" | "preproc_elif" | "preproc_elifdef" | "preproc_else" => {
            match preprocessor_label(node, walker.source()) {
                Some(label) => walker.with_branch(label, |walker| {
                    walker.walk_children(node, parent, container);
                }),
                None => walker.walk_children(node, parent, container),
            }
            true
        }
        _ => false,
    }
}

fn preprocessor_label(node: Node<'_>, source: &str) -> Option<String> {
    let directive = node_text(node, source)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_string();
    let detail = match node.kind() {
        "preproc_if" | "preproc_elif" => node
            .child_by_field_name("condition")
            .map(|condition| normalized_text(condition, source)),
        "preproc_ifdef" | "preproc_elifdef" => node
            .child_by_field_name("name")
            .map(|name| node_text(name, source)),
        "preproc_else" => Some(String::new()),
        _ => None,
    }?;
    Some(if detail.is_empty() {
        directive
    } else {
        format!("{directive} {detail}")
    })
}

fn extract_macro<S: ClikeSpec>(
    walker: &mut Walker<'_, S>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let source = walker.source();
    let Some(name) = field_text(node, "name", source).map(str::to_string) else {
        return;
    };
    let parameters = node.child_by_field_name("parameters");
    let value = node.child_by_field_name("value");
    let mut signature_tokens = Vec::new();
    if let Some(parameters) = parameters {
        signature_tokens.extend(collect_tokens(parameters, source, &TokenOptions::NONE));
    }
    let signature_text = match parameters {
        Some(parameters) => format!("#define {name}{}", node_text(parameters, source)),
        None => format!("#define {name}"),
    };
    let body_tokens = value
        .map(|value| collect_tokens(value, source, &TokenOptions::NONE))
        .unwrap_or_else(abstract_body);
    let parent_name = parent.map(|parent| parent.name.clone());
    let qualified_name = qualify(parent_name.as_deref(), &name);
    let mut decorators = extra.decorators;
    decorators.extend(walker.attributes(node));
    walker.push_symbol(SymbolParts {
        kind: SymbolKind::Macro,
        name,
        qualified_name,
        parent: parent_name,
        file: walker.file().to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: true,
        metadata: cdiff_core::model::SymbolMetadata {
            decorators,
            generics: extra.generics,
        },
        container: container.map(|container| container.id.clone()),
    });
}

/// Extract one symbol per `typedef` declarator. Multiple declarators share a
/// `type_definition` node, and each declarator can be a function pointer, an
/// array or a function type.
pub(super) fn extract_typedefs<S: ClikeSpec>(
    walker: &mut Walker<'_, S>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let source = walker.source();
    let type_node = node.child_by_field_name("type");
    let declarators = field_children(node, "declarator");
    let mut decorators = extra.decorators;
    decorators.extend(walker.attributes(node));
    let parent_name = parent.map(|parent| parent.name.clone());
    let is_public = walker.symbol_is_public(node, SymbolKind::TypeAlias);
    for declarator in declarators {
        let Some(declaration_text) = declarator_text(declarator, source) else {
            continue;
        };
        let declaration_text = declaration_text.trim();
        if declaration_text.is_empty() {
            continue;
        }
        let (name, explicit_parent) = split_qualified(declaration_text);
        let mut signature_tokens = Vec::new();
        let type_text = match type_node {
            Some(type_node) => {
                signature_tokens.extend(collect_tokens(type_node, source, &TokenOptions::NONE));
                node_text(type_node, source)
            }
            None => String::new(),
        };
        signature_tokens.extend(collect_tokens(declarator, source, &TokenOptions::NONE));
        let declarator_source = node_text(declarator, source);
        let signature_text = format!("typedef {type_text} {declarator_source}")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let body_tokens = signature_body_fingerprint(&signature_tokens, &name);
        let parent_name = explicit_parent.clone().or_else(|| parent_name.clone());
        walker.push_symbol(SymbolParts {
            kind: SymbolKind::TypeAlias,
            name: name.clone(),
            qualified_name: qualify(parent_name.as_deref(), &name),
            parent: parent_name,
            file: walker.file().to_string(),
            range: range(node),
            signature_text,
            signature_tokens,
            body_tokens,
            is_public,
            metadata: cdiff_core::model::SymbolMetadata {
                decorators: decorators.clone(),
                generics: extra.generics.clone(),
            },
            container: container.map(|container| container.id.clone()),
        });
    }
}

/// Standard (`[[...]]`), GNU (`__attribute__((...))`) and alignment attributes.
pub(super) fn attribute_texts(node: Node<'_>, source: &str) -> Vec<String> {
    let mut out = Vec::new();
    for child in named_children(node) {
        match child.kind() {
            "attribute_declaration" | "attribute_specifier" => {
                out.push(normalized_text(child, source));
            }
            "type_qualifier" if contains_kind(child, "alignas_qualifier") => {
                out.push(normalized_text(child, source));
            }
            _ => {}
        }
    }
    out
}

const CAPABILITIES: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::NotApplicable,
    classes: Support::Full,
    interfaces: Support::NotApplicable,
    enums: Support::Full,
    // Single and multiple typedef declarators are extracted, including
    // function pointers, arrays and function types.
    type_aliases: Support::Full,
    constructors: Support::NotApplicable,
    fields: Support::Full,
    // Only `const`/initialized file-scope declarations are extracted;
    // uninitialized non-const globals are skipped.
    constants: Support::Partial,
    modules: Support::NotApplicable,
    macros: Support::Full,
    decorators: Support::Full,
    generics: Support::NotApplicable,
    containers: Support::NotApplicable,
};
