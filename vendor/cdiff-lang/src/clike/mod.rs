//! Shared traversal and extraction engine for C-like languages.
//!
//! Rust, C, C++, PHP, Java, C#, Swift, Ruby, Bash and Zig are parsed by their
//! own tree-sitter grammars but have similar declaration shapes, so they share
//! this engine: token collection, the walker, namespace/container plumbing and
//! symbol/container construction.
//!
//! The engine contains **no language-specific declaration rules**. Everything
//! that varies between languages — grammar, classification, declaration names,
//! visibility, metadata, containers, body/signature specifics and per-scope
//! state — is supplied by a [`ClikeSpec`] implemented in the language module.
//! The modules live in `src/adapters/<language>.rs`.
//!
//! Besides ordinary declarations the engine also extracts:
//!
//! - constants and global variables via [`ClikeSpec`] hooks and item overrides;
//! - structured decorators/annotations/attributes and generic parameters into
//!   [`SymbolMetadata`];
//! - containers (Rust `impl`/`trait`/`mod`, C++/C#/PHP namespaces, Ruby
//!   modules, Swift extensions), including nested scopes and `Symbol.container`
//!   ids. Module/namespace declaration symbols keep their parent container and
//!   are suppressed by the matcher when the matching container exists.
//!
//! Per-language extraction beyond the generic declaration path (C/C++
//! declarators, PHP namespace-semicolon state, Ruby sections, Bash and Zig
//! declarations, ...) also lives in the language modules and is called from
//! their [`ClikeSpec`] hooks.

use std::collections::{HashMap, HashSet};

use cdiff_core::model::{
    Container, ContainerKind, ContainerOrigin, FileUnit, Language, ParseQuality, SourceRange,
    Symbol, SymbolKind, SymbolMetadata, Token,
};
use tree_sitter::{Node, Parser};

use crate::common::{
    collect_tokens, field_text, make_symbol, node_text, normalized_text, range, SymbolParts,
    TokenOptions,
};

/// Scope carried while walking a body: the qualified parent name and the
/// nearest enclosing container.
#[derive(Clone)]
pub(crate) struct Parent {
    pub name: String,
    pub is_type: bool,
}

/// Attributes, annotations or template parameters that are not children of the
/// declaration node itself (Rust outer `attribute_item`s, C++ `template`
/// wrappers) are carried here and merged into the symbol metadata.
#[derive(Clone, Default)]
pub(crate) struct Extra {
    pub decorators: Vec<String>,
    pub generics: Vec<String>,
}

/// Mutable per-body walk scope, exposed to [`ClikeSpec::child_prelude`] so a
/// language can open a namespace that applies to the following siblings
/// (C# file-scoped namespaces, PHP `namespace X;`).
pub(crate) struct WalkScope {
    pub parent: Option<Parent>,
    pub container: Option<Container>,
}

impl WalkScope {
    fn new(parent: Option<&Parent>, container: Option<&Container>) -> Self {
        Self {
            parent: parent.cloned(),
            container: container.cloned(),
        }
    }
}

/// What [`ClikeSpec::child_prelude`] wants the walker to do with a child.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildAction {
    /// Walk the child as an item.
    Continue,
    /// The hook consumed the child (attribute, section marker, scope opener).
    Skip,
}

/// Language rules consumed by the shared engine.
///
/// The trait is not object safe on purpose: [`Walker`] is generic over the
/// concrete spec so hooks can call back into the walker.
pub(crate) trait ClikeSpec: Sized {
    /// Mutable per-file walk state (Ruby visibility sections).
    type State: Default;

    fn language(&self) -> Language;
    fn grammar(&self) -> tree_sitter::Language;

    // -- traversal and classification -----------------------------------

    /// Classify a declaration node, or `None` when it is not a declaration.
    fn classify(&self, node: Node<'_>, source: &str, parent_is_type: bool) -> Option<SymbolKind>;

    /// Whether an unclassified node is a wrapper whose children should be
    /// walked with the current scope (`preproc_if`, `linkage_specification`,
    /// ...).
    fn should_recurse(&self, kind: &str) -> bool;

    /// Handle declaration shapes that need language-specific extraction
    /// (multiple declarators, containers, constants, ...). Returning `true`
    /// means the node was fully handled.
    fn item_override(
        &self,
        _walker: &mut Walker<'_, Self>,
        _node: Node<'_>,
        _parent: Option<&Parent>,
        _container: Option<&Container>,
        _extra: Extra,
    ) -> bool {
        false
    }

    /// Handle a child before it is walked (attribute buffering, Ruby
    /// `private` sections, file-scoped namespace openers).
    fn child_prelude(
        &self,
        _walker: &mut Walker<'_, Self>,
        _child: Node<'_>,
        _scope: &mut WalkScope,
        _pending: &mut Vec<String>,
    ) -> ChildAction {
        ChildAction::Continue
    }

    /// Called at the start of walking a body; may reset scope state.
    fn enter_body(&self, _state: &mut Self::State) -> Option<Self::State> {
        None
    }

    /// Restore the state saved by [`ClikeSpec::enter_body`].
    fn exit_body(&self, _state: &mut Self::State, _saved: Option<Self::State>) {}

    // -- names, metadata, visibility ------------------------------------

    /// Declaration name and an optional explicit qualified parent.
    fn declaration_name(&self, node: Node<'_>, source: &str) -> Option<(String, Option<String>)> {
        field_text(node, "name", source).map(split_qualified)
    }

    /// Visibility of a declaration, given its header text.
    fn visibility(
        &self,
        _state: &Self::State,
        _node: Node<'_>,
        _kind: SymbolKind,
        _header: &str,
    ) -> bool {
        true
    }

    /// Structured decorators/annotations/attributes of a declaration.
    fn attributes(&self, _node: Node<'_>, _source: &str) -> Vec<String> {
        Vec::new()
    }

    /// Structured generic/type parameters of a declaration.
    fn generics(&self, _node: Node<'_>, _source: &str) -> Vec<String> {
        Vec::new()
    }

    /// Body tokens of a constant/variable declaration.
    fn value_tokens(&self, _node: Node<'_>, _source: &str) -> Option<Vec<Token>> {
        None
    }

    // -- signature/body shape -------------------------------------------

    /// Declaration header text (up to the body), used for display and
    /// visibility checks.
    fn header_text(&self, node: Node<'_>, source: &str) -> String {
        default_header_text(node, source)
    }

    /// Whether parameters are replaced by placeholders in signature tokens.
    fn collects_params(&self) -> bool {
        true
    }

    /// Language-specific body-token padding (Bash keeps a stable minimal body).
    fn pad_body_tokens(&self, _tokens: &mut Vec<Token>) {}

    // -- namespaces and shared declarator rules -------------------------

    /// Namespace/package name, normalized for qualified names.
    fn namespace_name(&self, node: Node<'_>, source: &str) -> Option<String> {
        default_namespace_name(node, source)
    }

    /// PHP namespaces are absolute: `namespace X;` does not nest under the
    /// previous namespace.
    fn namespace_is_absolute(&self) -> bool {
        false
    }

    /// C++ `using X = ...` declarations can survive error recovery as plain
    /// declarations; they are aliases, not values.
    fn skips_using_alias_declaration(&self) -> bool {
        false
    }
}

/// One file being extracted.
pub(crate) struct Walker<'a, S: ClikeSpec> {
    spec: &'a S,
    source: &'a str,
    file: &'a str,
    symbols: Vec<Symbol>,
    containers: Vec<Container>,
    state: S::State,
    branch: Vec<String>,
}

/// Parse `source` and run the shared walker.
pub(crate) fn parse<S: ClikeSpec>(spec: &S, path: &str, source: &str) -> FileUnit {
    let mut parser = Parser::new();
    parser
        .set_language(&spec.grammar())
        .expect("failed to load grammar");
    let tree = parser
        .parse(source, None)
        .expect("tree-sitter returned no tree");
    let root = tree.root_node();
    let mut walker = Walker {
        spec,
        source,
        file: path,
        symbols: Vec::new(),
        containers: Vec::new(),
        state: S::State::default(),
        branch: Vec::new(),
    };
    walker.walk_children(root, None, None);

    let parse_quality = if root.has_error() {
        ParseQuality::Degraded
    } else {
        ParseQuality::Ok
    };
    let mut warnings = Vec::new();
    if parse_quality == ParseQuality::Degraded {
        if let Some((line, column)) = crate::common::first_syntax_error(root) {
            warnings.push(format!("{path}: syntax error at line {line}:{column}"));
        }
        for symbol in &mut walker.symbols {
            symbol.parse_quality = ParseQuality::Degraded;
        }
    }
    let mut symbols = walker.symbols;
    let mut containers = walker.containers;
    crate::common::dedupe_symbols(&mut symbols);
    crate::common::dedupe_containers(&mut containers);
    FileUnit::with_containers(
        path,
        spec.language(),
        source,
        symbols,
        containers,
        parse_quality,
        warnings,
    )
}

impl<'a, S: ClikeSpec> Walker<'a, S> {
    pub(crate) fn source(&self) -> &'a str {
        self.source
    }

    pub(crate) fn file(&self) -> &'a str {
        self.file
    }

    pub(crate) fn state(&self) -> &S::State {
        &self.state
    }

    pub(crate) fn state_mut(&mut self) -> &mut S::State {
        &mut self.state
    }

    // ------------------------------------------------------------------
    // Traversal
    // ------------------------------------------------------------------

    pub(crate) fn walk_children(
        &mut self,
        node: Node<'_>,
        parent: Option<&Parent>,
        container: Option<&Container>,
    ) {
        let saved_state = {
            let spec = self.spec;
            spec.enter_body(&mut self.state)
        };
        let mut scope = WalkScope::new(parent, container);
        let mut pending_attributes: Vec<String> = Vec::new();

        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        drop(cursor);
        for child in children {
            if is_comment(child.kind()) {
                continue;
            }
            let action = {
                let spec = self.spec;
                spec.child_prelude(self, child, &mut scope, &mut pending_attributes)
            };
            if action == ChildAction::Skip {
                continue;
            }
            let extra = if pending_attributes.is_empty() {
                Extra::default()
            } else {
                Extra {
                    decorators: std::mem::take(&mut pending_attributes),
                    generics: Vec::new(),
                }
            };
            self.walk_item(
                child,
                scope.parent.as_ref(),
                scope.container.as_ref(),
                extra,
            );
        }
        let spec = self.spec;
        spec.exit_body(&mut self.state, saved_state);
    }

    pub(crate) fn walk_item(
        &mut self,
        node: Node<'_>,
        parent: Option<&Parent>,
        container: Option<&Container>,
        extra: Extra,
    ) {
        if is_comment(node.kind()) {
            return;
        }
        let parent_is_type = parent.map(|parent| parent.is_type).unwrap_or(false);

        let handled = {
            let spec = self.spec;
            spec.item_override(self, node, parent, container, extra.clone())
        };
        if handled {
            return;
        }

        let classified = {
            let spec = self.spec;
            spec.classify(node, self.source, parent_is_type)
        };
        if let Some(symbol_kind) = classified {
            self.extract_classified(node, symbol_kind, parent, container, extra);
            return;
        }

        if self.spec.should_recurse(node.kind()) {
            if let Some(body) = node.child_by_field_name("body") {
                self.walk_children(body, parent, container);
            } else {
                self.walk_children(node, parent, container);
            }
        }
    }

    // ------------------------------------------------------------------
    // Generic declaration extraction
    // ------------------------------------------------------------------

    pub(crate) fn extract_classified(
        &mut self,
        node: Node<'_>,
        kind: SymbolKind,
        parent: Option<&Parent>,
        container: Option<&Container>,
        extra: Extra,
    ) {
        let declaration = {
            let spec = self.spec;
            spec.declaration_name(node, self.source)
        };
        let Some((name, explicit_parent)) = declaration else {
            return;
        };
        let parent_name = explicit_parent.or_else(|| parent.map(|p| p.name.clone()));
        let qualified_name = qualify(parent_name.as_deref(), &name);
        let body = node.child_by_field_name("body");
        let params = self.param_info(node, body);
        let signature_tokens = collect_header_tokens(node, self.source, body, &params.ranges);
        let signature_text = self.header_text(node);
        let mut decorators = extra.decorators;
        decorators.extend(self.attributes(node));
        let mut generics = extra.generics;
        generics.extend(self.generics(node));
        let metadata = SymbolMetadata {
            decorators,
            generics,
        };
        let body_tokens = self.body_tokens(node, kind, body, &params, &signature_tokens, &name);
        let is_public = self.symbol_is_public(node, kind);
        self.push_symbol(SymbolParts {
            kind,
            name: name.clone(),
            qualified_name: qualified_name.clone(),
            parent: parent_name,
            file: self.file.to_string(),
            range: range(node),
            signature_text,
            signature_tokens,
            body_tokens,
            is_public,
            metadata,
            container: container.map(|container| container.id.clone()),
        });
        if is_type_kind(kind) {
            if let Some(body) = body {
                let child_parent = Parent {
                    name: qualified_name,
                    is_type: true,
                };
                self.walk_children(body, Some(&child_parent), container);
            }
        }
    }

    fn body_tokens(
        &self,
        node: Node<'_>,
        kind: SymbolKind,
        body: Option<Node<'_>>,
        params: &ParamInfo,
        signature_tokens: &[Token],
        name: &str,
    ) -> Vec<Token> {
        let mut tokens = match kind {
            SymbolKind::Function | SymbolKind::Method => match body {
                Some(body) => collect_body_tokens(body, self.source, &params.names),
                None => signature_body_fingerprint(signature_tokens, name),
            },
            SymbolKind::Const | SymbolKind::Var => self
                .spec
                .value_tokens(node, self.source)
                .unwrap_or_else(|| signature_body_fingerprint(signature_tokens, name)),
            SymbolKind::Field => signature_body_fingerprint(signature_tokens, name),
            // `typedef`/`using` aliases have no body field; their signature
            // tokens carry the aliased type, so the filtered signature is the
            // stable body fingerprint.
            SymbolKind::TypeAlias => signature_body_fingerprint(signature_tokens, name),
            _ => body
                .map(|body| self.type_body_tokens(body))
                .unwrap_or_else(|| {
                    vec![
                        Token::new("type", kind.as_str(), false),
                        Token::new("empty", "", false),
                    ]
                }),
        };
        self.spec.pad_body_tokens(&mut tokens);
        tokens
    }

    /// Tokens of a type body, excluding nested declarations (possibly carrying
    /// their own symbols) so their rename/removal does not change the type's
    /// body hash.
    pub(crate) fn type_body_tokens(&self, body: Node<'_>) -> Vec<Token> {
        let mut out = Vec::new();
        let mut cursor = body.walk();
        for child in body.children(&mut cursor) {
            let classified = {
                let spec = self.spec;
                spec.classify(child, self.source, true)
            };
            if classified.is_some() {
                continue;
            }
            out.extend(collect_tokens(child, self.source, &TokenOptions::NONE));
        }
        if out.is_empty() {
            out.push(Token::new("type", "empty", false));
            out.push(Token::new("type", "body", false));
        }
        out
    }

    fn param_info(&self, node: Node<'_>, body: Option<Node<'_>>) -> ParamInfo {
        let mut info = ParamInfo {
            ranges: HashSet::new(),
            names: HashMap::new(),
        };
        if !self.spec.collects_params() {
            return info;
        }
        collect_param_info(node, self.source, body, &mut info);
        info
    }

    // ------------------------------------------------------------------
    // Shared construction and metadata helpers (used by language modules)
    // ------------------------------------------------------------------

    pub(crate) fn header_text(&self, node: Node<'_>) -> String {
        self.spec.header_text(node, self.source)
    }

    pub(crate) fn header_tokens(&self, node: Node<'_>, body: Option<Node<'_>>) -> Vec<Token> {
        collect_header_tokens(node, self.source, body, &HashSet::new())
    }

    pub(crate) fn attributes(&self, node: Node<'_>) -> Vec<String> {
        self.spec.attributes(node, self.source)
    }

    pub(crate) fn generics(&self, node: Node<'_>) -> Vec<String> {
        self.spec.generics(node, self.source)
    }

    pub(crate) fn symbol_is_public(&self, node: Node<'_>, kind: SymbolKind) -> bool {
        let header = self.header_text(node);
        self.spec.visibility(&self.state, node, kind, &header)
    }

    pub(crate) fn make_container(
        &self,
        kind: ContainerKind,
        name: impl Into<String>,
        origin: ContainerOrigin,
        parent: Option<&Container>,
        range: SourceRange,
        is_public: bool,
    ) -> Container {
        crate::common::make_container(kind, name, origin, parent, self.file, range, is_public)
    }

    pub(crate) fn push_symbol(&mut self, parts: SymbolParts) {
        let mut symbol = make_symbol(parts);
        if !self.branch.is_empty() {
            symbol.set_branch(self.branch.join(" > "));
        }
        self.symbols.push(symbol);
    }

    /// Walk a preprocessor branch body with a branch label on the stack.
    pub(crate) fn with_branch<F>(&mut self, label: String, body: F)
    where
        F: FnOnce(&mut Self),
    {
        self.branch.push(label);
        body(self);
        self.branch.pop();
    }

    pub(crate) fn push_container(&mut self, container: Container) -> Container {
        self.containers.push(container.clone());
        container
    }

    /// Create the namespace container and its `Module` declaration symbol.
    /// The declaration symbol references the *parent* container and its
    /// qualified name matches the container's, so the matcher can suppress it.
    pub(crate) fn open_namespace(
        &mut self,
        node: Node<'_>,
        parent: Option<&Parent>,
        container: Option<&Container>,
    ) -> Option<Container> {
        let name = self.spec.namespace_name(node, self.source)?;
        // PHP namespace declarations are absolute: a following `namespace X;`
        // starts a new top-level namespace instead of nesting under the
        // previous one. The other languages nest by source position.
        let (parent, container) = if self.spec.namespace_is_absolute() {
            (None, None)
        } else {
            (parent, container)
        };
        let body = node.child_by_field_name("body");
        let signature_tokens = self.header_tokens(node, body);
        let signature_text = self.header_text(node);
        let namespace = self.make_container(
            ContainerKind::Namespace,
            name.clone(),
            ContainerOrigin::Unspecified,
            container,
            range(node),
            true,
        );
        let qualified_name = namespace.qualified_name.clone();
        let parent_name = parent.map(|parent| parent.name.clone());
        self.push_symbol(SymbolParts {
            kind: SymbolKind::Module,
            name,
            qualified_name,
            parent: parent_name,
            file: self.file.to_string(),
            range: range(node),
            signature_text,
            signature_tokens,
            body_tokens: vec![Token::new("type", "namespace", false)],
            is_public: true,
            metadata: SymbolMetadata::default(),
            container: container.map(|container| container.id.clone()),
        });
        Some(self.push_container(namespace))
    }

    /// Open a namespace with a body, walk it, and fall back to the parent scope
    /// for anonymous namespaces.
    pub(crate) fn scoped_namespace_block(
        &mut self,
        node: Node<'_>,
        parent: Option<&Parent>,
        container: Option<&Container>,
    ) {
        let body = node.child_by_field_name("body");
        match self.open_namespace(node, parent, container) {
            Some(namespace) => {
                if let Some(body) = body {
                    let child_parent = Parent {
                        name: namespace.qualified_name.clone(),
                        is_type: false,
                    };
                    self.walk_children(body, Some(&child_parent), Some(&namespace));
                }
            }
            // Anonymous namespace (PHP `namespace { }`): recurse without a new
            // scope so existing qualified names are unchanged.
            None => {
                if let Some(body) = body {
                    self.walk_children(body, parent, container);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shared extraction rules
// ---------------------------------------------------------------------------

/// Extract file-scope value declarations for the C/C++ declarator shape.
///
/// Shared by the C and C++ specs; the only difference between them is the C++
/// `using` alias recovery hook.
pub(crate) fn c_family_declaration<S: ClikeSpec>(
    walker: &mut Walker<'_, S>,
    node: Node<'_>,
    parent: Option<&Parent>,
    container: Option<&Container>,
    extra: Extra,
) {
    let source = walker.source();
    if walker.spec.skips_using_alias_declaration() && walker.header_text(node).starts_with("using ")
    {
        return;
    }
    let declarators = field_children(node, "declarator");
    if declarators.is_empty() {
        return;
    }
    let mut decorators = extra.decorators;
    decorators.extend(walker.attributes(node));
    let generics = extra.generics;
    let is_const = has_type_qualifier(node, source, &["const", "constexpr", "constinit"]);
    let is_static = has_storage_class(node, source, "static");
    let is_extern = has_storage_class(node, source, "extern");
    let signature_tokens = walker.header_tokens(node, None);
    let signature_text = walker.header_text(node);
    let parent_name = parent.map(|parent| parent.name.clone());
    for declarator in declarators {
        if is_function_prototype(declarator) {
            continue;
        }
        let complex_variable = contains_kind(declarator, "function_declarator")
            && (contains_kind(declarator, "pointer_declarator")
                || contains_kind(declarator, "array_declarator"));
        let Some(raw_name) = declarator_text(declarator, source) else {
            continue;
        };
        let raw_name = raw_name.trim();
        if raw_name.is_empty() || raw_name == "{" || raw_name == "}" {
            continue;
        }
        let (name, explicit_parent) = split_qualified(raw_name);
        let value = if declarator.kind() == "init_declarator" {
            declarator.child_by_field_name("value")
        } else {
            None
        };
        if value.is_none() && (is_extern || (!is_const && !complex_variable)) {
            continue;
        }
        let kind = if is_const {
            SymbolKind::Const
        } else {
            SymbolKind::Var
        };
        let effective_parent = explicit_parent.as_deref().or(parent_name.as_deref());
        let qualified_name = qualify(effective_parent, &name);
        let body_tokens = match value {
            Some(value) => collect_tokens(value, source, &TokenOptions::NONE),
            None => signature_body_fingerprint(&signature_tokens, &name),
        };
        walker.push_symbol(SymbolParts {
            kind,
            name: name.clone(),
            qualified_name,
            parent: parent_name.clone(),
            file: walker.file().to_string(),
            range: range(node),
            signature_text: signature_text.clone(),
            signature_tokens: signature_tokens.clone(),
            body_tokens,
            is_public: !is_static,
            metadata: SymbolMetadata {
                decorators: decorators.clone(),
                generics: generics.clone(),
            },
            container: container.map(|container| container.id.clone()),
        });
    }
}

/// A function *prototype* (`void f(int);`) is skipped: functions are extracted
/// from definitions. A function pointer variable (`void (*fp)(int) = f;`) is
/// not a prototype, even though its declarator contains a function declarator.
fn is_function_prototype(declarator: Node<'_>) -> bool {
    let declarator = if declarator.kind() == "init_declarator" {
        let Some(inner) = declarator.child_by_field_name("declarator") else {
            return false;
        };
        inner
    } else {
        declarator
    };
    if declarator.kind() != "function_declarator" {
        return false;
    }
    declarator
        .child_by_field_name("declarator")
        .map(|inner| {
            matches!(
                inner.kind(),
                "identifier" | "qualified_identifier" | "field_identifier" | "type_identifier"
            )
        })
        .unwrap_or(false)
}

/// Header text used by most grammars: source up to the first `{`, without a
/// trailing `;`. Ruby overrides this with a line-based rule.
fn default_header_text(node: Node<'_>, source: &str) -> String {
    let text = node_text(node, source);
    let header = text.split('{').next().unwrap_or(&text).trim();
    header.trim_end_matches(';').trim().to_string()
}

fn default_namespace_name(node: Node<'_>, source: &str) -> Option<String> {
    let name_node = node.child_by_field_name("name")?;
    let raw = normalized_text(name_node, source);
    if raw.is_empty() {
        None
    } else {
        Some(raw)
    }
}

fn has_type_qualifier(node: Node<'_>, source: &str, qualifiers: &[&str]) -> bool {
    named_children(node).into_iter().any(|child| {
        child.kind() == "type_qualifier" && qualifiers.contains(&node_text(child, source).as_str())
    })
}

fn has_storage_class(node: Node<'_>, source: &str, class: &str) -> bool {
    named_children(node)
        .into_iter()
        .any(|child| child.kind() == "storage_class_specifier" && node_text(child, source) == class)
}

/// A declaration body fingerprint that stays stable across a rename: signature
/// tokens minus the symbol name, padded to six tokens.
pub(crate) fn signature_body_fingerprint(signature_tokens: &[Token], name: &str) -> Vec<Token> {
    let qualified_suffix = format!("::{name}");
    let mut tokens: Vec<Token> = signature_tokens
        .iter()
        .filter(|token| {
            let text = token.text.as_ref();
            text != name && !text.ends_with(&qualified_suffix)
        })
        .cloned()
        .collect();
    while tokens.len() < 6 {
        tokens.push(Token::new("body", "abstract", false));
    }
    tokens
}

/// Stable abstract body for declarations with no extractable body.
pub(crate) fn abstract_body() -> Vec<Token> {
    (0..6)
        .map(|_| Token::new("body", "abstract", false))
        .collect()
}

/// Join a qualified parent and a local name.
pub(crate) fn qualify(parent: Option<&str>, name: &str) -> String {
    match parent {
        Some(parent) if !parent.is_empty() => format!("{parent}.{name}"),
        _ => name.to_string(),
    }
}

pub(crate) fn split_qualified(value: &str) -> (String, Option<String>) {
    let value = value.trim();
    if let Some((prefix, name)) = value.rsplit_once("::") {
        if !name.is_empty() {
            return (name.to_string(), Some(prefix.replace("::", ".")));
        }
    }
    (value.to_string(), None)
}

pub(crate) fn is_type_kind(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Class
            | SymbolKind::Interface
            | SymbolKind::Struct
            | SymbolKind::Enum
            | SymbolKind::TypeAlias
            | SymbolKind::Module
    )
}

pub(crate) fn field_children<'t>(node: Node<'t>, field: &str) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let mut cursor = node.walk();
    if cursor.goto_first_child() {
        loop {
            if cursor.field_name() == Some(field) {
                out.push(cursor.node());
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }
    out
}

pub(crate) fn child_by_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named_children(node)
        .into_iter()
        .find(|child| child.kind() == kind)
}

pub(crate) fn named_children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
    children
}

/// Recursively find the textual name of a C/C++ declarator.
pub(crate) fn declarator_text(node: Node<'_>, source: &str) -> Option<String> {
    if matches!(
        node.kind(),
        "identifier"
            | "field_identifier"
            | "type_identifier"
            | "namespace_identifier"
            | "operator_name"
            | "destructor_name"
            | "qualified_identifier"
    ) {
        return Some(node_text(node, source));
    }
    if let Some(name) = node.child_by_field_name("name") {
        return Some(node_text(name, source));
    }
    if let Some(declarator) = node.child_by_field_name("declarator") {
        if let Some(name) = declarator_text(declarator, source) {
            return Some(name);
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(name) = declarator_text(child, source) {
            return Some(name);
        }
    }
    None
}

pub(crate) fn contains_kind(node: Node<'_>, kind: &str) -> bool {
    if node.kind() == kind {
        return true;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if contains_kind(child, kind) {
            return true;
        }
    }
    false
}

/// Base target type of an `impl`/`extension`: strips generic arguments,
/// lifetimes and path prefixes so a target rename can be normalized and a
/// generic-parameter change is a container *signature* change instead.
pub(crate) fn base_type_name(node: Node<'_>, source: &str) -> String {
    match node.kind() {
        "generic_type" | "generic_type_with_turbofish" => node
            .child_by_field_name("type")
            .map(|inner| base_type_name(inner, source))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| normalized_text(node, source)),
        "scoped_type_identifier" | "qualified_type" => node
            .child_by_field_name("name")
            .map(|inner| base_type_name(inner, source))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| normalized_text(node, source)),
        "reference_type" | "pointer_type" => node
            .child_by_field_name("type")
            .map(|inner| base_type_name(inner, source))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| normalized_text(node, source)),
        "user_type" => node
            .child_by_field_name("name")
            .map(|inner| base_type_name(inner, source))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| normalized_text(node, source)),
        _ => node_text(node, source),
    }
}

struct ParamInfo {
    ranges: HashSet<(usize, usize)>,
    names: HashMap<String, String>,
}

fn collect_param_info(node: Node<'_>, source: &str, body: Option<Node<'_>>, info: &mut ParamInfo) {
    if let Some(body) = body {
        if node.start_byte() == body.start_byte() && node.end_byte() == body.end_byte() {
            return;
        }
    }
    if !is_comment(node.kind()) {
        let is_param = matches!(
            node.kind(),
            "parameter"
                | "parameter_declaration"
                | "optional_parameter_declaration"
                | "variadic_parameter_declaration"
                | "formal_parameter"
                | "simple_parameter"
                | "property_promotion_parameter"
        );
        if is_param {
            let name = node
                .child_by_field_name("name")
                .or_else(|| {
                    node.child_by_field_name("pattern")
                        .filter(|pattern| pattern.kind() == "identifier")
                })
                .or_else(|| {
                    node.child_by_field_name("declarator")
                        .and_then(last_identifier)
                });
            if let Some(name) = name {
                let text = node_text(name, source);
                if !text.is_empty() {
                    let next = info.names.len();
                    let placeholder = info
                        .names
                        .entry(text.clone())
                        .or_insert_with(|| format!("$p{next}"))
                        .clone();
                    if let Some(stripped) = text.strip_prefix('$') {
                        info.names
                            .entry(stripped.to_string())
                            .or_insert(placeholder);
                    }
                    insert_ranges(name, &mut info.ranges);
                }
            }
        }
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_param_info(child, source, body, info);
    }
}

fn last_identifier(node: Node<'_>) -> Option<Node<'_>> {
    let mut found = None;
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if let Some(id) = last_identifier(child) {
            found = Some(id);
        }
    }
    if found.is_none() && node.kind().contains("identifier") {
        found = Some(node);
    }
    found
}

fn insert_ranges(node: Node<'_>, ranges: &mut HashSet<(usize, usize)>) {
    ranges.insert((node.start_byte(), node.end_byte()));
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        insert_ranges(child, ranges);
    }
}

fn collect_body_tokens(
    body: Node<'_>,
    source: &str,
    params: &HashMap<String, String>,
) -> Vec<Token> {
    let mut out = Vec::new();
    collect_body_into(body, source, params, &mut out);
    out
}

fn collect_body_into(
    node: Node<'_>,
    source: &str,
    params: &HashMap<String, String>,
    out: &mut Vec<Token>,
) {
    if is_comment(node.kind()) {
        return;
    }
    if node.child_count() == 0 {
        if let Ok(text) = node.utf8_text(source.as_bytes()) {
            let text = text.trim();
            if !text.is_empty() {
                let text = if is_ident_kind(node.kind()) && !is_member_name(node) {
                    params
                        .get(text)
                        .cloned()
                        .unwrap_or_else(|| text.to_string())
                } else {
                    text.to_string()
                };
                out.push(Token::new(node.kind(), text, is_ident_kind(node.kind())));
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_body_into(child, source, params, out);
    }
}

fn is_member_name(node: Node<'_>) -> bool {
    node.parent()
        .map(|parent| {
            matches!(
                parent.kind(),
                "field_expression"
                    | "member_access_expression"
                    | "field_access"
                    | "navigation_expression"
                    | "scoped_identifier"
                    | "qualified_identifier"
            )
        })
        .unwrap_or(false)
}

fn collect_header_tokens(
    node: Node<'_>,
    source: &str,
    body: Option<Node<'_>>,
    params: &HashSet<(usize, usize)>,
) -> Vec<Token> {
    let mut out = Vec::new();
    collect_header_into(node, source, body, params, &mut out);
    strip_trailing_commas(&mut out);
    out
}

fn strip_trailing_commas(tokens: &mut Vec<Token>) {
    if tokens.len() < 2 {
        return;
    }
    let mut out = Vec::with_capacity(tokens.len());
    for (idx, token) in tokens.iter().enumerate() {
        if token.text.as_ref() == ","
            && tokens
                .get(idx + 1)
                .map(|next| matches!(next.text.as_ref(), ")" | "]" | "}"))
                .unwrap_or(false)
        {
            continue;
        }
        out.push(token.clone());
    }
    *tokens = out;
}

fn collect_header_into(
    node: Node<'_>,
    source: &str,
    body: Option<Node<'_>>,
    params: &HashSet<(usize, usize)>,
    out: &mut Vec<Token>,
) {
    if let Some(body) = body {
        if node.start_byte() == body.start_byte() && node.end_byte() == body.end_byte() {
            return;
        }
    }
    if is_comment(node.kind()) {
        return;
    }
    if node.child_count() == 0 {
        if let Ok(text) = node.utf8_text(source.as_bytes()) {
            let text = text.trim();
            if !text.is_empty() {
                let text = if params.contains(&(node.start_byte(), node.end_byte())) {
                    "$param".to_string()
                } else {
                    text.to_string()
                };
                out.push(Token::new(node.kind(), text, is_ident_kind(node.kind())));
            }
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_header_into(child, source, body, params, out);
    }
}

fn is_comment(kind: &str) -> bool {
    matches!(
        kind,
        "comment" | "line_comment" | "block_comment" | "doc_comment"
    )
}

fn is_ident_kind(kind: &str) -> bool {
    kind.contains("identifier") || matches!(kind, "name" | "variable_name" | "word" | "constant")
}
