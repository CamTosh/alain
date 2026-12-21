use std::path::{Path, PathBuf};
use std::str::FromStr;

use cdiff_core::diff_units;
use cdiff_core::model::Language;
use cdiff_core::schema::Options;
use serde_json::Value;

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/languages")
}

fn expected_changes(case: &Value) -> Vec<(String, String)> {
    case["expected"]
        .as_array()
        .expect("expected array")
        .iter()
        .map(|item| {
            (
                item["type"].as_str().expect("change type").to_string(),
                item["name"].as_str().expect("change name").to_string(),
            )
        })
        .collect()
}

fn actual_changes(changes: &[cdiff_core::schema::Change]) -> Vec<(String, String)> {
    changes
        .iter()
        .map(|change| (change.kind.as_str().to_string(), change.name.clone()))
        .collect()
}

fn collect_fixture_files(root: &Path, current: &Path, files: &mut Vec<String>) {
    for entry in std::fs::read_dir(current).expect("read fixture directory") {
        let path = entry.expect("fixture entry").path();
        if path.is_dir() {
            collect_fixture_files(root, &path, files);
            continue;
        }
        let name = path.file_name().and_then(|name| name.to_str());
        if matches!(name, Some("manifest.json" | "README.md")) {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .expect("fixture below root")
            .to_string_lossy()
            .replace('\\', "/");
        files.push(relative);
    }
}

#[test]
fn fixture_corpus_matches_expected_changes() {
    let root = fixture_root();
    let manifest = std::fs::read_to_string(root.join("manifest.json")).expect("manifest");
    let cases: Vec<Value> = serde_json::from_str(&manifest).expect("valid manifest");
    assert_eq!(cases.len(), 49, "expected 49 fixture cases");

    let mut languages = std::collections::BTreeSet::new();
    for case in &cases {
        languages.insert(case["language"].as_str().unwrap_or("").to_string());
    }
    assert_eq!(languages.len(), 21, "{languages:?}");

    for case in cases {
        let language_name = case["language"].as_str().expect("language");
        let language = Language::from_str(language_name).expect("supported language");
        let old_path = root.join(case["old"].as_str().expect("old path"));
        let new_path = root.join(case["new"].as_str().expect("new path"));
        let old = std::fs::read_to_string(&old_path).expect("old fixture");
        let new = std::fs::read_to_string(&new_path).expect("new fixture");
        let extension = old_path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("txt");
        let virtual_path = format!("fixture.{extension}");
        let old_unit = cdiff_lang::parse(language, &virtual_path, &old);
        let new_unit = cdiff_lang::parse(language, &virtual_path, &new);
        let result = diff_units(&old_unit, &new_unit, &Options::default());

        let mut expected = expected_changes(&case);
        let mut actual = actual_changes(&result.changes);
        expected.sort();
        actual.sort();

        assert_eq!(
            actual,
            expected,
            "{} {}: {:#?}",
            language_name,
            case["case"].as_str().unwrap_or("?"),
            result.changes
        );
    }
}

#[test]
fn every_fixture_file_is_referenced_by_the_manifest() {
    let root = fixture_root();
    let manifest = std::fs::read_to_string(root.join("manifest.json")).expect("manifest");
    let cases: Vec<Value> = serde_json::from_str(&manifest).expect("valid manifest");

    let mut referenced = std::collections::BTreeSet::new();
    for case in &cases {
        referenced.insert(case["old"].as_str().expect("old path").to_string());
        referenced.insert(case["new"].as_str().expect("new path").to_string());
    }

    let mut files = Vec::new();
    collect_fixture_files(&root, &root, &mut files);

    let mut orphans: Vec<&String> = files
        .iter()
        .filter(|file| !referenced.contains(*file))
        .collect();
    orphans.sort();
    assert!(
        orphans.is_empty(),
        "fixture files missing from manifest.json: {orphans:?}"
    );
}
