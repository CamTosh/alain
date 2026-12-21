//! C++ adapter over the shared C-like engine.
//!
//! C++ adds namespaces, templates, `using` aliases and out-of-line method
//! definitions on top of the C rules. Namespaces are containers, templates fold
//! their parameters into `SymbolMetadata`, and `Type::method` definitions are
//! classified as methods even outside a class body.

use cdiff_core::model::{Container, ContainerKind, ContainerOrigin, Language, SymbolKind};
use tree_sitter::Node;

use crate::clike::{
    self, c_family_declaration, contains_kind, declarator_text, named_children, split_qualified,
    ClikeSpec, Extra, Parent, Walker,
};
use crate::common::{field_text, generic_params, normalized_text, range};
use crate::{Capabilities, LanguageAdapter, Support};

use super::c::{attribute_texts, extract_typedefs, preprocessor_item};

pub(crate) struct CppAdapter;

impl LanguageAdapter for CppAdapter {
    fn language(&self) -> Language {
        Language::Cpp
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_cpp::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&CppSpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

struct CppSpec;

impl ClikeSpec for CppSpec {
    type State = ();

    fn language(&self) -> Language {
        Language::Cpp
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_cpp::LANGUAGE.into()
    }

    fn classify(&self, node: Node<'_>, source: &str, parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "function_definition" => {
                // `void User::get() {}` is a method even though it is written
                // outside the class body.
                let scoped = node
                    .child_by_field_name("declarator")
                    .and_then(|declarator| declarator_text(declarator, source))
                    .map(|text| text.contains("::"))
                    .unwrap_or(false);
                Some(if parent_is_type || scoped {
                    SymbolKind::Method
                } else {
                    SymbolKind::Function
                })
            }
            "class_specifier" if node.child_by_field_name("body").is_some() => {
                Some(SymbolKind::Class)
            }
            "struct_specifier" | "union_specifier"
                if node.child_by_field_name("body").is_some() =>
            {
                Some(SymbolKind::Struct)
            }
            "enum_specifier" if node.child_by_field_name("body").is_some() => {
                Some(SymbolKind::Enum)
            }
            "alias_declaration" => Some(SymbolKind::TypeAlias),
            "field_declaration" if parent_is_type && is_cpp_method(node) => {
                Some(SymbolKind::Method)
            }
            "field_declaration" if parent_is_type => Some(SymbolKind::Field),
            // Constructors and other member functions declared inline in a
            // class body parse as `declaration`, not `field_declaration`.
            "declaration" if parent_is_type && is_cpp_method(node) => Some(SymbolKind::Method),
            // Static data members declared inline in a class body.
            "declaration" if parent_is_type => Some(SymbolKind::Field),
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
            "namespace_definition" => {
                namespace_definition(walker, node, parent, container);
                true
            }
            "namespace_alias_definition" => true,
            "template_declaration" => {
                template_declaration(walker, node, parent, container, extra);
                true
            }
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

    fn namespace_name(&self, node: Node<'_>, source: &str) -> Option<String> {
        let name_node = node.child_by_field_name("name")?;
        let raw = normalized_text(name_node, source);
        if raw.is_empty() {
            None
        } else {
            Some(raw.replace("::", "."))
        }
    }

    fn skips_using_alias_declaration(&self) -> bool {
        true
    }
}

/// `namespace A { ... }` and anonymous namespaces.
fn namespace_definition(
    walker: &mut Walker<'_, CppSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
) {
    let body = node.child_by_field_name("body");
    if node.child_by_field_name("name").is_none() {
        // Anonymous namespace: an internal container, no declaration symbol.
        let anonymous = walker.make_container(
            ContainerKind::Namespace,
            "(anonymous)",
            ContainerOrigin::Unspecified,
            container,
            range(node),
            false,
        );
        let anonymous = walker.push_container(anonymous);
        if let Some(body) = body {
            walker.walk_children(body, parent, Some(&anonymous));
        }
        return;
    }
    walker.scoped_namespace_block(node, parent, container);
}

/// `template <typename T> class C {}`: fold the template parameters into the
/// wrapped declaration's metadata and walk it in the current scope.
fn template_declaration(
    walker: &mut Walker<'_, CppSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let mut generics = extra.generics;
    generics.extend(generic_params(
        node.child_by_field_name("parameters"),
        walker.source(),
    ));
    let wrapped = named_children(node)
        .into_iter()
        .find(|child| child.kind() != "template_parameter_list");
    if let Some(wrapped) = wrapped {
        walker.walk_item(
            wrapped,
            parent,
            container,
            Extra {
                decorators: extra.decorators,
                generics,
            },
        );
    }
}

fn is_cpp_method(node: Node<'_>) -> bool {
    let Some(declarator) = node.child_by_field_name("declarator") else {
        return false;
    };
    contains_kind(declarator, "function_declarator")
}

const CAPABILITIES: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::NotApplicable,
    enums: Support::Full,
    // `using X = ...` and single/multiple `typedef` declarators, including
    // function pointers and complex declarators, are extracted.
    type_aliases: Support::Full,
    constructors: Support::Full,
    fields: Support::Full,
    constants: Support::Partial,
    modules: Support::Full,
    macros: Support::Full,
    decorators: Support::Full,
    generics: Support::Full,
    containers: Support::Full,
};
