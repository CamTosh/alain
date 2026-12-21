//! Registry and capability-contract tests for the extraction adapters.
//!
//! [`cdiff_lang::parse`] dispatches through a single registry, so a missing,
//! duplicated or mislabeled adapter must fail here instead of at runtime. The
//! capability table is exercised against the extractor so the documented matrix
//! has a code-side counterpart.

use cdiff_core::model::{Language, SymbolKind};
use cdiff_lang::{adapter, adapters, capabilities, parse, Capabilities, Support};

fn support_label(support: Support) -> &'static str {
    match support {
        Support::Full => "full",
        Support::Partial => "partial",
        Support::None => "none",
        Support::NotApplicable => "n/a",
    }
}

#[test]
fn registry_covers_every_language_exactly_once() {
    for &language in Language::ALL {
        let registered: Vec<_> = adapters()
            .iter()
            .filter(|adapter| adapter.language() == language)
            .collect();
        assert_eq!(
            registered.len(),
            1,
            "expected exactly one adapter for {}",
            language.as_str()
        );
        assert_eq!(registered[0].language(), language);
        assert_eq!(
            adapter(language).language(),
            language,
            "adapter() must return the registered adapter for {}",
            language.as_str()
        );
    }
    assert_eq!(
        adapters().len(),
        Language::ALL.len(),
        "registry has a different number of adapters than Language::ALL"
    );
}

#[test]
fn registry_is_in_canonical_order_without_duplicates() {
    assert_eq!(adapters().len(), Language::ALL.len());
    let mut seen = std::collections::HashSet::new();
    for (registered, language) in adapters().iter().zip(Language::ALL) {
        assert_eq!(registered.language(), *language);
        assert!(
            seen.insert(*language),
            "duplicate adapter for {}",
            language.as_str()
        );
    }
}

#[test]
fn every_adapter_parses_an_empty_file() {
    for &language in Language::ALL {
        let through_registry = parse(language, "input", "");
        assert_eq!(through_registry.language, language);
        assert_eq!(through_registry.path, "input");
        assert!(through_registry.symbols.is_empty());
        assert!(through_registry.containers.is_empty());

        let through_adapter = adapter(language).parse("input", "");
        assert_eq!(through_adapter.language, language);
        assert_eq!(through_adapter.path, "input");
        assert_eq!(
            through_adapter.symbols.len(),
            through_registry.symbols.len()
        );

        // Loading the grammar is part of `parse`; touch it explicitly so a
        // registration with the wrong grammar constant cannot hide behind an
        // empty file.
        let grammar = adapter(language).grammar();
        assert!(
            grammar.abi_version() > 0,
            "{}: invalid tree-sitter grammar",
            language.as_str()
        );
    }
}

#[test]
fn capabilities_are_sane() {
    for &language in Language::ALL {
        let declared = capabilities(language);
        assert_eq!(
            declared,
            adapter(language).capabilities(),
            "capabilities() must agree with the registered adapter for {}",
            language.as_str()
        );
        // Every language has callable declarations, and the extractor reports
        // them (Java/C# report their methods; the column means "callables").
        assert_eq!(
            declared.functions,
            Support::Full,
            "{} must claim function coverage",
            language.as_str()
        );
        // C/C++ preprocessor macros and Swift 5.9 macro declarations are
        // extracted; Rust macros remain a known gap.
        match language {
            Language::C | Language::Cpp | Language::Swift => assert_eq!(
                declared.macros,
                Support::Full,
                "{} must claim macro coverage",
                language.as_str()
            ),
            Language::Rust => assert_eq!(
                declared.macros,
                Support::None,
                "Rust macros are a known gap"
            ),
            _ => assert_eq!(
                declared.macros,
                Support::NotApplicable,
                "{} has no macro construct",
                language.as_str()
            ),
        }
        // A language without methods in the usual sense must not claim them.
        if matches!(language, Language::Bash | Language::C) {
            assert_eq!(declared.methods, Support::NotApplicable, "{language:?}");
        }
    }
}

/// Claimed `Full`/`Partial` capability for functions and classes must match
/// what the extractor actually produces for canonical samples.
#[test]
fn declared_capabilities_match_extracted_samples() {
    let function_samples: &[(Language, &str)] = &[
        (
            Language::TypeScript,
            "export function fetch(id: number): number { return id; }",
        ),
        (
            Language::JavaScript,
            "export function fetch(id) { return id; }",
        ),
        (Language::Tsx, "export function fetch() { return 1; }"),
        (Language::Python, "def fetch(id):\n    return id\n"),
        (
            Language::Go,
            "package sample\nfunc fetch(id int) int { return id }",
        ),
        (Language::Rust, "pub fn fetch(id: u32) -> u32 { id }"),
        (
            Language::Php,
            "<?php function fetch(int $id): int { return $id; }",
        ),
        (Language::C, "int fetch(int id) { return id; }"),
        (Language::Cpp, "int fetch(int id) { return id; }"),
        (Language::Zig, "pub fn fetch(id: i32) i32 { return id; }"),
        (
            Language::Java,
            "class Sample { int fetch(int id) { return id; } }",
        ),
        (
            Language::CSharp,
            "class Sample { int Fetch(int id) { return id; } }",
        ),
        (Language::Swift, "func fetch(id: Int) -> Int { id }"),
        (Language::Ruby, "def fetch(id)\n  id\nend"),
        (Language::Bash, "fetch() { echo hi; }"),
    ];
    for (language, source) in function_samples {
        let declared = capabilities(*language);
        assert_eq!(
            declared.functions,
            Support::Full,
            "{} claims function coverage",
            language.as_str()
        );
        let unit = parse(*language, "sample", source);
        assert!(
            unit.symbols
                .iter()
                .any(|symbol| matches!(symbol.kind, SymbolKind::Function | SymbolKind::Method)),
            "{}: declared full function coverage but extracted {:?}",
            language.as_str(),
            unit.symbols
                .iter()
                .map(|symbol| (symbol.name.as_str(), symbol.kind))
                .collect::<Vec<_>>()
        );
    }

    let class_samples: &[(Language, &str)] = &[
        (Language::TypeScript, "export class User {}"),
        (Language::JavaScript, "export class User {}"),
        (Language::Tsx, "export class User {}"),
        (Language::Python, "class User:\n    pass\n"),
        (Language::Go, "package sample\ntype User struct{}"),
        (Language::Rust, "pub struct User;"),
        (Language::Php, "<?php class User {}"),
        (Language::C, "struct User { int id; };"),
        (Language::Cpp, "class User {};"),
        (Language::Zig, "pub const User = struct { id: i32 };"),
        (Language::Java, "class User {}"),
        (Language::CSharp, "class User {}"),
        (Language::Swift, "class User {}"),
        (Language::Ruby, "class User\nend"),
    ];
    for (language, source) in class_samples {
        let declared = capabilities(*language);
        assert!(
            matches!(declared.classes, Support::Full | Support::Partial),
            "{} must claim class/struct extraction",
            language.as_str()
        );
        let unit = parse(*language, "sample", source);
        assert!(
            unit.symbols
                .iter()
                .any(|symbol| matches!(symbol.kind, SymbolKind::Class | SymbolKind::Struct)),
            "{}: declared class coverage but extracted {:?}",
            language.as_str(),
            unit.symbols
                .iter()
                .map(|symbol| (symbol.name.as_str(), symbol.kind))
                .collect::<Vec<_>>()
        );
    }
}

/// The capability table as documented in `docs/capability-matrix.md`.
///
/// Prints the code-side table under `--nocapture` and pins the claims that are
/// easy to overstate: macros are extracted for C/C++/Swift, Rust remains a
/// known gap, and the `NotApplicable` cells cover constructs the language does
/// not have.
#[test]
fn capability_table_is_complete_and_honest() {
    println!("| Language | functions | methods | classes | interfaces | enums | type_aliases | constructors | fields | constants | modules | macros | decorators | generics | containers |");
    let mut rows = 0;
    for &language in Language::ALL {
        let declared: Capabilities = capabilities(language);
        let fields = declared.fields();
        assert_eq!(fields.len(), 14, "capability table columns");
        assert!(
            fields.iter().all(|(name, _)| !name.is_empty()),
            "capability field names"
        );
        let cells = fields
            .iter()
            .map(|(_, support)| support_label(*support))
            .collect::<Vec<_>>()
            .join(" | ");
        println!("| {} | {cells} |", language.as_str());
        rows += 1;
    }
    assert_eq!(rows, Language::ALL.len());

    // Constructs a language does not have in the usual sense are `NotApplicable`
    // rather than silently "not extracted yet".
    let constructors_not_applicable = [
        Language::Rust,
        Language::C,
        Language::Go,
        Language::Zig,
        Language::Bash,
    ];
    for &language in Language::ALL {
        let declared = capabilities(language);
        let expected = if constructors_not_applicable.contains(&language) {
            Support::NotApplicable
        } else {
            Support::Full
        };
        assert_eq!(
            declared.constructors,
            expected,
            "{} constructors: constructors are extracted as methods where the language has them",
            language.as_str()
        );
    }

    for &language in Language::ALL {
        let declared = capabilities(language);
        match language {
            Language::C | Language::Cpp | Language::Swift => assert_eq!(
                declared.macros,
                Support::Full,
                "{} must extract macros",
                language.as_str()
            ),
            Language::Rust => assert_eq!(
                declared.macros,
                Support::None,
                "Rust macros remain a known gap"
            ),
            _ => assert_eq!(
                declared.macros,
                Support::NotApplicable,
                "{} has no macro construct",
                language.as_str()
            ),
        }
    }

    // The examples from the adapter documentation.
    assert_eq!(
        capabilities(Language::Php).generics,
        Support::NotApplicable,
        "PHP has no generic parameters"
    );
    assert_eq!(
        capabilities(Language::Python).modules,
        Support::NotApplicable,
        "Python has no namespace declaration"
    );
    assert_eq!(
        capabilities(Language::Bash).methods,
        Support::NotApplicable,
        "Bash has no methods"
    );
    assert_eq!(
        capabilities(Language::TypeScript).modules,
        Support::Full,
        "TypeScript namespaces are extracted as containers"
    );
    assert_eq!(
        capabilities(Language::Go).modules,
        Support::Full,
        "the Go package clause is extracted as a module symbol"
    );
}
