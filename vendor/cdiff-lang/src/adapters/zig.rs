//! Zig adapter over the shared C-like engine.
//!
//! Zig declarations are `const`/`var` declarations: a `const Name = struct {...}`
//! declares a type (container symbol), anything else is a constant/global. Type
//! bodies are walked so member functions are classified as methods.

use cdiff_core::model::{Container, Language, SymbolKind, SymbolMetadata, Token};
use tree_sitter::Node;

use crate::clike::{
    self, abstract_body, named_children, qualify, ClikeSpec, Extra, Parent, Walker,
};
use crate::common::{collect_tokens, field_text, node_text, range, SymbolParts, TokenOptions};
use crate::{Capabilities, LanguageAdapter, Support};

pub(crate) struct ZigAdapter;

impl LanguageAdapter for ZigAdapter {
    fn language(&self) -> Language {
        Language::Zig
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_zig::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&ZigSpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

struct ZigSpec;

impl ClikeSpec for ZigSpec {
    type State = ();

    fn language(&self) -> Language {
        Language::Zig
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_zig::LANGUAGE.into()
    }

    fn classify(&self, node: Node<'_>, _source: &str, parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "function_declaration" => Some(if parent_is_type {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            }),
            "container_field" if parent_is_type => Some(SymbolKind::Field),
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
        parent: Option<&Parent>,
        container: Option<&Container>,
        _extra: Extra,
    ) -> bool {
        if node.kind() == "variable_declaration" {
            declaration(walker, node, parent, container);
            return true;
        }
        false
    }

    fn declaration_name(&self, node: Node<'_>, source: &str) -> Option<(String, Option<String>)> {
        field_text(node, "name", source).map(|name| (name.to_string(), None))
    }

    fn visibility(&self, _state: &(), _node: Node<'_>, _kind: SymbolKind, header: &str) -> bool {
        header.contains("pub ")
    }
}

/// A `const`/`var` declaration, either a type container or a value.
fn declaration(
    walker: &mut Walker<'_, ZigSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
) {
    let is_public = node_text(node, walker.source())
        .trim_start()
        .starts_with("pub ");
    if let Some((kind, container_name, container_node)) =
        container_declaration(node, walker.source())
    {
        let parent_name = parent.map(|parent| parent.name.clone());
        let qualified_name = qualify(parent_name.as_deref(), &container_name);
        let signature_tokens = vec![
            Token::new("keyword", kind.as_str(), false),
            Token::new("identifier", container_name.clone(), true),
        ];
        let signature_text = format!("{} {}", kind.as_str(), container_name);
        let body_tokens = vec![
            Token::new("type", kind.as_str(), false),
            Token::new("empty", "", false),
        ];
        walker.push_symbol(SymbolParts {
            kind,
            name: container_name.clone(),
            qualified_name: qualified_name.clone(),
            parent: parent_name,
            file: walker.file().to_string(),
            range: range(container_node),
            signature_text,
            signature_tokens,
            body_tokens,
            is_public,
            metadata: SymbolMetadata::default(),
            container: container.map(|container| container.id.clone()),
        });
        let child_parent = Parent {
            name: qualified_name,
            is_type: true,
        };
        walker.walk_children(container_node, Some(&child_parent), container);
        return;
    }

    let name_node = named_children(node)
        .into_iter()
        .find(|child| child.kind() == "identifier");
    let Some(name_node) = name_node else {
        return;
    };
    let name = node_text(name_node, walker.source());
    if name.is_empty() || name == "_" {
        return;
    }
    let mut is_const = false;
    for index in 0..node.child_count() {
        let Some(child) = node.child(index as u32) else {
            continue;
        };
        if child.is_named() {
            continue;
        }
        match child.kind() {
            "const" => {
                is_const = true;
                break;
            }
            "var" => break,
            _ => {}
        }
    }
    let kind = if is_const {
        SymbolKind::Const
    } else {
        SymbolKind::Var
    };
    let type_node = node.child_by_field_name("type");
    let value = named_children(node).into_iter().rev().find(|child| {
        child.start_byte() != name_node.start_byte()
            && type_node
                .map(|type_node| type_node.start_byte() != child.start_byte())
                .unwrap_or(true)
    });
    let signature_tokens = walker.header_tokens(node, None);
    let signature_text = walker.header_text(node);
    let body_tokens = value
        .map(|value| collect_tokens(value, walker.source(), &TokenOptions::NONE))
        .unwrap_or_else(abstract_body);
    let parent_name = parent.map(|parent| parent.name.clone());
    let qualified_name = qualify(parent_name.as_deref(), &name);
    walker.push_symbol(SymbolParts {
        kind,
        name: name.clone(),
        qualified_name,
        parent: parent_name,
        file: walker.file().to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public,
        metadata: SymbolMetadata::default(),
        container: container.map(|container| container.id.clone()),
    });
}

/// `const Name = struct {...}` (and enum/union/opaque variants): the type
/// symbol and the node holding its body.
fn container_declaration<'t>(
    node: Node<'t>,
    source: &str,
) -> Option<(SymbolKind, String, Node<'t>)> {
    let name = named_children(node)
        .into_iter()
        .find(|child| child.kind() == "identifier")
        .map(|child| node_text(child, source))?;
    for child in named_children(node) {
        let kind = match child.kind() {
            "struct_declaration" => SymbolKind::Struct,
            "enum_declaration" => SymbolKind::Enum,
            "union_declaration" => SymbolKind::Struct,
            "opaque_declaration" => SymbolKind::Struct,
            _ => continue,
        };
        return Some((kind, name, child));
    }
    None
}

const CAPABILITIES: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::NotApplicable,
    enums: Support::Full,
    // `const Alias = OtherType` is a value declaration reported as a constant;
    // there is no dedicated alias kind.
    type_aliases: Support::None,
    constructors: Support::NotApplicable,
    fields: Support::Full,
    constants: Support::Full,
    modules: Support::NotApplicable,
    macros: Support::NotApplicable,
    decorators: Support::NotApplicable,
    generics: Support::NotApplicable,
    containers: Support::NotApplicable,
};
