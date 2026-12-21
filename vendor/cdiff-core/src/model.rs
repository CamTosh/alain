use serde::{Deserialize, Serialize};

pub type Hash = [u8; 32];

macro_rules! languages {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "lowercase")]
        pub enum Language {
            $($variant,)+
        }

        impl Language {
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Language::$variant => $name,)+
                }
            }
        }
    };
}

languages! {
    TypeScript => "typescript",
    JavaScript => "javascript",
    Tsx => "tsx",
    Python => "python",
    Go => "go",
    Rust => "rust",
    Php => "php",
    C => "c",
    Cpp => "cpp",
    Zig => "zig",
    Java => "java",
    CSharp => "csharp",
    Swift => "swift",
    Ruby => "ruby",
    Bash => "bash",
    Json => "json",
    Yaml => "yaml",
    Toml => "toml",
    Sql => "sql",
    Markdown => "markdown",
    Prisma => "prisma",
}

impl Language {
    /// Code languages backed by a tree-sitter adapter.
    ///
    /// Document formats are deliberately not in `ALL`: they are handled by the
    /// heuristic extractors in `cdiff_lang::documents`, not by a grammar adapter.
    /// See [`Language::DOCUMENTS`].
    pub const ALL: &'static [Language] = &[
        Language::TypeScript,
        Language::JavaScript,
        Language::Tsx,
        Language::Python,
        Language::Go,
        Language::Rust,
        Language::Php,
        Language::C,
        Language::Cpp,
        Language::Zig,
        Language::Java,
        Language::CSharp,
        Language::Swift,
        Language::Ruby,
        Language::Bash,
    ];

    /// Structured document formats with a non-tree-sitter extractor (JSON, YAML,
    /// TOML, SQL, Markdown and Prisma).
    pub const DOCUMENTS: &'static [Language] = &[
        Language::Json,
        Language::Yaml,
        Language::Toml,
        Language::Sql,
        Language::Markdown,
        Language::Prisma,
    ];

    pub fn is_document(self) -> bool {
        matches!(
            self,
            Language::Json
                | Language::Yaml
                | Language::Toml
                | Language::Sql
                | Language::Markdown
                | Language::Prisma
        )
    }

    pub fn from_extension(path: &str) -> Option<Self> {
        let path = path.to_ascii_lowercase();
        if path.ends_with(".tsx") {
            Some(Language::Tsx)
        } else if path.ends_with(".ts") || path.ends_with(".mts") || path.ends_with(".cts") {
            Some(Language::TypeScript)
        } else if path.ends_with(".js")
            || path.ends_with(".mjs")
            || path.ends_with(".cjs")
            || path.ends_with(".jsx")
        {
            Some(Language::JavaScript)
        } else if path.ends_with(".py") || path.ends_with(".pyi") {
            Some(Language::Python)
        } else if path.ends_with(".go") {
            Some(Language::Go)
        } else if path.ends_with(".rs") {
            Some(Language::Rust)
        } else if path.ends_with(".php") || path.ends_with(".phtml") {
            Some(Language::Php)
        } else if path.ends_with(".c") || path.ends_with(".h") {
            Some(Language::C)
        } else if path.ends_with(".cc")
            || path.ends_with(".cpp")
            || path.ends_with(".cxx")
            || path.ends_with(".hpp")
            || path.ends_with(".hh")
            || path.ends_with(".hxx")
            || path.ends_with(".ipp")
        {
            Some(Language::Cpp)
        } else if path.ends_with(".zig") {
            Some(Language::Zig)
        } else if path.ends_with(".java") {
            Some(Language::Java)
        } else if path.ends_with(".cs") {
            Some(Language::CSharp)
        } else if path.ends_with(".swift") {
            Some(Language::Swift)
        } else if path.ends_with(".rb") || path.ends_with(".rake") {
            Some(Language::Ruby)
        } else if path.ends_with(".sh") || path.ends_with(".bash") {
            Some(Language::Bash)
        } else if path.ends_with(".json") || path.ends_with(".jsonc") {
            Some(Language::Json)
        } else if path.ends_with(".yaml") || path.ends_with(".yml") {
            Some(Language::Yaml)
        } else if path.ends_with(".toml") {
            Some(Language::Toml)
        } else if path.ends_with(".sql") || path.ends_with(".psql") {
            Some(Language::Sql)
        } else if path.ends_with(".md") || path.ends_with(".markdown") {
            Some(Language::Markdown)
        } else if path.ends_with(".prisma") {
            Some(Language::Prisma)
        } else {
            None
        }
    }
}

impl std::str::FromStr for Language {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "typescript" | "ts" => Ok(Language::TypeScript),
            "javascript" | "js" | "mjs" | "cjs" => Ok(Language::JavaScript),
            "tsx" => Ok(Language::Tsx),
            "python" | "py" => Ok(Language::Python),
            "go" | "golang" => Ok(Language::Go),
            "rust" | "rs" => Ok(Language::Rust),
            "php" => Ok(Language::Php),
            "c" => Ok(Language::C),
            "cpp" | "c++" | "cxx" => Ok(Language::Cpp),
            "zig" => Ok(Language::Zig),
            "java" => Ok(Language::Java),
            "csharp" | "c#" | "cs" => Ok(Language::CSharp),
            "swift" => Ok(Language::Swift),
            "ruby" | "rb" => Ok(Language::Ruby),
            "bash" | "sh" | "shell" => Ok(Language::Bash),
            "json" => Ok(Language::Json),
            "yaml" | "yml" => Ok(Language::Yaml),
            "toml" => Ok(Language::Toml),
            "sql" => Ok(Language::Sql),
            "markdown" | "md" => Ok(Language::Markdown),
            "prisma" => Ok(Language::Prisma),
            other => Err(format!(
                "unsupported language `{other}` (expected typescript, javascript, tsx, python, go, rust, php, c, cpp, zig, java, csharp, swift, ruby, bash, json, yaml, toml, sql or markdown)"
            )),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Function,
    Method,
    Class,
    Interface,
    TypeAlias,
    Struct,
    Enum,
    Const,
    Var,
    Module,
    Field,
    Macro,
}

impl SymbolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SymbolKind::Function => "function",
            SymbolKind::Method => "method",
            SymbolKind::Class => "class",
            SymbolKind::Interface => "interface",
            SymbolKind::TypeAlias => "type_alias",
            SymbolKind::Struct => "struct",
            SymbolKind::Enum => "enum",
            SymbolKind::Const => "const",
            SymbolKind::Var => "var",
            SymbolKind::Module => "module",
            SymbolKind::Field => "field",
            SymbolKind::Macro => "macro",
        }
    }
}

impl std::str::FromStr for SymbolKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "function" | "functions" | "fn" => Ok(SymbolKind::Function),
            "method" | "methods" => Ok(SymbolKind::Method),
            "class" | "classes" => Ok(SymbolKind::Class),
            "interface" | "interfaces" => Ok(SymbolKind::Interface),
            "type" | "type_alias" | "alias" => Ok(SymbolKind::TypeAlias),
            "struct" | "structs" => Ok(SymbolKind::Struct),
            "enum" | "enums" => Ok(SymbolKind::Enum),
            "const" | "consts" | "constant" | "constants" => Ok(SymbolKind::Const),
            "var" | "vars" | "variable" | "variables" => Ok(SymbolKind::Var),
            "module" | "modules" | "namespace" => Ok(SymbolKind::Module),
            "field" | "fields" | "property" | "properties" => Ok(SymbolKind::Field),
            "macro" | "macros" => Ok(SymbolKind::Macro),
            other => Err(format!(
                "unknown symbol kind `{other}` (expected function, method, class, interface, type, struct, enum, const, var, module, field or macro)"
            )),
        }
    }
}

/// Parse one comma-separated kind list, preserving order and dropping
/// duplicates.
pub fn parse_symbol_kinds(values: &[String]) -> Result<Vec<SymbolKind>, String> {
    let mut kinds = Vec::new();
    for value in values {
        for part in value
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            let kind: SymbolKind = part.parse()?;
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    Ok(kinds)
}

/// Structured declaration metadata that is part of the public API but is not
/// a declaration of its own.
///
/// Decorators, annotations and attributes are kept as source text, in source
/// order. Generic/type parameters are kept one entry per parameter, without the
/// enclosing angle brackets, so a caller can tell `T` from `T: Clone`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SymbolMetadata {
    pub decorators: Vec<String>,
    pub generics: Vec<String>,
}

impl SymbolMetadata {
    pub fn is_empty(&self) -> bool {
        self.decorators.is_empty() && self.generics.is_empty()
    }

    /// Canonical form used for hashing. Separators are chosen so that moving a
    /// decorator from one declaration to another always changes the hash.
    pub fn canonical(&self) -> String {
        let mut out = String::new();
        if !self.decorators.is_empty() {
            out.push_str("decorators=");
            out.push_str(&self.decorators.join("\u{1f}"));
        }
        if !self.generics.is_empty() {
            out.push_str(";generics=");
            out.push_str(&self.generics.join("\u{1f}"));
        }
        out
    }
}

/// A container groups declarations under a named or target-bound scope.
///
/// Containers are meaningful for languages where the scope is public API and
/// can move independently of the declarations inside it: Rust `impl`/`trait`
/// blocks, C++/C#/PHP/TypeScript namespaces, Rust modules, Swift extensions and
/// Ruby modules. A class body is deliberately not a container: classes and
/// structs are ordinary symbols.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerKind {
    Impl,
    Trait,
    Namespace,
    Module,
    Extension,
}

impl ContainerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ContainerKind::Impl => "impl",
            ContainerKind::Trait => "trait",
            ContainerKind::Namespace => "namespace",
            ContainerKind::Module => "module",
            ContainerKind::Extension => "extension",
        }
    }
}

/// Rust `impl` origin. Inherent impls add methods to a type directly; trait
/// impls satisfy a named trait. The distinction is public API: moving a method
/// from `impl User` to `impl Display for User` changes what callers can do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ContainerOrigin {
    #[default]
    Unspecified,
    Inherent,
    Trait(String),
}

impl ContainerOrigin {
    pub fn is_inherent(&self) -> bool {
        matches!(self, ContainerOrigin::Inherent)
    }

    pub fn trait_name(&self) -> Option<&str> {
        match self {
            ContainerOrigin::Trait(name) => Some(name.as_str()),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Container {
    /// Unique within a `FileUnit`; symbols reference it from `Symbol.container`.
    pub id: String,
    pub kind: ContainerKind,
    /// The local name: a local module/namespace/trait segment, or the target
    /// type of an `impl`/`extension`.
    pub name: String,
    /// Parent path plus local name, using `.` like symbol qualified names.
    pub qualified_name: String,
    pub origin: ContainerOrigin,
    /// Parent container id for nested namespaces/modules.
    pub parent: Option<String>,
    pub file: String,
    pub range: SourceRange,
    pub is_public: bool,
    /// Header of the container declaration (generic parameters, trait bounds,
    /// where clauses, attributes), excluding the body and excluding nothing
    /// else. `impl<'src, T> Keyed for Alias<'src, T>` has a different signature
    /// than `impl<T> Keyed for Alias<T>` even though both are named `Alias`.
    pub signature_text: String,
    pub signature_tokens: Vec<Token>,
    pub signature_hash: Hash,
}

impl Container {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        kind: ContainerKind,
        name: impl Into<String>,
        origin: ContainerOrigin,
        parent: Option<&Container>,
        file: impl Into<String>,
        range: SourceRange,
        is_public: bool,
    ) -> Self {
        let name = name.into();
        let qualified_name = match parent {
            Some(parent) if !parent.qualified_name.is_empty() => {
                format!("{}.{}", parent.qualified_name, name)
            }
            _ => name.clone(),
        };
        let file = file.into();
        let id = format!(
            "ctr_{}",
            short_hash(&format!(
                "{}:{}:{}:{}",
                kind.as_str(),
                qualified_name,
                file,
                range.start_line
            ))
        );
        Self {
            id,
            kind,
            name,
            qualified_name,
            origin,
            parent: parent.map(|parent| parent.id.clone()),
            file,
            range,
            is_public,
            signature_text: String::new(),
            signature_tokens: Vec::new(),
            signature_hash: crate::hash::hash_bytes(b""),
        }
    }

    /// Attach the declaration header used to detect generic/attribute changes
    /// on the container itself. The header should include the target type so a
    /// renamed target can be normalized through the symbol rename map.
    pub fn with_signature(mut self, text: impl Into<String>, tokens: Vec<Token>) -> Self {
        self.signature_text = text.into();
        self.signature_hash =
            crate::hash::hash_tokens(&format!("container:{}", self.kind.as_str()), &tokens);
        self.signature_tokens = tokens;
        self
    }

    /// Human-facing name for change output: `Display for User` for trait impls.
    pub fn display_name(&self) -> String {
        match (&self.origin, self.kind) {
            (ContainerOrigin::Trait(trait_name), ContainerKind::Impl) => {
                format!("{trait_name} for {}", self.name)
            }
            _ => self.name.clone(),
        }
    }

    pub fn origin_label(&self) -> String {
        match &self.origin {
            ContainerOrigin::Unspecified => String::new(),
            ContainerOrigin::Inherent => "inherent".to_string(),
            ContainerOrigin::Trait(name) => format!("trait:{name}"),
        }
    }
}

fn short_hash(input: &str) -> String {
    let hash = blake3::hash(input.as_bytes());
    hash.to_hex()[..12].to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Token {
    pub kind: &'static str,
    pub text: Box<str>,
    pub is_ident: bool,
}

impl Token {
    pub fn new(kind: &'static str, text: impl Into<Box<str>>, is_ident: bool) -> Self {
        Self {
            kind,
            text: text.into(),
            is_ident,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRange {
    pub start_line: u32,
    pub start_column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

#[derive(Clone, Debug)]
pub struct Symbol {
    pub id: String,
    pub kind: SymbolKind,
    pub name: String,
    pub qualified_name: String,
    pub parent: Option<String>,
    /// Structured decorators/attributes and generic parameters of the
    /// declaration. Part of the signature hash.
    pub metadata: SymbolMetadata,
    /// Id of the nearest enclosing [`Container`], when one was extracted.
    pub container: Option<String>,
    pub file: String,
    pub range: SourceRange,
    pub signature_text: String,
    pub signature_tokens: Vec<Token>,
    pub body_tokens: Vec<Token>,
    pub signature_hash: Hash,
    pub body_hash: Hash,
    pub identity_hash: Hash,
    pub shingles: Vec<u64>,
    pub is_public: bool,
    /// Preprocessor branch path, e.g. `#ifdef FEATURE` or
    /// `#ifdef FEATURE > #else`. `None` for unconditional declarations.
    pub branch: Option<String>,
    pub parse_quality: ParseQuality,
}

impl Symbol {
    pub fn identity_parts(&self) -> (&SymbolKind, &str, &Hash, &Hash) {
        (
            &self.kind,
            self.name.as_str(),
            &self.signature_hash,
            &self.body_hash,
        )
    }

    pub fn loc(&self) -> usize {
        self.body_tokens.len()
    }

    /// Attach a preprocessor branch path and fold it into the identity hashes.
    ///
    /// Two definitions of the same name under different branches are distinct
    /// declarations; the branch is part of the signature so a branch condition
    /// change is reported as a modify rather than a remove + add.
    pub fn set_branch(&mut self, branch: impl Into<String>) {
        let branch = branch.into();
        let label = format!(
            "sig:{}:{}:branch={}",
            self.kind.as_str(),
            self.metadata.canonical(),
            branch
        );
        self.signature_hash = crate::hash::hash_tokens(&label, &self.signature_tokens);
        self.identity_hash = crate::hash::hash_identity(
            self.kind.as_str(),
            &self.name,
            &self.signature_hash,
            &self.body_hash,
        );
        self.branch = Some(branch);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParseQuality {
    Ok,
    Degraded,
}

#[derive(Clone, Debug)]
pub struct FileUnit {
    pub path: String,
    pub language: Language,
    pub source_hash: Hash,
    pub symbols: Vec<Symbol>,
    /// Structural scopes that are not themselves declarations (or that declare
    /// a scope whose changes are reported as container changes).
    pub containers: Vec<Container>,
    /// Import/include/module specifiers, normalized and deduplicated.
    pub imports: Vec<String>,
    pub parse_quality: ParseQuality,
    pub warnings: Vec<String>,
}

impl FileUnit {
    pub fn new(
        path: impl Into<String>,
        language: Language,
        source: &str,
        symbols: Vec<Symbol>,
        parse_quality: ParseQuality,
        warnings: Vec<String>,
    ) -> Self {
        Self::with_containers(
            path,
            language,
            source,
            symbols,
            Vec::new(),
            parse_quality,
            warnings,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_containers(
        path: impl Into<String>,
        language: Language,
        source: &str,
        symbols: Vec<Symbol>,
        containers: Vec<Container>,
        parse_quality: ParseQuality,
        warnings: Vec<String>,
    ) -> Self {
        Self {
            path: path.into(),
            language,
            source_hash: crate::hash::hash_bytes(source.as_bytes()),
            symbols,
            containers,
            imports: Vec::new(),
            parse_quality,
            warnings,
        }
    }

    pub fn with_imports(mut self, imports: Vec<String>) -> Self {
        self.imports = imports;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::Language;
    use std::collections::HashSet;

    #[test]
    fn all_lists_each_language_once() {
        let mut names = HashSet::new();
        for &language in Language::ALL {
            assert!(
                names.insert(language.as_str()),
                "duplicate entry for {}",
                language.as_str()
            );
        }
        assert_eq!(names.len(), Language::ALL.len());
    }

    #[test]
    fn every_language_round_trips_through_its_name_and_extension() {
        let extensions = [
            (Language::TypeScript, "a.ts"),
            (Language::JavaScript, "a.js"),
            (Language::Tsx, "a.tsx"),
            (Language::Python, "a.py"),
            (Language::Go, "a.go"),
            (Language::Rust, "a.rs"),
            (Language::Php, "a.php"),
            (Language::C, "a.c"),
            (Language::Cpp, "a.cpp"),
            (Language::Zig, "a.zig"),
            (Language::Java, "a.java"),
            (Language::CSharp, "a.cs"),
            (Language::Swift, "a.swift"),
            (Language::Ruby, "a.rb"),
            (Language::Bash, "a.sh"),
        ];
        assert_eq!(
            extensions.len(),
            Language::ALL.len(),
            "extend this table when adding a language"
        );
        for (language, path) in extensions {
            assert_eq!(language.as_str().parse::<Language>().unwrap(), language);
            assert_eq!(Language::from_extension(path), Some(language), "{path}");
        }
    }

    #[test]
    fn document_languages_round_trip_and_are_not_in_code_all() {
        let extensions = [
            (Language::Json, "a.json"),
            (Language::Yaml, "a.yaml"),
            (Language::Yaml, "a.yml"),
            (Language::Toml, "a.toml"),
            (Language::Sql, "a.sql"),
            (Language::Markdown, "a.md"),
            (Language::Markdown, "a.markdown"),
            (Language::Prisma, "schema.prisma"),
        ];
        for (language, path) in extensions {
            assert_eq!(language.as_str().parse::<Language>().unwrap(), language);
            assert_eq!(Language::from_extension(path), Some(language), "{path}");
            assert!(language.is_document());
            assert!(!Language::ALL.contains(&language));
            assert!(Language::DOCUMENTS.contains(&language));
        }
        for language in Language::ALL {
            assert!(!language.is_document(), "{}", language.as_str());
        }
    }

    #[test]
    fn ambiguous_extensions_prefer_the_specific_language() {
        assert_eq!(Language::from_extension("a.tsx"), Some(Language::Tsx));
        assert_eq!(Language::from_extension("a.ts"), Some(Language::TypeScript));
        assert_eq!(Language::from_extension("a.hpp"), Some(Language::Cpp));
        assert_eq!(Language::from_extension("a.h"), Some(Language::C));
        assert_eq!(Language::from_extension("a.unknown"), None);
    }
}
