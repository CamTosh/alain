//! Ruby adapter over the shared C-like engine.
//!
//! Ruby has no visibility modifier nodes: `private`/`protected`/`public` are
//! sections tracked while walking a body ([`RubyState`]). Constants and globals
//! are assignments, modules are containers, and `attr_*` calls declare fields.

use cdiff_core::model::{
    Container, ContainerKind, ContainerOrigin, Language, SymbolKind, SymbolMetadata, Token,
};
use tree_sitter::Node;

use crate::clike::{
    self, abstract_body, named_children, qualify, split_qualified, ChildAction, ClikeSpec, Extra,
    Parent, WalkScope, Walker,
};
use crate::common::{collect_tokens, field_text, node_text, range, SymbolParts, TokenOptions};
use crate::{Capabilities, LanguageAdapter, Support};

pub(crate) struct RubyAdapter;

impl LanguageAdapter for RubyAdapter {
    fn language(&self) -> Language {
        Language::Ruby
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_ruby::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&RubySpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

/// Ruby visibility section state, reset at the start of every body.
#[derive(Clone)]
pub(crate) struct RubyState {
    section_public: bool,
}

impl Default for RubyState {
    fn default() -> Self {
        Self {
            section_public: true,
        }
    }
}

struct RubySpec;

impl ClikeSpec for RubySpec {
    type State = RubyState;

    fn language(&self) -> Language {
        Language::Ruby
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_ruby::LANGUAGE.into()
    }

    fn classify(&self, node: Node<'_>, _source: &str, parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "class" => Some(SymbolKind::Class),
            "module" => Some(SymbolKind::Module),
            "method" | "singleton_method" => Some(if parent_is_type {
                SymbolKind::Method
            } else {
                SymbolKind::Function
            }),
            _ => None,
        }
    }

    fn should_recurse(&self, kind: &str) -> bool {
        matches!(kind, "singleton_class")
    }

    fn enter_body(&self, state: &mut Self::State) -> Option<Self::State> {
        let saved = state.clone();
        state.section_public = true;
        Some(saved)
    }

    fn exit_body(&self, state: &mut Self::State, saved: Option<Self::State>) {
        if let Some(saved) = saved {
            *state = saved;
        }
    }

    fn child_prelude(
        &self,
        walker: &mut Walker<'_, Self>,
        child: Node<'_>,
        scope: &mut WalkScope,
        _pending: &mut Vec<String>,
    ) -> ChildAction {
        if child.kind() == "identifier" {
            match node_text(child, walker.source()).as_str() {
                "private" | "protected" => {
                    walker.state_mut().section_public = false;
                    return ChildAction::Skip;
                }
                "public" | "module_function" => {
                    walker.state_mut().section_public = true;
                    return ChildAction::Skip;
                }
                _ => {}
            }
        }
        if child.kind() == "call" && visibility_marker(walker, child, scope) {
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
            "assignment" => {
                assignment(walker, node, parent, container);
                true
            }
            "call" => {
                accessor_call(walker, node, parent, container);
                true
            }
            "module" => {
                module(walker, node, parent, container, extra);
                true
            }
            _ => false,
        }
    }

    fn visibility(
        &self,
        state: &Self::State,
        _node: Node<'_>,
        kind: SymbolKind,
        header: &str,
    ) -> bool {
        if matches!(
            kind,
            SymbolKind::Method | SymbolKind::Function | SymbolKind::Field
        ) {
            return state.section_public;
        }
        !header.trim_start().starts_with("private") && !header.trim_start().starts_with("protected")
    }

    fn header_text(&self, node: Node<'_>, source: &str) -> String {
        let text = node_text(node, source);
        let header = text.lines().next().unwrap_or(&text).trim();
        header.trim_end_matches(';').trim().to_string()
    }

    fn collects_params(&self) -> bool {
        false
    }
}

/// `private def d; end` and friends: a `call` whose method is a visibility
/// marker and whose argument list wraps the declarations. Applies the marker
/// and walks the wrapped declarations.
fn visibility_marker(
    walker: &mut Walker<'_, RubySpec>,
    node: Node<'_>,
    scope: &mut WalkScope,
) -> bool {
    let Some(method) = node.child_by_field_name("method") else {
        return false;
    };
    let marker = node_text(method, walker.source());
    if !matches!(marker.as_str(), "private" | "protected" | "public") {
        return false;
    }
    walker.state_mut().section_public = marker == "public";
    if let Some(arguments) = node.child_by_field_name("arguments") {
        for child in named_children(arguments) {
            walker.walk_item(
                child,
                scope.parent.as_ref(),
                scope.container.as_ref(),
                Extra::default(),
            );
        }
    }
    true
}

/// `module M { ... }`: a `Module` symbol and a `Module` container.
fn module(
    walker: &mut Walker<'_, RubySpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let Some((name, explicit_parent)) =
        field_text(node, "name", walker.source()).map(split_qualified)
    else {
        return;
    };
    let parent_name = explicit_parent
        .clone()
        .or_else(|| parent.map(|parent| parent.name.clone()));
    let qualified_name = qualify(parent_name.as_deref(), &name);
    let body = node.child_by_field_name("body");
    let signature_tokens = walker.header_tokens(node, body);
    let signature_text = walker.header_text(node);
    let is_public = walker.symbol_is_public(node, SymbolKind::Module);
    walker.push_symbol(SymbolParts {
        kind: SymbolKind::Module,
        name: name.clone(),
        qualified_name: qualified_name.clone(),
        parent: parent_name,
        file: walker.file().to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens: vec![Token::new("type", "module", false)],
        is_public,
        metadata: SymbolMetadata {
            decorators: extra.decorators,
            generics: Vec::new(),
        },
        container: container.map(|container| container.id.clone()),
    });
    let mut module = walker.make_container(
        ContainerKind::Module,
        name,
        ContainerOrigin::Unspecified,
        container,
        range(node),
        is_public,
    );
    if container.is_none() {
        if let Some(prefix) = explicit_parent {
            module.qualified_name = format!("{prefix}.{}", module.name);
        }
    }
    let module = walker.push_container(module);
    if let Some(body) = body {
        let child_parent = Parent {
            name: qualified_name,
            is_type: false,
        };
        walker.walk_children(body, Some(&child_parent), Some(&module));
    }
}

/// Constant and global-variable assignments.
fn assignment(
    walker: &mut Walker<'_, RubySpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
) {
    let Some(left) = node.child_by_field_name("left") else {
        return;
    };
    let signature_tokens = walker.header_tokens(node, None);
    let signature_text = walker.header_text(node);
    let right = node.child_by_field_name("right");
    let value_tokens = right
        .map(|right| collect_tokens(right, walker.source(), &TokenOptions::NONE))
        .unwrap_or_else(abstract_body);
    let parent_name = parent.map(|parent| parent.name.clone());
    let mut names = Vec::new();
    match left.kind() {
        "constant" => names.push((node_text(left, walker.source()), SymbolKind::Const)),
        "global_variable" => names.push((
            node_text(left, walker.source())
                .trim_start_matches('$')
                .to_string(),
            SymbolKind::Var,
        )),
        "left_assignment_list" => {
            for child in named_children(left) {
                if child.kind() == "constant" {
                    names.push((node_text(child, walker.source()), SymbolKind::Const));
                }
            }
        }
        _ => {}
    }
    for (name, kind) in names {
        if name.is_empty() {
            continue;
        }
        let qualified_name = qualify(parent_name.as_deref(), &name);
        walker.push_symbol(SymbolParts {
            kind,
            name: name.clone(),
            qualified_name,
            parent: parent_name.clone(),
            file: walker.file().to_string(),
            range: range(node),
            signature_text: signature_text.clone(),
            signature_tokens: signature_tokens.clone(),
            body_tokens: value_tokens.clone(),
            is_public: true,
            metadata: SymbolMetadata::default(),
            container: container.map(|container| container.id.clone()),
        });
    }
}

/// `attr_reader :x, :y` and friends declare fields.
fn accessor_call(
    walker: &mut Walker<'_, RubySpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
) {
    let Some(method) = node.child_by_field_name("method") else {
        return;
    };
    let method_name = node_text(method, walker.source());
    if !matches!(
        method_name.as_str(),
        "attr_reader" | "attr_writer" | "attr_accessor" | "attr"
    ) {
        return;
    }
    let Some(arguments) = node.child_by_field_name("arguments") else {
        return;
    };
    let signature_tokens = walker.header_tokens(node, None);
    let signature_text = walker.header_text(node);
    let parent_name = parent.map(|parent| parent.name.clone());
    let is_public = walker.state().section_public;
    for argument in named_children(arguments) {
        if argument.kind() != "simple_symbol" {
            continue;
        }
        let name = node_text(argument, walker.source())
            .trim_start_matches(':')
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
            range: range(node),
            signature_text: signature_text.clone(),
            signature_tokens: signature_tokens.clone(),
            body_tokens: abstract_body(),
            is_public,
            metadata: SymbolMetadata::default(),
            container: container.map(|container| container.id.clone()),
        });
    }
}

const CAPABILITIES: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::Full,
    classes: Support::Full,
    interfaces: Support::NotApplicable,
    enums: Support::NotApplicable,
    type_aliases: Support::NotApplicable,
    constructors: Support::Full,
    // `attr_*` accessors become fields; instance variables are not extracted.
    fields: Support::Partial,
    constants: Support::Full,
    modules: Support::Full,
    macros: Support::NotApplicable,
    decorators: Support::NotApplicable,
    generics: Support::NotApplicable,
    containers: Support::Full,
};
