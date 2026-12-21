//! Bash adapter over the shared C-like engine.
//!
//! Bash has function declarations and top-level variable declarations
//! (`NAME=value`, `readonly`/`declare`/`typeset`). Bodies are not walked, so
//! function-local variables are not globals. Bodies are padded to a stable
//! minimal token count because shell bodies are mostly untyped commands.

use cdiff_core::model::{Container, Language, SymbolKind, SymbolMetadata, Token};
use tree_sitter::Node;

use crate::clike::{
    self, abstract_body, named_children, qualify, ClikeSpec, Extra, Parent, Walker,
};
use crate::common::{collect_tokens, node_text, range, SymbolParts, TokenOptions};
use crate::{Capabilities, LanguageAdapter, Support};

pub(crate) struct BashAdapter;

impl LanguageAdapter for BashAdapter {
    fn language(&self) -> Language {
        Language::Bash
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_bash::LANGUAGE.into()
    }

    fn parse(&self, path: &str, source: &str) -> cdiff_core::model::FileUnit {
        clike::parse(&BashSpec, path, source)
    }

    fn capabilities(&self) -> Capabilities {
        CAPABILITIES
    }
}

struct BashSpec;

impl ClikeSpec for BashSpec {
    type State = ();

    fn language(&self) -> Language {
        Language::Bash
    }

    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_bash::LANGUAGE.into()
    }

    fn classify(&self, node: Node<'_>, _source: &str, _parent_is_type: bool) -> Option<SymbolKind> {
        match node.kind() {
            "function_definition" => Some(SymbolKind::Function),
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
        match node.kind() {
            "variable_assignment" => {
                variable(walker, node, parent, container, SymbolKind::Var, None);
                true
            }
            "declaration_command" => {
                declaration(walker, node, parent, container);
                true
            }
            _ => false,
        }
    }

    fn collects_params(&self) -> bool {
        false
    }

    fn pad_body_tokens(&self, tokens: &mut Vec<Token>) {
        while tokens.len() < 6 {
            tokens.push(Token::new("body", "bash", false));
        }
    }
}

/// `readonly X=1`, `declare -r X=1`, `export Y=2`.
fn declaration(
    walker: &mut Walker<'_, BashSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
) {
    let header = walker.header_text(node);
    let is_const = header.starts_with("readonly")
        || ((header.starts_with("declare") || header.starts_with("typeset"))
            && header.split_whitespace().any(|word| {
                word.starts_with('-') && !word.starts_with("--") && word[1..].contains('r')
            }));
    let signature_tokens = walker.header_tokens(node, None);
    for child in named_children(node) {
        match child.kind() {
            "variable_assignment" => {
                let kind = if is_const {
                    SymbolKind::Const
                } else {
                    SymbolKind::Var
                };
                variable(
                    walker,
                    child,
                    parent,
                    container,
                    kind,
                    Some((header.clone(), signature_tokens.clone())),
                );
            }
            "variable_name" if is_const => {
                let name = node_text(child, walker.source());
                if name.is_empty() {
                    continue;
                }
                let parent_name = parent.map(|parent| parent.name.clone());
                let qualified_name = qualify(parent_name.as_deref(), &name);
                walker.push_symbol(SymbolParts {
                    kind: SymbolKind::Const,
                    name: name.clone(),
                    qualified_name,
                    parent: parent_name,
                    file: walker.file().to_string(),
                    range: range(node),
                    signature_text: header.clone(),
                    signature_tokens: signature_tokens.clone(),
                    body_tokens: abstract_body(),
                    is_public: true,
                    metadata: SymbolMetadata::default(),
                    container: container.map(|container| container.id.clone()),
                });
            }
            _ => {}
        }
    }
}

/// A shell variable assignment. `override_info` carries the enclosing
/// `readonly`/`declare` header and signature tokens.
fn variable(
    walker: &mut Walker<'_, BashSpec>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    default_kind: SymbolKind,
    override_info: Option<(String, Vec<Token>)>,
) {
    let Some(name_node) = node.child_by_field_name("name") else {
        return;
    };
    let name = node_text(name_node, walker.source());
    if name.is_empty() {
        return;
    }
    let value = node.child_by_field_name("value");
    let body_tokens = value
        .map(|value| {
            let mut tokens = collect_tokens(value, walker.source(), &TokenOptions::NONE);
            while tokens.len() < 6 {
                tokens.push(Token::new("body", "bash", false));
            }
            tokens
        })
        .unwrap_or_else(abstract_body);
    let (signature_text, signature_tokens) = match override_info {
        Some((header, tokens)) => (header, tokens),
        None => (walker.header_text(node), walker.header_tokens(node, None)),
    };
    let parent_name = parent.map(|parent| parent.name.clone());
    let qualified_name = qualify(parent_name.as_deref(), &name);
    walker.push_symbol(SymbolParts {
        kind: default_kind,
        name: name.clone(),
        qualified_name,
        parent: parent_name,
        file: walker.file().to_string(),
        range: range(node),
        signature_text,
        signature_tokens,
        body_tokens,
        is_public: true,
        metadata: SymbolMetadata::default(),
        container: container.map(|container| container.id.clone()),
    });
}

const CAPABILITIES: Capabilities = Capabilities {
    functions: Support::Full,
    methods: Support::NotApplicable,
    classes: Support::NotApplicable,
    interfaces: Support::NotApplicable,
    enums: Support::NotApplicable,
    type_aliases: Support::NotApplicable,
    constructors: Support::NotApplicable,
    fields: Support::NotApplicable,
    constants: Support::Full,
    modules: Support::NotApplicable,
    macros: Support::NotApplicable,
    decorators: Support::NotApplicable,
    generics: Support::NotApplicable,
    containers: Support::NotApplicable,
};
