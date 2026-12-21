//! Lexical identifier scanner used to build the reference index.
//!
//! This is a port of the scanner in `cdiff-lang`'s `references` module,
//! generalised to record every identifier that matches a declaration name in
//! the repository instead of one requested symbol at a time. It separates code,
//! comments and strings without a parser. It is intentionally lexical: a
//! same-named symbol from another module is counted and the ambiguity is
//! reported by the query layer.

use std::collections::HashMap;

use cdiff_core::model::Language;
use prost_core::{RefKind, RefSite};

struct Syntax {
    line_comments: &'static [&'static str],
    block_comments: &'static [(&'static str, &'static str)],
    quotes: &'static [&'static str],
    multiline_quotes: bool,
}

fn syntax(language: Language) -> Option<Syntax> {
    let c_like = Syntax {
        line_comments: &["//"],
        block_comments: &[("/*", "*/")],
        quotes: &["\"", "'"],
        multiline_quotes: false,
    };
    match language {
        Language::TypeScript | Language::JavaScript | Language::Tsx => Some(Syntax {
            line_comments: &["//"],
            block_comments: &[("/*", "*/")],
            quotes: &["\"", "'", "`"],
            multiline_quotes: true,
        }),
        Language::C
        | Language::Cpp
        | Language::Rust
        | Language::Java
        | Language::CSharp
        | Language::Swift => Some(c_like),
        Language::Go => Some(Syntax {
            line_comments: &["//"],
            block_comments: &[("/*", "*/")],
            quotes: &["\"", "'", "`"],
            multiline_quotes: false,
        }),
        Language::Zig => Some(c_like),
        Language::Python => Some(Syntax {
            line_comments: &["#"],
            block_comments: &[],
            quotes: &["\"\"\"", "'''", "\"", "'"],
            multiline_quotes: true,
        }),
        Language::Ruby | Language::Bash => Some(Syntax {
            line_comments: &["#"],
            block_comments: &[],
            quotes: &["\"", "'"],
            multiline_quotes: false,
        }),
        Language::Php => Some(Syntax {
            line_comments: &["//", "#"],
            block_comments: &[("/*", "*/")],
            quotes: &["\"", "'"],
            multiline_quotes: false,
        }),
        Language::Sql => Some(Syntax {
            line_comments: &["--"],
            block_comments: &[("/*", "*/")],
            quotes: &["'", "\""],
            multiline_quotes: false,
        }),
        Language::Json
        | Language::Yaml
        | Language::Toml
        | Language::Markdown
        | Language::Prisma => None,
    }
}

/// Scan one file, keeping only identifiers that are declaration names.
pub fn scan(
    language: Language,
    source: &str,
    names: &HashMap<String, u32>,
    file_id: u32,
) -> Vec<RefSite> {
    if names.is_empty() {
        return Vec::new();
    }
    let Some(syntax) = syntax(language) else {
        return scan_document(source, names, file_id);
    };

    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut idx = 0usize;
    let mut line = 1u32;
    let mut column = 1u32;
    let mut kind = RefKind::Code;
    let mut line_comment = false;
    let mut block_end: Option<&'static str> = None;
    let mut string_end: Option<&'static str> = None;
    let mut string_multiline = false;
    let mut escaped = false;

    while idx < chars.len() {
        let ch = chars[idx];

        if line_comment {
            if ch == '\n' {
                line_comment = false;
                kind = RefKind::Code;
                line += 1;
                column = 1;
                idx += 1;
                continue;
            }
            if is_ident_start(ch) {
                idx = record_token(
                    &chars,
                    idx,
                    file_id,
                    line,
                    &mut column,
                    RefKind::Comment,
                    names,
                    &mut out,
                );
                continue;
            }
            idx += 1;
            column += 1;
            continue;
        }
        if let Some(end) = block_end {
            if starts_with(&chars, idx, end) {
                idx += end.chars().count();
                column += end.chars().count() as u32;
                block_end = None;
                kind = RefKind::Code;
                continue;
            }
            if ch == '\n' {
                line += 1;
                column = 1;
                idx += 1;
                continue;
            }
            if is_ident_start(ch) {
                idx = record_token(
                    &chars,
                    idx,
                    file_id,
                    line,
                    &mut column,
                    RefKind::Comment,
                    names,
                    &mut out,
                );
                continue;
            }
            column += 1;
            idx += 1;
            continue;
        }
        if let Some(end) = string_end {
            if escaped {
                escaped = false;
                column += 1;
                idx += 1;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                column += 1;
                idx += 1;
                continue;
            }
            if starts_with(&chars, idx, end) {
                idx += end.chars().count();
                column += end.chars().count() as u32;
                string_end = None;
                kind = RefKind::Code;
                continue;
            }
            if ch == '\n' {
                if string_multiline {
                    line += 1;
                    column = 1;
                } else {
                    string_end = None;
                    kind = RefKind::Code;
                    line += 1;
                    column = 1;
                }
                idx += 1;
                continue;
            }
            if is_ident_start(ch) {
                idx = record_token(
                    &chars,
                    idx,
                    file_id,
                    line,
                    &mut column,
                    RefKind::String,
                    names,
                    &mut out,
                );
                continue;
            }
            column += 1;
            idx += 1;
            continue;
        }

        // Code state.
        if let Some(marker) = syntax
            .line_comments
            .iter()
            .find(|marker| starts_with(&chars, idx, marker))
        {
            idx += marker.chars().count();
            column += marker.chars().count() as u32;
            line_comment = true;
            kind = RefKind::Comment;
            continue;
        }
        if let Some((start, end)) = syntax
            .block_comments
            .iter()
            .find(|(start, _)| starts_with(&chars, idx, start))
        {
            idx += start.chars().count();
            column += start.chars().count() as u32;
            block_end = Some(end);
            kind = RefKind::Comment;
            continue;
        }
        if let Some(quote) = syntax
            .quotes
            .iter()
            .find(|quote| starts_with(&chars, idx, quote))
        {
            idx += quote.chars().count();
            column += quote.chars().count() as u32;
            string_end = Some(quote);
            string_multiline = syntax.multiline_quotes && quote.chars().count() > 1;
            kind = RefKind::String;
            continue;
        }
        if ch == '\n' {
            line += 1;
            column = 1;
            idx += 1;
            continue;
        }
        if is_ident_start(ch) {
            idx = record_token(
                &chars,
                idx,
                file_id,
                line,
                &mut column,
                kind,
                names,
                &mut out,
            );
            continue;
        }
        column += 1;
        idx += 1;
    }
    out.sort_by_key(|site| (site.line, site.column));
    out
}

/// Documents have no code syntax to classify. Every matching identifier is a
/// doc mention, which is lower-weight evidence than a code call site.
fn scan_document(source: &str, names: &HashMap<String, u32>, file_id: u32) -> Vec<RefSite> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut idx = 0usize;
    let mut line = 1u32;
    let mut column = 1u32;
    while idx < chars.len() {
        let ch = chars[idx];
        if ch == '\n' {
            line += 1;
            column = 1;
            idx += 1;
            continue;
        }
        if is_ident_start(ch) {
            idx = record_token(
                &chars,
                idx,
                file_id,
                line,
                &mut column,
                RefKind::Doc,
                names,
                &mut out,
            );
            continue;
        }
        column += 1;
        idx += 1;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn record_token(
    chars: &[char],
    mut idx: usize,
    file_id: u32,
    line: u32,
    column: &mut u32,
    kind: RefKind,
    names: &HashMap<String, u32>,
    out: &mut Vec<RefSite>,
) -> usize {
    let start = idx;
    let start_column = *column;
    while idx < chars.len() && is_ident_continue(chars[idx]) {
        idx += 1;
        *column += 1;
    }
    let token: String = chars[start..idx].iter().collect();
    if let Some(name_id) = names.get(&token) {
        out.push(RefSite {
            name_id: *name_id,
            file_id,
            line,
            column: start_column,
            kind,
        });
    }
    idx
}

fn starts_with(chars: &[char], idx: usize, needle: &str) -> bool {
    for (offset, ch) in needle.chars().enumerate() {
        if chars.get(idx + offset) != Some(&ch) {
            return false;
        }
    }
    true
}

fn is_ident_start(ch: char) -> bool {
    ch.is_alphabetic() || ch == '_' || ch == '$'
}

fn is_ident_continue(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_comments_and_strings_are_classified() {
        let mut names = HashMap::new();
        names.insert("fetchUser".to_string(), 0);
        let source =
            "fetchUser(1);\n// fetchUser in a comment\nconst s = \"fetchUser\";\n/* fetchUser */\n";
        let hits = scan(Language::TypeScript, source, &names, 0);
        assert_eq!(hits.len(), 4, "{hits:?}");
        assert_eq!(hits[0].kind, RefKind::Code);
        assert_eq!(hits[1].kind, RefKind::Comment);
        assert_eq!(hits[2].kind, RefKind::String);
        assert_eq!(hits[3].kind, RefKind::Comment);
    }

    #[test]
    fn unmatched_identifiers_are_not_stored() {
        let mut names = HashMap::new();
        names.insert("wanted".to_string(), 0);
        let hits = scan(Language::TypeScript, "let other = 1; wanted();", &names, 0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line, 1);
    }
}
