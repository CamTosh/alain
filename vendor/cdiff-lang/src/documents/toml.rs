//! Conservative TOML extractor: tables, array tables and key/value pairs.
//!
//! TOML is a document format here, like JSON and YAML. The extractor is
//! line-oriented but understands quoted keys, dotted keys, inline tables,
//! multi-line arrays and multi-line strings, so a config change is reported as
//! a key add/remove/modify/rename rather than a whole-file replacement.

use std::collections::BTreeMap;

use cdiff_core::model::{Symbol, SymbolKind, Token};

use super::{dedupe, emit, join_path, line_range, tokenize};

pub(super) fn parse_toml(path: &str, source: &str) -> Vec<Symbol> {
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols = Vec::new();
    let mut table_path = String::new();
    let mut array_tables: BTreeMap<String, usize> = BTreeMap::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let raw = lines[idx];
        let line_no = idx as u32 + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            idx += 1;
            continue;
        }

        if let Some((array, header)) = table_header(trimmed) {
            let Some(segments) = key_segments(header) else {
                idx += 1;
                continue;
            };
            if segments.is_empty() {
                idx += 1;
                continue;
            }
            let mut qualified = segments.join(".");
            if array {
                let count = array_tables.entry(qualified.clone()).or_insert(0);
                *count += 1;
                qualified = format!("{qualified}[{}]", *count);
            }
            let name = segments.last().cloned().unwrap_or_default();
            let parent = (segments.len() > 1).then(|| segments[..segments.len() - 1].join("."));
            let mut header_tokens = tokenize(&qualified);
            header_tokens.push(Token::new("node", "toml:table", false));
            emit(
                &mut symbols,
                SymbolKind::Module,
                name,
                &qualified,
                parent,
                path,
                line_range(line_no, line_no),
                "toml:table",
                header_tokens.clone(),
                header_tokens,
            );
            table_path = qualified;
            idx += 1;
            continue;
        }

        if let Some((key_text, value_text)) = split_assignment(trimmed) {
            let Some(segments) = key_segments(key_text) else {
                idx += 1;
                continue;
            };
            if segments.is_empty() {
                idx += 1;
                continue;
            }
            let (value, end_idx) = consume_value(&lines, idx, value_text);
            let parent = if segments.len() > 1 {
                join_path(&table_path, &segments[..segments.len() - 1].join("."))
            } else {
                table_path.clone()
            };
            let name = segments.last().cloned().unwrap_or_default();
            let qualified = join_path(&table_path, &segments.join("."));
            let mut body_tokens = tokenize(&table_path);
            body_tokens.extend(tokenize(&value));
            emit(
                &mut symbols,
                SymbolKind::Field,
                name,
                qualified,
                (!parent.is_empty()).then(|| parent.clone()),
                path,
                line_range(line_no, end_idx as u32 + 1),
                "toml:field",
                vec![Token::new("node", "toml:field", false)],
                body_tokens,
            );
            idx = end_idx + 1;
            continue;
        }

        idx += 1;
    }

    if symbols.is_empty() && !source.trim().is_empty() {
        emit(
            &mut symbols,
            SymbolKind::Module,
            "document",
            "document",
            None,
            path,
            line_range(1, source.lines().count().max(1) as u32),
            "toml:document",
            vec![Token::new("kind", "toml:document", false)],
            tokenize(source),
        );
    }
    dedupe(symbols)
}

/// `[table]` (false) or `[[array.table]]` (true), with the header text.
fn table_header(line: &str) -> Option<(bool, &str)> {
    let line = line.trim();
    let (array, inner, close) = if let Some(rest) = line.strip_prefix("[[") {
        (true, rest, "]]")
    } else {
        (false, line.strip_prefix('[')?, "]")
    };
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let bytes = inner.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        let ch = inner[idx..].chars().next()?;
        if escaped {
            escaped = false;
        } else if ch == '\\' && quote.is_some() {
            escaped = true;
        } else if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if inner[idx..].starts_with(close) {
            let header = inner[..idx].trim();
            return (!header.is_empty()).then_some((array, header));
        }
        idx += ch.len_utf8();
    }
    None
}

/// Split `key = value` on the first `=` outside quotes.
fn split_assignment(line: &str) -> Option<(&str, &str)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch == '#' {
            return None;
        }
        if ch == '=' {
            let key = line[..idx].trim();
            if key.is_empty() {
                return None;
            }
            return Some((key, line[idx + 1..].trim()));
        }
    }
    None
}

/// Split a (possibly dotted and quoted) TOML key into path segments.
fn key_segments(text: &str) -> Option<Vec<String>> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in text.trim().chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            current.push(ch);
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '.' => {
                let segment = current.trim();
                if segment.is_empty() {
                    return None;
                }
                segments.push(segment.to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    let segment = current.trim();
    if segment.is_empty() {
        return None;
    }
    segments.push(segment.to_string());
    Some(segments)
}

/// Read a value that may continue across lines (arrays, inline tables,
/// multi-line strings), returning the line index of its last line.
fn consume_value(lines: &[&str], start: usize, rest: &str) -> (String, usize) {
    let mut parts = vec![rest.to_string()];
    let mut idx = start;
    loop {
        let text = parts.join("\n");
        if value_complete(&text) || idx + 1 >= lines.len() {
            return (strip_comments(&text).trim().to_string(), idx);
        }
        idx += 1;
        parts.push(lines[idx].to_string());
    }
}

fn value_complete(text: &str) -> bool {
    let trimmed = text.trim_start();
    if let Some(delimiter) = trimmed
        .strip_prefix("\"\"\"")
        .map(|_| "\"\"\"")
        .or_else(|| trimmed.strip_prefix("'''").map(|_| "'''"))
    {
        return trimmed[delimiter.len()..].contains(delimiter);
    }
    let chars: Vec<char> = text.chars().collect();
    let mut idx = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth = 0i32;
    while idx < chars.len() {
        let ch = chars[idx];
        if escaped {
            escaped = false;
            idx += 1;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            idx += 1;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            idx += 1;
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '#' => {
                // A comment can contain brackets; it must not close an array.
                while idx < chars.len() && chars[idx] != '\n' {
                    idx += 1;
                }
                continue;
            }
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            _ => {}
        }
        idx += 1;
    }
    depth <= 0
}

/// Remove `#` comments outside strings, including multi-line strings.
fn strip_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut quote: Option<char> = None;
    let mut multiline: Option<char> = None;
    let mut escaped = false;
    let mut idx = 0usize;
    while idx < chars.len() {
        let ch = chars[idx];
        if let Some(active) = multiline {
            out.push(ch);
            if ch == active
                && chars.get(idx + 1) == Some(&active)
                && chars.get(idx + 2) == Some(&active)
            {
                out.push(active);
                out.push(active);
                idx += 3;
                multiline = None;
                continue;
            }
            idx += 1;
            continue;
        }
        if escaped {
            escaped = false;
            out.push(ch);
            idx += 1;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            out.push(ch);
            idx += 1;
            continue;
        }
        if let Some(active) = quote {
            out.push(ch);
            if ch == active {
                quote = None;
            }
            idx += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            if chars.get(idx + 1) == Some(&ch) && chars.get(idx + 2) == Some(&ch) {
                out.push(ch);
                out.push(ch);
                out.push(ch);
                idx += 3;
                multiline = Some(ch);
                continue;
            }
            quote = Some(ch);
            out.push(ch);
            idx += 1;
            continue;
        }
        if ch == '#' {
            while idx < chars.len() && chars[idx] != '\n' {
                idx += 1;
            }
            continue;
        }
        out.push(ch);
        idx += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotted_and_quoted_keys_are_split() {
        assert_eq!(
            key_segments("server.tls.\"cert-file\"").unwrap(),
            vec!["server", "tls", "cert-file"]
        );
        assert!(key_segments("a..b").is_none());
    }

    #[test]
    fn multiline_arrays_and_strings_are_consumed() {
        let lines = vec![
            "ports = [",
            "  80,",
            "  443,",
            "]",
            "note = \"\"\"",
            "hello",
            "# not a comment\"\"\"",
            "after = 1",
        ];
        let (value, end) = consume_value(&lines, 0, "ports = [".trim_start_matches("ports = "));
        assert_eq!(end, 3, "{value}");
        assert!(value.contains("443"));
        let (value, end) = consume_value(&lines, 4, "\"\"\"");
        assert_eq!(end, 6);
        assert!(value.contains("# not a comment"));
        assert_eq!(lines[end + 1].trim(), "after = 1");
    }
}
