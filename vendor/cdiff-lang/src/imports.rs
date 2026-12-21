//! Import/include/module extraction.
//!
//! This is intentionally line-oriented and conservative: it records the module
//! specifier, not a resolved symbol. The result feeds
//! `dependency_changes.added` / `removed`, so an agent can see that a file
//! started depending on a new package without parsing the whole repository.

use std::collections::BTreeSet;

use cdiff_core::model::Language;

pub fn extract(language: Language, source: &str) -> Vec<String> {
    if language.is_document() {
        return Vec::new();
    }
    let mut out = BTreeSet::new();
    let mut go_import_block = false;
    for raw in source.lines() {
        let line = raw.trim();
        if line.is_empty() || is_comment_line(language, line) {
            continue;
        }
        match language {
            Language::TypeScript | Language::JavaScript | Language::Tsx => {
                if let Some(specifier) = javascript_import(line) {
                    out.insert(specifier);
                }
            }
            Language::Python => {
                if let Some(specifier) = python_import(line) {
                    out.insert(specifier);
                }
            }
            Language::Go => {
                if line.starts_with("import (") {
                    go_import_block = true;
                    continue;
                }
                if go_import_block {
                    if line.starts_with(')') {
                        go_import_block = false;
                        continue;
                    }
                    if let Some(specifier) = quoted(line) {
                        out.insert(specifier);
                    }
                    continue;
                }
                if line.starts_with("import ") {
                    if let Some(specifier) = quoted(line) {
                        out.insert(specifier);
                    }
                }
            }
            Language::Rust => {
                if let Some(specifier) = rust_use(line) {
                    out.insert(specifier);
                }
            }
            Language::C | Language::Cpp => {
                if line.starts_with("#include") || line.starts_with("#import") {
                    if let Some(specifier) = c_include(line) {
                        out.insert(specifier);
                    }
                }
            }
            Language::Java => {
                if line.starts_with("import ") {
                    if let Some(specifier) = statement_body(line, "import ") {
                        out.insert(specifier);
                    }
                }
            }
            Language::CSharp => {
                if line.starts_with("using ") && !line.starts_with("using (") {
                    if let Some(specifier) = statement_body(line, "using ") {
                        out.insert(specifier);
                    }
                }
            }
            Language::Swift => {
                if let Some(rest) = line.strip_prefix("import ") {
                    if let Some(specifier) = first_word(rest) {
                        out.insert(specifier);
                    }
                }
            }
            Language::Php => {
                if line.starts_with("use ") {
                    if let Some(specifier) = statement_body(line, "use ") {
                        out.insert(specifier.replace('\\', "."));
                    }
                } else if line.starts_with("require") || line.starts_with("include") {
                    if let Some(specifier) = quoted(line) {
                        out.insert(specifier);
                    }
                }
            }
            Language::Ruby => {
                if line.starts_with("require") {
                    if let Some(specifier) = quoted(line) {
                        out.insert(specifier);
                    }
                }
            }
            Language::Bash => {
                if line.starts_with("source ") || line.starts_with(". ") {
                    let rest = line
                        .strip_prefix("source ")
                        .or_else(|| line.strip_prefix(". "))
                        .unwrap_or("");
                    if let Some(specifier) = first_word(rest) {
                        out.insert(specifier.trim_matches(['"', '\'']).to_string());
                    }
                }
            }
            Language::Zig => {
                if let Some(specifier) = quoted_after(line, "@import") {
                    out.insert(specifier);
                }
            }
            Language::Json
            | Language::Yaml
            | Language::Toml
            | Language::Sql
            | Language::Markdown
            | Language::Prisma => {}
        }
    }
    out.into_iter().filter(|value| !value.is_empty()).collect()
}

fn is_comment_line(language: Language, line: &str) -> bool {
    if line.starts_with("//") || line.starts_with("/*") || line.starts_with('*') {
        return true;
    }
    matches!(language, Language::Python | Language::Ruby | Language::Bash) && line.starts_with('#')
}

fn javascript_import(line: &str) -> Option<String> {
    let importish = line.starts_with("import ")
        || line.starts_with("export ")
        || line.starts_with("} from")
        || line.starts_with("import{");
    if importish {
        if line.contains(" from ") {
            if let Some(specifier) = last_quoted(line) {
                return Some(specifier);
            }
        }
        if line.starts_with("import ") && !line.contains(" from ") {
            if let Some(specifier) = last_quoted(line) {
                return Some(specifier);
            }
        }
    }
    quoted_after(line, "require")
}

fn python_import(line: &str) -> Option<String> {
    if let Some(rest) = line.strip_prefix("from ") {
        let module = rest.split_whitespace().next().unwrap_or("");
        if !module.is_empty() {
            return Some(module.trim_end_matches(',').to_string());
        }
    }
    let rest = line.strip_prefix("import ")?;
    let first = rest.split(',').next()?.trim();
    first_word(first)
}

fn rust_use(line: &str) -> Option<String> {
    if let Some(rest) = line.strip_prefix("extern crate ") {
        return first_word(rest);
    }
    let rest = line.strip_prefix("use ")?.trim();
    let mut path = rest.split(';').next().unwrap_or(rest).trim();
    if let Some((before, _)) = path.split_once(" as ") {
        path = before.trim();
    }
    if let Some((before, _)) = path.split_once("::{") {
        path = before.trim();
    }
    if let Some((before, _)) = path.split_once("::*") {
        path = before.trim();
    }
    let path = path.trim_end_matches("::").trim_start_matches("::");
    (!path.is_empty()).then(|| path.replace("::", "."))
}

fn c_include(line: &str) -> Option<String> {
    if let Some(open) = line.find('<') {
        if let Some(close) = line[open + 1..].find('>') {
            return Some(line[open + 1..open + 1 + close].trim().to_string());
        }
    }
    quoted(line)
}

fn statement_body(line: &str, prefix: &str) -> Option<String> {
    let rest = line.strip_prefix(prefix)?.trim();
    let rest = rest.strip_prefix("static ").unwrap_or(rest);
    let body = rest.split(';').next().unwrap_or(rest).trim();
    (!body.is_empty()).then(|| body.to_string())
}

fn first_word(text: &str) -> Option<String> {
    let word = text.split_whitespace().next()?.trim_end_matches(',');
    (!word.is_empty()).then(|| word.to_string())
}

fn quoted(line: &str) -> Option<String> {
    for quote in ['"', '\''] {
        if let Some(open) = line.find(quote) {
            if let Some(close) = line[open + 1..].find(quote) {
                let value = line[open + 1..open + 1 + close].trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

fn last_quoted(line: &str) -> Option<String> {
    let single = line.rfind('\'');
    let double = line.rfind('"');
    let (quote, close) = match (single, double) {
        (Some(single), Some(double)) if single > double => ('\'', single),
        (_, Some(double)) => ('"', double),
        (Some(single), None) => ('\'', single),
        (None, None) => return None,
    };
    if close == 0 {
        return None;
    }
    let before = line[..close].rfind(quote)?;
    let value = line[before + 1..close].trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn quoted_after(line: &str, needle: &str) -> Option<String> {
    let index = line.find(needle)?;
    quoted(&line[index + needle.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_import_forms_are_extracted() {
        assert_eq!(
            extract(
                Language::TypeScript,
                "import { a } from \"pkg\";\nimport \"./side\";\n"
            ),
            vec!["./side".to_string(), "pkg".to_string()]
        );
        assert_eq!(
            extract(
                Language::Python,
                "import os, sys as system\nfrom package.mod import thing\n"
            ),
            vec!["os".to_string(), "package.mod".to_string()]
        );
        assert_eq!(
            extract(Language::C, "#include <stdio.h>\n#include \"local.h\"\n"),
            vec!["local.h".to_string(), "stdio.h".to_string()]
        );
        assert_eq!(
            extract(
                Language::Rust,
                "use std::collections::{HashMap, HashSet};\nuse crate::api as api;\n"
            ),
            vec!["crate.api".to_string(), "std.collections".to_string()]
        );
    }
}
