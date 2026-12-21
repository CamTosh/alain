//! Metadata is part of the signature, but decorators/annotations and generic
//! parameters are also exposed as structured change attributes. These tests
//! pin that contract without depending on a grammar.

use cdiff_core::diff_units;
use cdiff_core::hash::{hash_identity, hash_tokens, shingles};
use cdiff_core::model::{
    FileUnit, Language, ParseQuality, SourceRange, Symbol, SymbolKind, SymbolMetadata, Token,
};
use cdiff_core::schema::{ChangeType, Options};

fn symbol(file: &str, name: &str, metadata: SymbolMetadata, body: &[&str]) -> Symbol {
    let signature_tokens = vec![Token::new("identifier", name, true)];
    let body_tokens: Vec<Token> = body
        .iter()
        .map(|token| Token::new("identifier", *token, true))
        .collect();
    let signature_hash = hash_tokens(
        &format!("sig:function:{}", metadata.canonical()),
        &signature_tokens,
    );
    let body_hash = hash_tokens("body:function", &body_tokens);
    Symbol {
        id: format!("sym_{file}_{name}"),
        kind: SymbolKind::Function,
        name: name.to_string(),
        qualified_name: name.to_string(),
        parent: None,
        metadata,
        container: None,
        file: file.to_string(),
        range: SourceRange {
            start_line: 1,
            start_column: 1,
            end_line: 2,
            end_column: 2,
        },
        signature_text: name.to_string(),
        signature_tokens,
        body_tokens: body_tokens.clone(),
        signature_hash,
        body_hash,
        identity_hash: hash_identity("function", name, &signature_hash, &body_hash),
        shingles: shingles(&body_tokens, 3),
        is_public: true,
        branch: None,
        parse_quality: ParseQuality::Ok,
    }
}

fn unit(path: &str, symbols: Vec<Symbol>) -> FileUnit {
    FileUnit::new(
        path,
        Language::Python,
        "",
        symbols,
        ParseQuality::Ok,
        Vec::new(),
    )
}

#[test]
fn decorator_change_is_a_metadata_modify() {
    let body = ["return", "user", ".", "name", ";", "end"];
    let old = unit(
        "api.py",
        vec![symbol(
            "api.py",
            "fetch",
            SymbolMetadata {
                decorators: vec!["@cache".to_string()],
                generics: Vec::new(),
            },
            &body,
        )],
    );
    let new = unit(
        "api.py",
        vec![symbol(
            "api.py",
            "fetch",
            SymbolMetadata {
                decorators: vec!["@cache".to_string(), "@audit".to_string()],
                generics: Vec::new(),
            },
            &body,
        )],
    );

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    let aspects = change
        .attributes
        .get("aspects")
        .and_then(|value| value.as_array())
        .expect("aspects");
    assert!(
        aspects.iter().any(|value| value == "metadata"),
        "{aspects:?}"
    );
    let metadata = change
        .attributes
        .get("metadata")
        .and_then(|value| value.as_object())
        .expect("metadata attribute");
    let decorators = metadata
        .get("decorators")
        .and_then(|value| value.as_object())
        .expect("decorators before/after");
    assert_eq!(
        decorators["before"],
        serde_json::json!(["@cache"]),
        "{metadata:?}"
    );
    assert_eq!(
        decorators["after"],
        serde_json::json!(["@cache", "@audit"]),
        "{metadata:?}"
    );
    assert!(change
        .evidence
        .iter()
        .any(|item| item == "metadata_changed"));
}

#[test]
fn generic_parameter_change_is_a_metadata_modify() {
    let body = ["return", "value", ".", "clone", "(", ")", ";"];
    let old = unit(
        "lib.rs",
        vec![symbol(
            "lib.rs",
            "wrap",
            SymbolMetadata {
                decorators: Vec::new(),
                generics: vec!["T".to_string()],
            },
            &body,
        )],
    );
    let new = unit(
        "lib.rs",
        vec![symbol(
            "lib.rs",
            "wrap",
            SymbolMetadata {
                decorators: Vec::new(),
                generics: vec!["T: Clone".to_string()],
            },
            &body,
        )],
    );

    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:#?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Modify);
    let metadata = result.changes[0]
        .attributes
        .get("metadata")
        .and_then(|value| value.as_object())
        .expect("metadata attribute");
    let generics = metadata
        .get("generics")
        .and_then(|value| value.as_object())
        .expect("generics before/after");
    assert_eq!(generics["before"], serde_json::json!(["T"]), "{metadata:?}");
    assert_eq!(
        generics["after"],
        serde_json::json!(["T: Clone"]),
        "{metadata:?}"
    );
}

#[test]
fn unchanged_metadata_produces_no_changes() {
    let body = ["return", "value", ".", "clone", "(", ")", ";"];
    let metadata = SymbolMetadata {
        decorators: vec!["@inline".to_string()],
        generics: vec!["T".to_string()],
    };
    let old = unit(
        "lib.rs",
        vec![symbol("lib.rs", "wrap", metadata.clone(), &body)],
    );
    let new = unit("lib.rs", vec![symbol("lib.rs", "wrap", metadata, &body)]);

    let result = diff_units(&old, &new, &Options::default());
    assert!(result.changes.is_empty(), "{:#?}", result.changes);
}
