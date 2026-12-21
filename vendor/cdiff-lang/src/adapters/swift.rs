//! Swift adapter over the shared C-like engine.
//!
//! Swift uses one `class_declaration` node for class/struct/enum/extension,
//! selected by its `declaration_kind` field. Extensions are containers; `init`
//! and `subscript` are methods with synthetic names; file-scope `let`/`var` are
//! constants/globals.

use cdiff_core::model::{Container, ContainerKind, ContainerOrigin, Language, SymbolKind, Token};
use tree_sitter::Node;

use crate::clike::{
    self, base_type_name, child_by_kind, named_children, split_qualified, ClikeSpec, Extra, Parent,
    Walker,
};
use crate::common::{
    collect_tokens, field_text, generic_params, node_text, range, SymbolParts, TokenOptions,
};
use crate::{Capabilities, LanguageAdapter, Support};

pub(crate) struct SwiftAdapter;

impl LanguageAdapter for SwiftAdapter {
    fn language(&self) -> Language {
        Language::Swift
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_swift::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&SwiftSpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

struct SwiftSpec;

impl ClikeSpec for SwiftSpec {
    type State = ();

    fn language(&self) -> Language {
        Language::Swift
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_swift::LANGUAGE.into()
    }

    fn classify(&self, node: Node<'_>, source: &str, parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "class_declaration" => match field_text(node, "declaration_kind", source) {
                Some("struct") => Some(SymbolKind::Struct),
                Some("enum") => Some(SymbolKind::Enum),
                Some("extension") => None,
                _ => Some(SymbolKind::Class),
            },
            "protocol_declaration" => Some(SymbolKind::Interface),
            "typealias_declaration" => Some(SymbolKind::TypeAlias),
            "macro_declaration" => Some(SymbolKind::Macro),
            "function_declaration" => Some(if parent_is_type {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            }),
            "init_declaration" | "subscript_declaration" | "protocol_function_declaration" => {
                Some(SymbolKind::Method)
            }
            "property_declaration" => {
                if parent_is_type {
                    Some(SymbolKind::Field)
                } else if swift_property_is_let(node, source) {
                    Some(SymbolKind::Const)
                } else {
                    Some(SymbolKind::Var)
                }
            }
            _ => None,
        }
    }

    fn should_recurse(&self, _kind: &str) -> bool {
        false
    }

    fn item_override(
        &self,
        walker: &mut Walker<'_, Self>,
        node: Node<'_>,
        _parent: Option<&Parent>,
        container: Option<&Container>,
        _extra: Extra,
    ) -> bool {
        if node.kind() == "class_declaration"
            && field_text(node, "declaration_kind", walker.source()) == Some("extension")
        {
            extension(walker, node, container);
            return true;
        }
        if node.kind() == "macro_declaration" {
            extract_macro(walker, node, _parent, container, _extra);
            return true;
        }
        false
    }

    fn declaration_name(&self, node: Node<'_>, source: &str) -> Option<(String, Option<String>)> {
        match node.kind() {
            "init_declaration" => Some(("init".to_string(), None)),
            "subscript_declaration" => Some(("subscript".to_string(), None)),
            "typealias_declaration" => {
                field_text(node, "name", source).map(|name| (name.to_string(), None))
            }
            "macro_declaration" => named_children(node)
                .into_iter()
                .find(|child| child.kind() == "simple_identifier")
                .map(|name| (node_text(name, source), None)),
            _ => field_text(node, "name", source).map(split_qualified),
        }
    }

    fn attributes(&self, node: Node<'_>, source: &str) -> Vec<String> {
        let Some(modifiers) = child_by_kind(node, "modifiers") else {
            return Vec::new();
        };
        named_children(modifiers)
            .into_iter()
            .filter(|child| child.kind() == "attribute")
            .map(|child| node_text(child, source))
            .collect()
    }

    fn generics(&self, node: Node<'_>, source: &str) -> Vec<String> {
        generic_params(child_by_kind(node, "type_parameters"), source)
    }

    fn visibility(&self, _state: &(), _node: Node<'_>, _kind: SymbolKind, header: &str) -> bool {
        header.contains("public ") || header.contains("open ")
    }

    fn value_tokens(&self, node: Node<'_>, source: &str) -> Option<Vec<Token>> {
        node.child_by_field_name("value")
            .map(|value| collect_tokens(value, source, &TokenOptions::NONE))
    }

    fn collects_params(&self) -> bool {
        false
    }
}

/// `@attached`/`@freestanding macro Name(...) = #externalMacro(...)`: a macro
/// declaration. The external definition is the body; the header (attributes,
/// parameters and return type) is the signature.
fn extract_macro(
    walker: &mut Walker<'_, SwiftSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let source = walker.source();
    let Some(name_node) = named_children(node)
        .into_iter()
        .find(|child| child.kind() == "simple_identifier")
    else {
        return;
    };
    let name = node_text(name_node, source);
    if name.is_empty() {
        return;
    }
    let definition = node.child_by_field_name("definition");
    let mut signature_tokens = walker.header_tokens(node, definition);
    signature_tokens.retain(|token| token.text.as_ref() != name);
    let signature_text = match definition {
        Some(definition) => source[node.start_byte()..definition.start_byte()]
            .trim()
            .trim_end_matches('=')
            .trim()
            .to_string(),
        None => node_text(node, source),
    };
    let body_tokens = definition
        .map(|definition| collect_tokens(definition, source, &TokenOptions::NONE))
        .unwrap_or_default();
    let parent_name = parent.map(|parent| parent.name.clone());
    let mut decorators = extra.decorators;
    decorators.extend(walker.attributes(node));
    let mut generics = extra.generics;
    generics.extend(walker.generics(node));
    let is_public = signature_text.contains("public ") || signature_text.contains("open ");
    walker.push_symbol(SymbolParts {
        kind: SymbolKind::Macro,
        name: name.clone(),
        qualified_name: crate::clike::qualify(parent_name.as_deref(), &name),
        parent: parent_name,
        file: walker.file().to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public,
        metadata: cdiff_core::model::SymbolMetadata {
            decorators,
            generics,
        },
        container: container.map(|container| container.id.clone()),
    });
}

/// `extension Target { ... }`: an `Extension` container; its members are
/// attributed to the target type, not to a synthetic symbol.
fn extension(walker: &mut Walker<'_, SwiftSpec>, node: Node<'_>, container: Option<&Container>) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let target = base_type_name(name_node, walker.source());
    if target.is_empty() {
        return;
    }
    let body = node.child_by_field_name("body");
    let signature_tokens = walker.header_tokens(node, body);
    let signature_text = walker.header_text(node);
    let extension = walker
        .make_container(
            ContainerKind::Extension,
            target.clone(),
            ContainerOrigin::Unspecified,
            container,
            range(node),
            true,
        )
        .with_signature(signature_text, signature_tokens);
    let extension = walker.push_container(extension);
    if let Some(body) = body {
        let child_parent = Parent {
            name: target,
            is_type: true,
        };
        walker.walk_children(body, Some(&child_parent), Some(&extension));
    }
}

fn swift_property_is_let(node: Node<'_>, source: &str) -> bool {
    let Some(binding) = child_by_kind(node, "value_binding_pattern") else {
        return node_text(node, source).trim_start().starts_with("let ");
    };
    let mut is_let = node_text(node, source).trim_start().starts_with("let ");
    for index in 0..binding.child_count() {
        if let Some(child) = binding.child(index as u32) {
            if child.kind() == "let" {
                is_let = true;
            } else if child.kind() == "var" {
                is_let = false;
            }
        }
    }
    is_let
}

const CAPABILITIES: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::Full,
    enums: Support::Full,
    type_aliases: Support::Full,
    constructors: Support::Full,
    fields: Support::Full,
    // File-scope `let`/`var` are constants/globals; type-level `static let` is
    // reported as a field.
    constants: Support::Partial,
    modules: Support::NotApplicable,
    // Swift 5.9 macro declarations are extracted.
    macros: Support::Full,
    decorators: Support::Full,
    generics: Support::Full,
    containers: Support::Full,
};
