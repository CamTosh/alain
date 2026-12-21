//! Guards that every language in `Language::ALL` is wired to a working parser
//! and has fixture coverage, so a missing arm fails here instead of panicking
//! at runtime.

use cdiff_core::model::Language;

#[test]
fn every_language_parses_without_panicking() {
    for &language in Language::ALL {
        let unit = cdiff_lang::parse(language, "input", "");
        assert_eq!(unit.language, language);
        assert!(unit.symbols.is_empty());
    }
}

#[test]
fn fixture_manifest_covers_every_language() {
    let manifest: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../../fixtures/languages/manifest.json")).unwrap();
    let covered: std::collections::HashSet<&str> = manifest
        .iter()
        .filter_map(|case| case["language"].as_str())
        .collect();
    for &language in Language::ALL {
        assert!(
            covered.contains(language.as_str()),
            "no fixture case for {}",
            language.as_str()
        );
    }
}
