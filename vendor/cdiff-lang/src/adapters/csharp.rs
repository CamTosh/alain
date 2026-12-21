//! C# adapter over the shared C-like engine.
//!
//! C# adds namespace blocks (including file-scoped namespaces that apply to the
//! following siblings), attribute lists, and multi-declarator fields. Delegates
//! are reported as `type_alias` symbols.

use cdiff_core::model::{Container, Language, SymbolKind, SymbolMetadata};
use tree_sitter::Node;

use crate::clike::{
    self, child_by_kind, named_children, qualify, signature_body_fingerprint, split_qualified,
    ChildAction, ClikeSpec, Extra, Parent, WalkScope, Walker,
};
use crate::common::{
    collect_tokens, field_text, generic_params, node_text, normalized_text, range, SymbolParts,
    TokenOptions,
};
use crate::{Capabilities, LanguageAdapter, Support};

pub(crate) struct CSharpAdapter;

impl LanguageAdapter for CSharpAdapter {
    fn language(&self) -> Language {
        Language::CSharp
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_c_sharp::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&CSharpSpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

struct CSharpSpec;

impl ClikeSpec for CSharpSpec {
    type State = ();

    fn language(&self) -> Language {
        Language::CSharp
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_c_sharp::LANGUAGE.into()
    }

    fn classify(&self, node: Node<'_>, _source: &str, parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "class_declaration" | "record_declaration" => Some(SymbolKind::Class),
            "interface_declaration" => Some(SymbolKind::Interface),
            "struct_declaration" => Some(SymbolKind::Struct),
            "enum_declaration" => Some(SymbolKind::Enum),
            "method_declaration"
            | "constructor_declaration"
            | "destructor_declaration"
            | "local_function_statement" => Some(SymbolKind::Method),
            "delegate_declaration" => Some(SymbolKind::TypeAlias),
            "field_declaration" | "property_declaration" if parent_is_type => {
                Some(SymbolKind::Field)
            }
            _ => None,
        }
    }

    fn should_recurse(&self, kind: &str) -> bool {
        // `#if`/`#else` wrap declarations; without this a file conditionally
        // compiled as a whole produces no symbols.
        matches!(
            kind,
            "preproc_if" | "preproc_ifdef" | "preproc_elif" | "preproc_else"
        )
    }

    fn child_prelude(
        &self,
        walker: &mut Walker<'_, Self>,
        child: Node<'_>,
        scope: &mut WalkScope,
        _pending: &mut Vec<String>,
    ) -> ChildAction {
        if child.kind() == "file_scoped_namespace_declaration" {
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
            "namespace_declaration" => {
                walker.scoped_namespace_block(node, parent, container);
                true
            }
            "field_declaration" if parent.map(|parent| parent.is_type).unwrap_or(false) => {
                fields(walker, node, parent, container, extra);
                true
            }
            _ => false,
        }
    }

    fn declaration_name(&self, node: Node<'_>, source: &str) -> Option<(String, Option<String>)> {
        if node.kind() == "field_declaration" {
            return Some((first_declarator_name(node, source)?, None));
        }
        field_text(node, "name", source).map(split_qualified)
    }

    fn attributes(&self, node: Node<'_>, source: &str) -> Vec<String> {
        named_children(node)
            .into_iter()
            .filter(|child| child.kind() == "attribute_list")
            .map(|child| normalized_text(child, source))
            .collect()
    }

    fn generics(&self, node: Node<'_>, source: &str) -> Vec<String> {
        let parameters = node
            .child_by_field_name("type_parameters")
            .or_else(|| child_by_kind(node, "type_parameter_list"));
        generic_params(parameters, source)
    }

    fn visibility(&self, _state: &(), _node: Node<'_>, _kind: SymbolKind, header: &str) -> bool {
        header.contains("public ")
    }
}

/// One symbol per variable declarator; `const` fields are constants.
fn fields(
    walker: &mut Walker<'_, CSharpSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let Some(variable_declaration) = child_by_kind(node, "variable_declaration") else {
        return;
    };
    let modifiers: Vec<String> = named_children(node)
        .into_iter()
        .filter(|child| child.kind() == "modifier")
        .map(|child| node_text(child, walker.source()))
        .collect();
    let has_modifier = |modifier: &str| modifiers.iter().any(|word| word == modifier);
    let kind = if has_modifier("const") {
        SymbolKind::Const
    } else {
        SymbolKind::Field
    };
    let is_public = has_modifier("public");
    let mut decorators = extra.decorators;
    decorators.extend(walker.attributes(node));
    let signature_tokens = walker.header_tokens(node, None);
    let signature_text = walker.header_text(node);
    let parent_name = parent.map(|parent| parent.name.clone());
    for declarator in named_children(variable_declaration) {
        if declarator.kind() != "variable_declarator" {
            continue;
        }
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

/// First `variable_declarator` name, mirroring the generic declaration-name path.
fn first_declarator_name(node: Node<'_>, source: &str) -> Option<String> {
    if node.kind() == "variable_declarator" {
        return node
            .child_by_field_name("name")
            .map(|name| node_text(name, source));
    }
    named_children(node)
        .into_iter()
        .find_map(|child| first_declarator_name(child, source))
}

const CAPABILITIES: Capabilities = Capabilities {
    // C# has no free functions: callable declarations are reported as methods.
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::Full,
    enums: Support::Full,
    // Delegates are reported as type aliases; `using X = ...` aliases are not.
    type_aliases: Support::Partial,
    constructors: Support::Full,
    fields: Support::Full,
    // `const` fields are constants; `static readonly` is reported as a field.
    constants: Support::Partial,
    modules: Support::Full,
    macros: Support::NotApplicable,
    decorators: Support::Full,
    generics: Support::Full,
    containers: Support::Full,
};
