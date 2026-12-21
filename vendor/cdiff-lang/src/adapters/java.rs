//! Java adapter over the shared C-like engine.
//!
//! Java declarations map onto the generic path; the custom extraction is for
//! the multi-declarator field/constant form (`int a, b = 1;`), the `package` /
//! `module` declaration symbols, and annotations living under a `modifiers`
//! node.

use cdiff_core::model::{Container, Language, SymbolKind, SymbolMetadata, Token};
use tree_sitter::Node;

use crate::clike::{
    self, child_by_kind, declarator_text, field_children, named_children, qualify,
    signature_body_fingerprint, split_qualified, ClikeSpec, Extra, Parent, Walker,
};
use crate::common::{
    collect_tokens, field_text, generic_params_field, node_text, normalized_text, range,
    SymbolParts, TokenOptions,
};
use crate::{Capabilities, LanguageAdapter, Support};

pub(crate) struct JavaAdapter;

impl LanguageAdapter for JavaAdapter {
    fn language(&self) -> Language {
        Language::Java
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_java::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&JavaSpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

struct JavaSpec;

impl ClikeSpec for JavaSpec {
    type State = ();

    fn language(&self) -> Language {
        Language::Java
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_java::LANGUAGE.into()
    }

    fn classify(&self, node: Node<'_>, _source: &str, _parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "class_declaration" | "record_declaration" => Some(SymbolKind::Class),
            "interface_declaration" | "annotation_type_declaration" => Some(SymbolKind::Interface),
            "enum_declaration" => Some(SymbolKind::Enum),
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration" => Some(SymbolKind::Method),
            "field_declaration" => Some(SymbolKind::Field),
            _ => None,
        }
    }

    fn should_recurse(&self, kind: &str) -> bool {
        matches!(kind, "enum_body_declarations")
    }

    fn item_override(
        &self,
        walker: &mut Walker<'_, Self>,
        node: Node<'_>,
        parent: Option<&Parent>,
        container: Option<&Container>,
        extra: Extra,
    ) -> bool {
        match node.kind() {
            "field_declaration" | "constant_declaration"
                if parent.map(|parent| parent.is_type).unwrap_or(false) =>
            {
                fields(walker, node, parent, container, extra);
                true
            }
            "package_declaration" | "module_declaration" => {
                module_symbol(walker, node);
                true
            }
            _ => false,
        }
    }

    fn declaration_name(&self, node: Node<'_>, source: &str) -> Option<(String, Option<String>)> {
        if node.kind() == "field_declaration" {
            let declarator = node.child_by_field_name("declarator")?;
            return Some((declarator_text(declarator, source)?, None));
        }
        field_text(node, "name", source).map(split_qualified)
    }

    fn attributes(&self, node: Node<'_>, source: &str) -> Vec<String> {
        let Some(modifiers) = child_by_kind(node, "modifiers") else {
            return Vec::new();
        };
        named_children(modifiers)
            .into_iter()
            .filter(|child| matches!(child.kind(), "marker_annotation" | "annotation"))
            .map(|child| normalized_text(child, source))
            .collect()
    }

    fn generics(&self, node: Node<'_>, source: &str) -> Vec<String> {
        generic_params_field(node, "type_parameters", source)
    }

    fn visibility(&self, _state: &(), _node: Node<'_>, _kind: SymbolKind, header: &str) -> bool {
        header.contains("public ")
    }
}

/// `package com.example;` / `module name { ... }` are module declarations.
fn module_symbol(walker: &mut Walker<'_, JavaSpec>, node: Node<'_>) {
    let name_node = if node.kind() == "package_declaration" {
        child_by_kind(node, "scoped_identifier")
    } else {
        node.child_by_field_name("name")
    };
    let Some(name_node) = name_node else {
        return;
    };
    let name = normalized_text(name_node, walker.source());
    if name.is_empty() {
        return;
    }
    let signature_tokens = walker.header_tokens(node, None);
    let signature_text = walker.header_text(node);
    walker.push_symbol(SymbolParts {
        kind: SymbolKind::Module,
        name: name.clone(),
        qualified_name: name,
        parent: None,
        file: walker.file().to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens: vec![Token::new("type", "module", false)],
        is_public: true,
        metadata: SymbolMetadata::default(),
        container: None,
    });
}

/// One symbol per field declarator; `static final` (and interface) fields are
/// constants.
fn fields(
    walker: &mut Walker<'_, JavaSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let modifiers = child_by_kind(node, "modifiers");
    let modifier_text = modifiers
        .map(|modifiers| node_text(modifiers, walker.source()))
        .unwrap_or_default();
    let has_modifier = |modifier: &str| {
        modifier_text
            .split_whitespace()
            .any(|word| word == modifier)
    };
    let is_interface_constant = node.kind() == "constant_declaration";
    let is_const = is_interface_constant || (has_modifier("static") && has_modifier("final"));
    let is_public = modifier_text
        .split_whitespace()
        .any(|word| word == "public")
        || is_interface_constant;
    let kind = if is_const {
        SymbolKind::Const
    } else {
        SymbolKind::Field
    };
    let mut decorators = extra.decorators;
    decorators.extend(walker.attributes(node));
    let signature_tokens = walker.header_tokens(node, None);
    let signature_text = walker.header_text(node);
    let parent_name = parent.map(|parent| parent.name.clone());
    for declarator in field_children(node, "declarator") {
        let Some(name_node) = declarator.child_by_field_name("name") else {
            continue;
        };
        let name = node_text(name_node, walker.source());
        if name.is_empty() {
            continue;
        }
        let value = declarator.child_by_field_name("value");
        let body_tokens = match (kind, value) {
            (SymbolKind::Const, Some(value)) => {
                collect_tokens(value, walker.source(), &TokenOptions::NONE)
            }
            _ => signature_body_fingerprint(&signature_tokens, &name),
        };
        let qualified_name = qualify(parent_name.as_deref(), &name);
        walker.push_symbol(SymbolParts {
            kind,
            name: name.clone(),
            qualified_name,
            parent: parent_name.clone(),
            file: walker.file().to_string(),
            range: range(declarator),
            signature_text: signature_text.clone(),
            signature_tokens: signature_tokens.clone(),
            body_tokens,
            is_public,
            metadata: SymbolMetadata {
                decorators: decorators.clone(),
                generics: Vec::new(),
            },
            container: container.map(|container| container.id.clone()),
        });
    }
}

const CAPABILITIES: Capabilities = Capabilities {
    // Java has no free functions: callables are `method_declaration`s and are
    // reported as methods. The functions column means "callables extracted".
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::Full,
    enums: Support::Full,
    type_aliases: Support::NotApplicable,
    constructors: Support::Full,
    fields: Support::Full,
    constants: Support::Full,
    modules: Support::Full,
    macros: Support::NotApplicable,
    decorators: Support::Full,
    generics: Support::Full,
    containers: Support::NotApplicable,
};
