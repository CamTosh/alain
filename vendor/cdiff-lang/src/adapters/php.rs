//! PHP adapter over the shared C-like engine.
//!
//! PHP has namespace declarations that apply to the following siblings
//! (`namespace A;`, and the unbracketed form is absolute), attributes in a
//! dedicated node field, and multi-element constant/property declarations that
//! expand into one symbol per element.

use cdiff_core::model::{Container, Language, SymbolKind, SymbolMetadata};
use tree_sitter::Node;

use crate::clike::{
    self, child_by_kind, named_children, qualify, signature_body_fingerprint, split_qualified,
    ChildAction, ClikeSpec, Extra, Parent, WalkScope, Walker,
};
use crate::common::{collect_tokens, node_text, normalized_text, range, SymbolParts, TokenOptions};
use crate::{Capabilities, LanguageAdapter, Support};

pub(crate) struct PhpAdapter;

impl LanguageAdapter for PhpAdapter {
    fn language(&self) -> Language {
        Language::Php
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_php::LANGUAGE_PHP.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&PhpSpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

struct PhpSpec;

impl ClikeSpec for PhpSpec {
    type State = ();

    fn language(&self) -> Language {
        Language::Php
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_php::LANGUAGE_PHP.into()
    }

    fn classify(&self, node: Node<'_>, _source: &str, parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "class_declaration" => Some(SymbolKind::Class),
            "interface_declaration" | "trait_declaration" => Some(SymbolKind::Interface),
            "enum_declaration" => Some(SymbolKind::Enum),
            "function_definition" => Some(SymbolKind::Function),
            "method_declaration" => Some(SymbolKind::Method),
            "property_declaration" if parent_is_type => Some(SymbolKind::Field),
            _ => None,
        }
    }

    fn should_recurse(&self, _kind: &str) -> bool {
        false
    }

    fn child_prelude(
        &self,
        walker: &mut Walker<'_, Self>,
        child: Node<'_>,
        scope: &mut WalkScope,
        _pending: &mut Vec<String>,
    ) -> ChildAction {
        if child.kind() == "namespace_definition" && child.child_by_field_name("body").is_none() {
            if let Some(namespace) =
                walker.open_namespace(child, scope.parent.as_ref(), scope.container.as_ref())
            {
                scope.parent = Some(Parent {
                    name: namespace.qualified_name.clone(),
                    is_type: false,
                });
                scope.container = Some(namespace);
            }
            return ChildAction::Skip;
        }
        ChildAction::Continue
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
            "namespace_definition" => {
                walker.scoped_namespace_block(node, parent, container);
                true
            }
            "const_declaration" => {
                constants(walker, node, parent, container, extra);
                true
            }
            "property_declaration" if parent.map(|parent| parent.is_type).unwrap_or(false) => {
                properties(walker, node, parent, container, extra);
                true
            }
            _ => false,
        }
    }

    fn declaration_name(&self, node: Node<'_>, source: &str) -> Option<(String, Option<String>)> {
        if node.kind() == "property_declaration" {
            let name = first_property_name(node, source)?;
            return Some((name.trim_start_matches('$').to_string(), None));
        }
        crate::common::field_text(node, "name", source).map(split_qualified)
    }

    fn attributes(&self, node: Node<'_>, source: &str) -> Vec<String> {
        let Some(attributes) = node.child_by_field_name("attributes") else {
            return Vec::new();
        };
        named_children(attributes)
            .into_iter()
            .filter(|child| child.kind() == "attribute_group")
            .map(|child| normalized_text(child, source))
            .collect()
    }

    fn visibility(&self, _state: &(), _node: Node<'_>, _kind: SymbolKind, header: &str) -> bool {
        !header.contains("private ") && !header.contains("protected ")
    }

    fn namespace_name(&self, node: Node<'_>, source: &str) -> Option<String> {
        let name_node = node.child_by_field_name("name")?;
        let raw = normalized_text(name_node, source);
        if raw.is_empty() {
            None
        } else {
            Some(raw.replace('\\', "."))
        }
    }

    fn namespace_is_absolute(&self) -> bool {
        true
    }
}

/// One symbol per `const` element (`const A = 1, B = 2;`).
fn constants(
    walker: &mut Walker<'_, PhpSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let is_public = walker.symbol_is_public(node, SymbolKind::Const);
    let mut decorators = extra.decorators;
    decorators.extend(walker.attributes(node));
    let signature_tokens = walker.header_tokens(node, None);
    let signature_text = walker.header_text(node);
    let parent_name = parent.map(|parent| parent.name.clone());
    for element in named_children(node) {
        if element.kind() != "const_element" {
            continue;
        }
        // The PHP grammar exposes the constant name as an unfielded `name`
        // child of `const_element` (unlike `property_element`).
        let Some(name_node) = child_by_kind(element, "name") else {
            continue;
        };
        let name = node_text(name_node, walker.source());
        if name.is_empty() {
            continue;
        }
        let value = named_children(element)
            .into_iter()
            .find(|child| child.start_byte() != name_node.start_byte());
        let body_tokens = match value {
            Some(value) => collect_tokens(value, walker.source(), &TokenOptions::NONE),
            None => signature_body_fingerprint(&signature_tokens, &name),
        };
        let qualified_name = qualify(parent_name.as_deref(), &name);
        walker.push_symbol(SymbolParts {
            kind: SymbolKind::Const,
            name: name.clone(),
            qualified_name,
            parent: parent_name.clone(),
            file: walker.file().to_string(),
            range: range(element),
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

/// One symbol per `property_declaration` element, without the PHP `$`.
fn properties(
    walker: &mut Walker<'_, PhpSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let is_public = walker.symbol_is_public(node, SymbolKind::Field);
    let mut decorators = extra.decorators;
    decorators.extend(walker.attributes(node));
    let signature_tokens = walker.header_tokens(node, None);
    let signature_text = walker.header_text(node);
    let parent_name = parent.map(|parent| parent.name.clone());
    for element in named_children(node) {
        if element.kind() != "property_element" {
            continue;
        }
        let Some(name_node) = element.child_by_field_name("name") else {
            continue;
        };
        let name = node_text(name_node, walker.source())
            .trim_start_matches('$')
            .to_string();
        if name.is_empty() {
            continue;
        }
        let qualified_name = qualify(parent_name.as_deref(), &name);
        walker.push_symbol(SymbolParts {
            kind: SymbolKind::Field,
            name: name.clone(),
            qualified_name,
            parent: parent_name.clone(),
            file: walker.file().to_string(),
            range: range(element),
            signature_text: signature_text.clone(),
            signature_tokens: signature_tokens.clone(),
            body_tokens: signature_body_fingerprint(&signature_tokens, &name),
            is_public,
            metadata: SymbolMetadata {
                decorators: decorators.clone(),
                generics: Vec::new(),
            },
            container: container.map(|container| container.id.clone()),
        });
    }
}

/// First `property_element` name, mirroring the generic declaration-name path.
fn first_property_name(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() == "property_element" {
        return node
            .child_by_field_name("name")
            .map(|name| node_text(name, source));
    }
    named_children(node)
        .into_iter()
        .find_map(|child| first_property_name(child, source))
}

const CAPABILITIES: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::Full,
    enums: Support::Full,
    type_aliases: Support::NotApplicable,
    constructors: Support::Full,
    fields: Support::Full,
    // `const` declarations are extracted; `define('X', ...)` calls are not.
    constants: Support::Partial,
    modules: Support::Full,
    macros: Support::NotApplicable,
    decorators: Support::Full,
    generics: Support::NotApplicable,
    containers: Support::Full,
};
