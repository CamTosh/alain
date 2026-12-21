//! Rust adapter over the shared C-like engine.
//!
//! Rust declarations mostly map onto the generic classification path. The
//! custom extraction is for the container-bearing declarations: modules
//! (`Module` symbol + `Module` container), `impl` blocks (`Impl` container) and
//! traits (`Interface` symbol + `Trait` container). Attributes are buffered
//! from preceding `attribute_item` siblings by [`RustSpec::child_prelude`].

use cdiff_core::model::{
    Container, ContainerKind, ContainerOrigin, Language, SymbolKind, SymbolMetadata, Token,
};
use tree_sitter::Node;

use crate::clike::{self, base_type_name, qualify, ChildAction, ClikeSpec, Extra, Parent, Walker};
use crate::common::{
    collect_tokens, field_text, generic_params_field, normalized_text, range, SymbolParts,
    TokenOptions,
};
use crate::{Capabilities, LanguageAdapter, Support};

pub(crate) struct RustAdapter;

impl LanguageAdapter for RustAdapter {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_rust::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&RustSpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

struct RustSpec;

impl ClikeSpec for RustSpec {
    type State = ();

    fn language(&self) -> Language {
        Language::Rust
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_rust::LANGUAGE.into()
    }

    fn classify(&self, node: Node<'_>, _source: &str, parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "function_item" => Some(if parent_is_type {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            }),
            "function_signature_item" => Some(SymbolKind::Method),
            "struct_item" | "union_item" => Some(SymbolKind::Struct),
            "enum_item" => Some(SymbolKind::Enum),
            "trait_item" => Some(SymbolKind::Interface),
            "type_item" => Some(SymbolKind::TypeAlias),
            "const_item" => Some(SymbolKind::Const),
            "static_item" => Some(SymbolKind::Var),
            "field_declaration" if parent_is_type => Some(SymbolKind::Field),
            _ => None,
        }
    }

    fn should_recurse(&self, kind: &str) -> bool {
        matches!(kind, "extern_mod_declaration")
    }

    fn child_prelude(
        &self,
        walker: &mut Walker<'_, Self>,
        child: Node<'_>,
        _scope: &mut crate::clike::WalkScope,
        pending: &mut Vec<String>,
    ) -> ChildAction {
        match child.kind() {
            "attribute_item" => {
                pending.push(normalized_text(child, walker.source()));
                ChildAction::Skip
            }
            "inner_attribute_item" => ChildAction::Skip,
            _ => ChildAction::Continue,
        }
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
            "mod_item" => {
                mod_item(walker, node, parent, container, extra);
                true
            }
            "impl_item" => {
                impl_item(walker, node, container);
                true
            }
            "trait_item" => {
                trait_item(walker, node, parent, container, extra);
                true
            }
            "macro_definition"
            | "use_declaration"
            | "extern_crate_declaration"
            | "inner_attribute_item" => true,
            _ => false,
        }
    }

    fn generics(&self, node: Node<'_>, source: &str) -> Vec<String> {
        generic_params_field(node, "type_parameters", source)
    }

    fn visibility(&self, _state: &(), _node: Node<'_>, _kind: SymbolKind, header: &str) -> bool {
        header.contains("pub")
    }

    fn value_tokens(&self, node: Node<'_>, source: &str) -> Option<Vec<Token>> {
        node.child_by_field_name("value")
            .map(|value| collect_tokens(value, source, &TokenOptions::NONE))
    }
}

/// `mod name { ... }`: a module symbol and a module container.
fn mod_item(
    walker: &mut Walker<'_, RustSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let Some(name) = field_text(node, "name", walker.source()).map(str::to_string) else {
        return;
    };
    let header = walker.header_text(node);
    let is_public = walker.symbol_is_public(node, SymbolKind::Module);
    let body = node.child_by_field_name("body");
    let signature_tokens = walker.header_tokens(node, body);
    let module = walker.make_container(
        ContainerKind::Module,
        name.clone(),
        ContainerOrigin::Unspecified,
        container,
        range(node),
        is_public,
    );
    let qualified_name = module.qualified_name.clone();
    let parent_name = parent.map(|parent| parent.name.clone());
    walker.push_symbol(SymbolParts {
        kind: SymbolKind::Module,
        name,
        qualified_name: qualified_name.clone(),
        parent: parent_name,
        file: walker.file().to_string(),
        range: range(node),
        signature_text: header,
        signature_tokens,
        body_tokens: vec![Token::new("type", "module", false)],
        is_public,
        metadata: SymbolMetadata {
            decorators: extra.decorators,
            ..SymbolMetadata::default()
        },
        container: container.map(|container| container.id.clone()),
    });
    let module = walker.push_container(module);
    if let Some(body) = body {
        let child_parent = Parent {
            name: qualified_name,
            is_type: false,
        };
        walker.walk_children(body, Some(&child_parent), Some(&module));
    }
}

/// `impl<T> Type` / `impl Trait for Type`: an `Impl` container.
fn impl_item(walker: &mut Walker<'_, RustSpec>, node: Node<'_>, container: Option<&Container>) {
    let Some(type_node) = node.child_by_field_name("type") else {
        return;
    };
    // The container name is the base target type without its generic
    // arguments/lifetimes: `impl<'src> Alias<'src>` and `impl Alias` are the
    // same container whose *signature* changed.
    let self_type = base_type_name(type_node, walker.source());
    if self_type.is_empty() {
        return;
    }
    let child_parent_name = self_type.clone();
    let origin = match node.child_by_field_name("trait") {
        Some(trait_node) => ContainerOrigin::Trait(base_type_name(trait_node, walker.source())),
        None => ContainerOrigin::Inherent,
    };
    let body = node.child_by_field_name("body");
    let signature_tokens = walker.header_tokens(node, body);
    let signature_text = walker.header_text(node);
    let impl_container = walker
        .make_container(
            ContainerKind::Impl,
            self_type,
            origin,
            container,
            range(node),
            true,
        )
        .with_signature(signature_text, signature_tokens);
    let impl_container = walker.push_container(impl_container);
    if let Some(body) = body {
        let child_parent = Parent {
            name: child_parent_name,
            is_type: true,
        };
        walker.walk_children(body, Some(&child_parent), Some(&impl_container));
    }
}

/// `trait Name { ... }`: an `Interface` symbol and a `Trait` container.
fn trait_item(
    walker: &mut Walker<'_, RustSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let Some(name) = field_text(node, "name", walker.source()).map(str::to_string) else {
        return;
    };
    let parent_name = parent.map(|parent| parent.name.clone());
    let qualified_name = qualify(parent_name.as_deref(), &name);
    let body = node.child_by_field_name("body");
    let signature_tokens = walker.header_tokens(node, body);
    let signature_text = walker.header_text(node);
    let mut decorators = extra.decorators;
    decorators.extend(walker.attributes(node));
    let generics = walker.generics(node);
    let is_public = walker.symbol_is_public(node, SymbolKind::Interface);
    let body_tokens = body
        .map(|body| walker.type_body_tokens(body))
        .unwrap_or_else(|| {
            vec![
                Token::new("type", "interface", false),
                Token::new("empty", "", false),
            ]
        });
    walker.push_symbol(SymbolParts {
        kind: SymbolKind::Interface,
        name: name.clone(),
        qualified_name: qualified_name.clone(),
        parent: parent_name,
        file: walker.file().to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public,
        metadata: SymbolMetadata {
            decorators,
            generics,
        },
        container: container.map(|container| container.id.clone()),
    });
    let trait_container = walker.make_container(
        ContainerKind::Trait,
        name,
        ContainerOrigin::Unspecified,
        container,
        range(node),
        is_public,
    );
    let trait_container = walker.push_container(trait_container);
    if let Some(body) = body {
        let child_parent = Parent {
            name: qualified_name,
            is_type: true,
        };
        walker.walk_children(body, Some(&child_parent), Some(&trait_container));
    }
}

const CAPABILITIES: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::Full,
    enums: Support::Full,
    type_aliases: Support::Full,
    constructors: Support::NotApplicable,
    fields: Support::Full,
    constants: Support::Full,
    modules: Support::Full,
    macros: Support::None,
    decorators: Support::Full,
    generics: Support::Full,
    containers: Support::Full,
};
