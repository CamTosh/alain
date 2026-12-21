//! Lexical reference scanner used by indexed impact checks.
//!
//! It is not a parser: it walks a source file once, tracks comments and string
//! literals, and records identifier occurrences by kind. That is enough to
//! separate a real call site from a name mentioned in a comment or string
//! without building a full symbol graph or executing anything.

use std::collections::HashSet;

use cdiff_core::model::Language;
use cdiff_core::schema::ReferenceKind;

#[derive(Clone, Debug)]
pub struct ScannedReference {
    pub line: u32,
    pub column: u32,
    pub text: String,
    pub kind: ReferenceKind,
}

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

pub fn scan(language: Language, source: &str, names: &[String]) -> Vec<ScannedReference> {
    let Some(syntax) = syntax(language) else {
        return Vec::new();
    };
    let names: HashSet<&str> = names.iter().map(String::as_str).collect();
    if names.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = source.chars().collect();
    let lines: Vec<&str> = source.lines().collect();
    let mut out = Vec::new();
    let mut idx = 0usize;
    let mut line = 1u32;
    let mut column = 1u32;
    let mut kind = ReferenceKind::Code;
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
                kind = ReferenceKind::Code;
                line += 1;
                column = 1;
                idx += 1;
                continue;
            }
            if is_ident_start(ch) {
                let start = idx;
                let start_line = line;
                let start_column = column;
                while idx < chars.len() && is_ident_continue(chars[idx]) {
                    idx += 1;
                    column += 1;
                }
                record(
                    &mut out,
                    &lines,
                    &names,
                    start_line,
                    start_column,
                    chars[start..idx].iter().collect(),
                    ReferenceKind::Comment,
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
                kind = ReferenceKind::Code;
                continue;
            }
            if ch == '\n' {
                line += 1;
                column = 1;
                idx += 1;
                continue;
            }
            if is_ident_start(ch) {
                let start = idx;
                let start_line = line;
                let start_column = column;
                while idx < chars.len() && is_ident_continue(chars[idx]) {
                    idx += 1;
                    column += 1;
                }
                record(
                    &mut out,
                    &lines,
                    &names,
                    start_line,
                    start_column,
                    chars[start..idx].iter().collect(),
                    ReferenceKind::Comment,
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
                kind = ReferenceKind::Code;
                continue;
            }
            if ch == '\n' {
                if string_multiline {
                    line += 1;
                    column = 1;
                } else {
                    // Closing quote missing on this line; recover at newline.
                    string_end = None;
                    kind = ReferenceKind::Code;
                    line += 1;
                    column = 1;
                }
                idx += 1;
                continue;
            }
            if is_ident_start(ch) {
                let start = idx;
                let start_line = line;
                let start_column = column;
                while idx < chars.len() && is_ident_continue(chars[idx]) {
                    idx += 1;
                    column += 1;
                }
                record(
                    &mut out,
                    &lines,
                    &names,
                    start_line,
                    start_column,
                    chars[start..idx].iter().collect(),
                    ReferenceKind::String,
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
            kind = ReferenceKind::Comment;
            continue;
        }
        if let Some((start, end)) = syntax
            .block_comments
            .iter()
            .find(|(start, _)| starts_with(&chars, idx, start))
        {
            idx += start.chars().count();
            column += start.chars().count() as u32;
            block_end = Some(*end);
            kind = ReferenceKind::Comment;
            continue;
        }
        // Longest quote first: triple quotes must win over a single quote.
        if let Some(quote) = syntax
            .quotes
            .iter()
            .find(|quote| starts_with(&chars, idx, quote))
        {
            idx += quote.chars().count();
            column += quote.chars().count() as u32;
            string_end = Some(*quote);
            string_multiline = syntax.multiline_quotes && quote.chars().count() > 1;
            kind = ReferenceKind::String;
            continue;
        }
        if ch == '\n' {
            line += 1;
            column = 1;
            idx += 1;
            continue;
        }
        if is_ident_start(ch) {
            let start = idx;
            let start_line = line;
            let start_column = column;
            while idx < chars.len() && is_ident_continue(chars[idx]) {
                idx += 1;
                column += 1;
            }
            record(
                &mut out,
                &lines,
                &names,
                start_line,
                start_column,
                chars[start..idx].iter().collect(),
                kind,
            );
            continue;
        }
        column += 1;
        idx += 1;
    }
    out.sort_by_key(|hit| (hit.line, hit.column));
    out
}

#[allow(clippy::too_many_arguments)]
fn record(
    out: &mut Vec<ScannedReference>,
    lines: &[&str],
    names: &HashSet<&str>,
    line: u32,
    column: u32,
    token: String,
    kind: ReferenceKind,
) {
    if !names.contains(token.as_str()) {
        return;
    }
    let text = lines
        .get(line.saturating_sub(1) as usize)
        .copied()
        .unwrap_or("")
        .to_string();
    out.push(ScannedReference {
        line,
        column,
        text,
        kind,
    });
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
        let source =
            "fetchUser(1);\n// fetchUser in a comment\nconst s = \"fetchUser\";\n/* fetchUser */\n";
        let hits = scan(Language::TypeScript, source, &["fetchUser".to_string()]);
        assert_eq!(hits.len(), 4, "{hits:?}");
        assert_eq!(hits[0].kind, ReferenceKind::Code);
        assert_eq!(hits[1].kind, ReferenceKind::Comment);
        assert_eq!(hits[2].kind, ReferenceKind::String);
        assert_eq!(hits[3].kind, ReferenceKind::Comment);
    }

    #[test]
    fn python_docstrings_and_triple_quotes_are_strings() {
        let source = "def f():\n    \"\"\"fetchUser docs\n    fetchUser again\n    \"\"\"\n    return fetchUser()\n";
        let hits = scan(Language::Python, source, &["fetchUser".to_string()]);
        assert_eq!(hits.len(), 3, "{hits:?}");
        assert!(hits[..2]
            .iter()
            .all(|hit| hit.kind == ReferenceKind::String));
        assert_eq!(hits[2].kind, ReferenceKind::Code);
    }
}
