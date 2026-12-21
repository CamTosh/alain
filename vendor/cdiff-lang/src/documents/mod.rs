//! Line/structure extractors for non-code formats: JSON, YAML, TOML, Markdown,
//! SQL and Prisma schemas.
//!
//! These are not tree-sitter parsers. They extract stable, addressable units
//! (object keys, document sections, SQL tables/columns/statements) so a
//! docs-only commit or a migration no longer looks like "nothing changed".
//! They are conservative by design: anything they cannot recognize is still
//! covered by a whole-document symbol, and a JSON syntax error is reported as
//! degraded rather than silently empty.

use std::collections::BTreeMap;

use cdiff_core::model::{
    FileUnit, Language, ParseQuality, SourceRange, Symbol, SymbolKind, SymbolMetadata, Token,
};

use crate::common::{make_symbol, SymbolParts};

mod toml;

pub fn parse_document(language: Language, path: &str, source: &str) -> FileUnit {
    let (symbols, degraded, warnings) = match language {
        Language::Json => parse_json(path, source),
        Language::Yaml => (parse_yaml(path, source), false, Vec::new()),
        Language::Toml => (toml::parse_toml(path, source), false, Vec::new()),
        Language::Sql => (parse_sql(path, source), false, Vec::new()),
        Language::Markdown => (parse_markdown(path, source), false, Vec::new()),
        Language::Prisma => (parse_prisma(path, source), false, Vec::new()),
        _ => (Vec::new(), false, Vec::new()),
    };
    let quality = if degraded {
        ParseQuality::Degraded
    } else {
        ParseQuality::Ok
    };
    FileUnit::new(path, language, source, symbols, quality, warnings)
}

// ---------------------------------------------------------------------------
// Shared symbol/token helpers
// ---------------------------------------------------------------------------

fn tokenize(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        let ch = chars[idx];
        if ch.is_whitespace() {
            idx += 1;
            continue;
        }
        if ch == '"' || ch == '\'' || ch == '`' {
            let quote = ch;
            let start = idx;
            idx += 1;
            while idx < chars.len() {
                if chars[idx] == '\\' {
                    idx += 2;
                    continue;
                }
                if chars[idx] == quote {
                    idx += 1;
                    break;
                }
                idx += 1;
            }
            let text: String = chars[start..idx.min(chars.len())].iter().collect();
            out.push(Token::new("string", text, false));
            continue;
        }
        if ch.is_alphanumeric() || ch == '_' || ch == '$' {
            let start = idx;
            while idx < chars.len()
                && (chars[idx].is_alphanumeric() || chars[idx] == '_' || chars[idx] == '$')
            {
                idx += 1;
            }
            let text: String = chars[start..idx].iter().collect();
            out.push(Token::new("ident", text, true));
            continue;
        }
        out.push(Token::new("punct", ch.to_string(), false));
        idx += 1;
    }
    strip_trailing_punctuation(&mut out);
    out
}

fn strip_trailing_punctuation(tokens: &mut Vec<Token>) {
    if tokens.len() < 2 {
        return;
    }
    let mut out = Vec::with_capacity(tokens.len());
    for (idx, token) in tokens.iter().enumerate() {
        let next_is_close = tokens
            .get(idx + 1)
            .map(|next| matches!(next.text.as_ref(), ")" | "]" | "}" | ","))
            .unwrap_or(false);
        if token.text.as_ref() == "," && next_is_close {
            continue;
        }
        out.push(token.clone());
    }
    *tokens = out;
}

#[allow(clippy::too_many_arguments)]
fn emit(
    out: &mut Vec<Symbol>,
    kind: SymbolKind,
    name: impl Into<String>,
    qualified_name: impl Into<String>,
    parent: Option<String>,
    file: &str,
    range: SourceRange,
    signature_text: impl Into<String>,
    signature_tokens: Vec<Token>,
    body_tokens: Vec<Token>,
) {
    out.push(make_symbol(SymbolParts {
        kind,
        name: name.into(),
        qualified_name: qualified_name.into(),
        parent,
        file: file.to_string(),
        range,
        signature_text: signature_text.into(),
        signature_tokens,
        body_tokens,
        is_public: true,
        metadata: SymbolMetadata::default(),
        container: None,
    }));
}

fn line_range(start_line: u32, end_line: u32) -> SourceRange {
    SourceRange {
        start_line,
        start_column: 1,
        end_line: end_line.max(start_line),
        end_column: 1,
    }
}

fn join_path(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else if name.starts_with('[') {
        format!("{parent}{name}")
    } else {
        format!("{parent}.{name}")
    }
}

fn dedupe(mut symbols: Vec<Symbol>) -> Vec<Symbol> {
    let mut seen: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    let mut out: Vec<Symbol> = Vec::with_capacity(symbols.len());
    for symbol in symbols.drain(..) {
        let key = (
            symbol.kind.as_str().to_string(),
            symbol.qualified_name.clone(),
            symbol.branch.clone().unwrap_or_default(),
        );
        if let Some(idx) = seen.get(&key) {
            // Keep the widest range so hunks are not clipped.
            if symbol.range.end_line > out[*idx].range.end_line {
                out[*idx] = symbol;
            }
        } else {
            seen.insert(key, out.len());
            out.push(symbol);
        }
    }
    out.sort_by_key(|symbol| (symbol.range.start_line, symbol.range.start_column));
    out
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct JsonValue {
    kind: JsonKind,
    start_line: u32,
    end_line: u32,
    text: String,
}

#[derive(Clone, Debug)]
enum JsonKind {
    Scalar,
    Object(Vec<JsonEntry>),
    Array(Vec<JsonValue>),
}

#[derive(Clone, Debug)]
struct JsonEntry {
    key: String,
    key_line: u32,
    value: JsonValue,
}

struct JsonParser {
    chars: Vec<char>,
    pos: usize,
    line: u32,
    column: u32,
    depth: usize,
}

fn parse_json(path: &str, source: &str) -> (Vec<Symbol>, bool, Vec<String>) {
    // JSONC (`tsconfig.json`, VS Code settings) is JSON with comments. Replace
    // comment characters with spaces so line numbers and ranges stay exact.
    let cleaned = strip_json_comments(source.trim_start_matches('\u{feff}'));
    let source = cleaned.as_str();
    let mut parser = JsonParser {
        chars: source.chars().collect(),
        pos: 0,
        line: 1,
        column: 1,
        depth: 0,
    };
    match parser.parse_value() {
        Ok(value) => {
            parser.skip_ws();
            if parser.peek().is_some() {
                return (
                    vec![whole_document_symbol(path, source, "json:trailing")],
                    true,
                    vec![format!(
                        "{path}: JSON has trailing content at line {}; whole-document diff",
                        parser.line
                    )],
                );
            }
            let mut symbols = Vec::new();
            let mut top = value;
            match &mut top.kind {
                JsonKind::Object(entries) => {
                    flatten_json_object(entries, "", path, &mut symbols);
                }
                JsonKind::Array(items) => {
                    for (idx, item) in items.iter().enumerate() {
                        let name = format!("[{idx}]");
                        match &item.kind {
                            JsonKind::Object(entries) => {
                                flatten_json_object(entries, &name, path, &mut symbols);
                            }
                            _ => emit_json_leaf(
                                &name,
                                &name,
                                "",
                                item,
                                path,
                                &mut symbols,
                                item.start_line,
                            ),
                        }
                    }
                }
                JsonKind::Scalar => {
                    emit_json_leaf("root", "root", "", &top, path, &mut symbols, top.start_line)
                }
            }
            (dedupe(symbols), false, Vec::new())
        }
        Err(message) => {
            let mut symbols = Vec::new();
            emit(
                &mut symbols,
                SymbolKind::Module,
                "document",
                "document",
                None,
                path,
                line_range(1, source.lines().count().max(1) as u32),
                "json:unparsed",
                vec![Token::new("kind", "json:unparsed", false)],
                tokenize(source),
            );
            (
                symbols,
                true,
                vec![format!(
                    "{path}: JSON parse failed ({message}); whole-document diff"
                )],
            )
        }
    }
}

fn flatten_json_object(entries: &[JsonEntry], parent: &str, file: &str, out: &mut Vec<Symbol>) {
    for entry in entries {
        let path = join_path(parent, &entry.key);
        match &entry.value.kind {
            JsonKind::Object(inner) if !inner.is_empty() => {
                flatten_json_object(inner, &path, file, out);
            }
            _ => emit_json_leaf(
                &entry.key,
                &path,
                parent,
                &entry.value,
                file,
                out,
                entry.key_line,
            ),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_json_leaf(
    name: &str,
    qualified: &str,
    parent: &str,
    value: &JsonValue,
    file: &str,
    out: &mut Vec<Symbol>,
    start_line: u32,
) {
    let node_kind = match value.kind {
        JsonKind::Object(_) => "object",
        JsonKind::Array(_) => "array",
        JsonKind::Scalar => "scalar",
    };
    let mut body_tokens = tokenize(parent);
    body_tokens.extend(tokenize(&value.text));
    emit(
        out,
        SymbolKind::Field,
        name,
        qualified,
        (!parent.is_empty()).then(|| parent.to_string()),
        file,
        line_range(start_line, value.end_line),
        node_kind,
        vec![Token::new("node", node_kind, false)],
        body_tokens,
    );
}

fn whole_document_symbol(path: &str, source: &str, signature: &str) -> Symbol {
    let mut symbols = Vec::new();
    emit(
        &mut symbols,
        SymbolKind::Module,
        "document",
        "document",
        None,
        path,
        line_range(1, source.lines().count().max(1) as u32),
        signature,
        vec![Token::new("kind", signature, false)],
        tokenize(source),
    );
    symbols.remove(0)
}

fn strip_json_comments(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let mut idx = 0;
    let mut in_string = false;
    let mut escaped = false;
    while idx < chars.len() {
        let ch = chars[idx];
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            idx += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            idx += 1;
            continue;
        }
        if ch == '/' && chars.get(idx + 1) == Some(&'/') {
            while idx < chars.len() && chars[idx] != '\n' {
                out.push(' ');
                idx += 1;
            }
            continue;
        }
        if ch == '/' && chars.get(idx + 1) == Some(&'*') {
            out.push(' ');
            out.push(' ');
            idx += 2;
            while idx < chars.len() {
                if chars[idx] == '*' && chars.get(idx + 1) == Some(&'/') {
                    out.push(' ');
                    out.push(' ');
                    idx += 2;
                    break;
                }
                out.push(if chars[idx] == '\n' { '\n' } else { ' ' });
                idx += 1;
            }
            continue;
        }
        out.push(ch);
        idx += 1;
    }
    out
}

impl JsonParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = *self.chars.get(self.pos)?;
        self.pos += 1;
        if ch == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(ch) if ch.is_whitespace()) {
            self.bump();
        }
    }

    fn parse_value(&mut self) -> Result<JsonValue, String> {
        self.skip_ws();
        if self.depth > 128 {
            return Err(format!(
                "JSON nesting exceeds 128 levels at line {}",
                self.line
            ));
        }
        let start_line = self.line;
        let value = match self.peek() {
            Some('{') => {
                self.depth += 1;
                let value = self.parse_object();
                self.depth -= 1;
                value?
            }
            Some('[') => {
                self.depth += 1;
                let value = self.parse_array();
                self.depth -= 1;
                value?
            }
            Some('"') => {
                let text = self.parse_string()?;
                JsonValue {
                    kind: JsonKind::Scalar,
                    start_line,
                    end_line: self.line,
                    text,
                }
            }
            Some(_) => {
                let mut text = String::new();
                while let Some(ch) = self.peek() {
                    if ch.is_whitespace() || matches!(ch, ',' | ']' | '}') {
                        break;
                    }
                    text.push(ch);
                    self.bump();
                }
                if text.is_empty() {
                    return Err(format!("unexpected character at line {start_line}"));
                }
                JsonValue {
                    kind: JsonKind::Scalar,
                    start_line,
                    end_line: self.line,
                    text,
                }
            }
            None => return Err(format!("unexpected end of input at line {start_line}")),
        };
        Ok(JsonValue {
            start_line,
            ..value
        })
    }

    fn parse_object(&mut self) -> Result<JsonValue, String> {
        let start_line = self.line;
        self.bump(); // {
        let mut entries = Vec::new();
        loop {
            self.skip_ws();
            match self.peek() {
                Some('}') => {
                    self.bump();
                    break;
                }
                Some('"') => {
                    let key_line = self.line;
                    let key = self.parse_string()?;
                    self.skip_ws();
                    if self.peek() != Some(':') {
                        return Err(format!("expected ':' after key at line {}", self.line));
                    }
                    self.bump();
                    let value = self.parse_value()?;
                    entries.push(JsonEntry {
                        key,
                        key_line,
                        value,
                    });
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.bump();
                        }
                        Some('}') => {
                            self.bump();
                            break;
                        }
                        _ => return Err(format!("expected ',' or '}}' at line {}", self.line)),
                    }
                }
                Some(other) => {
                    return Err(format!(
                        "expected string key, found {other:?} at line {}",
                        self.line
                    ))
                }
                None => return Err(format!("unterminated object at line {start_line}")),
            }
        }
        Ok(JsonValue {
            kind: JsonKind::Object(entries),
            start_line,
            end_line: self.line,
            text: "{}".to_string(),
        })
    }

    fn parse_array(&mut self) -> Result<JsonValue, String> {
        let start_line = self.line;
        self.bump(); // [
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            match self.peek() {
                Some(']') => {
                    self.bump();
                    break;
                }
                Some(_) => {
                    items.push(self.parse_value()?);
                    self.skip_ws();
                    match self.peek() {
                        Some(',') => {
                            self.bump();
                        }
                        Some(']') => {
                            self.bump();
                            break;
                        }
                        _ => return Err(format!("expected ',' or ']' at line {}", self.line)),
                    }
                }
                None => return Err(format!("unterminated array at line {start_line}")),
            }
        }
        let mut text = String::from("[");
        for (idx, item) in items.iter().enumerate() {
            if idx > 0 {
                text.push(',');
            }
            text.push_str(&item.text);
        }
        text.push(']');
        Ok(JsonValue {
            kind: JsonKind::Array(items),
            start_line,
            end_line: self.line,
            text,
        })
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.bump(); // opening quote
        let mut text = String::new();
        loop {
            match self.bump() {
                Some('"') => break,
                Some('\\') => {
                    let escaped = self
                        .bump()
                        .ok_or_else(|| "unterminated string".to_string())?;
                    match escaped {
                        'n' => text.push('\n'),
                        't' => text.push('\t'),
                        'r' => text.push('\r'),
                        '"' => text.push('"'),
                        '\\' => text.push('\\'),
                        '/' => text.push('/'),
                        'u' => {
                            let mut code = String::new();
                            for _ in 0..4 {
                                code.push(
                                    self.bump()
                                        .ok_or_else(|| "unterminated unicode escape".to_string())?,
                                );
                            }
                            if let Ok(value) = u32::from_str_radix(&code, 16) {
                                if let Some(ch) = char::from_u32(value) {
                                    text.push(ch);
                                }
                            }
                        }
                        other => text.push(other),
                    }
                }
                Some(ch) => text.push(ch),
                None => return Err("unterminated string".to_string()),
            }
        }
        Ok(text)
    }
}

// ---------------------------------------------------------------------------
// YAML
// ---------------------------------------------------------------------------

fn parse_yaml(path: &str, source: &str) -> Vec<Symbol> {
    struct Frame {
        indent: usize,
        path: String,
    }
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols = Vec::new();
    let mut stack: Vec<Frame> = Vec::new();
    let mut idx = 0;
    while idx < lines.len() {
        let raw = lines[idx];
        let line_no = idx as u32 + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed == "---" || trimmed == "..." {
            idx += 1;
            continue;
        }
        if trimmed == "-" || trimmed.starts_with("- ") && !trimmed.contains(':') {
            idx += 1;
            continue;
        }
        let indent = raw.len() - raw.trim_start().len();
        let content = raw.trim_start().trim_start_matches("- ").trim_start();
        if content.is_empty() {
            idx += 1;
            continue;
        }
        let Some((key, rest)) = split_yaml_key(content) else {
            idx += 1;
            continue;
        };
        while stack
            .last()
            .map(|frame| indent <= frame.indent)
            .unwrap_or(false)
        {
            stack.pop();
        }
        let parent = stack
            .last()
            .map(|frame| frame.path.clone())
            .unwrap_or_default();
        let qualified = join_path(&parent, &key);
        let rest = strip_yaml_comment(rest).trim().to_string();

        if rest.starts_with('|') || rest.starts_with('>') {
            // Block scalar: consume the indented body.
            let body_start = idx + 1;
            let mut body_end = idx;
            let mut look = idx + 1;
            while look < lines.len() {
                let line = lines[look];
                if line.trim().is_empty() {
                    look += 1;
                    continue;
                }
                let line_indent = line.len() - line.trim_start().len();
                if line_indent <= indent {
                    break;
                }
                body_end = look;
                look += 1;
            }
            let body = if body_end >= body_start && body_start < lines.len() {
                lines[body_start..=body_end]
                    .iter()
                    .map(|line| line.trim())
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                String::new()
            };
            let mut body_tokens = tokenize(&parent);
            body_tokens.extend(tokenize(&body));
            emit(
                &mut symbols,
                SymbolKind::Field,
                &key,
                &qualified,
                (!parent.is_empty()).then(|| parent.clone()),
                path,
                line_range(line_no, body_end as u32 + 1),
                "yaml:block",
                vec![Token::new("node", "yaml:block", false)],
                body_tokens,
            );
            idx = body_end + 1;
            continue;
        }

        if rest.is_empty() {
            // The key is a container. Emit a list value only when the block is
            // a sequence; otherwise the child keys carry the change.
            let mut look = idx + 1;
            while look < lines.len() && lines[look].trim().is_empty() {
                look += 1;
            }
            let next = lines.get(look).copied().unwrap_or("");
            let next_indent = next.len() - next.trim_start().len();
            if look < lines.len() && next_indent > indent && next.trim_start().starts_with('-') {
                let mut body_end = look;
                let mut cursor = look;
                while cursor < lines.len() {
                    let line = lines[cursor];
                    if line.trim().is_empty() {
                        cursor += 1;
                        continue;
                    }
                    let line_indent = line.len() - line.trim_start().len();
                    if line_indent <= indent {
                        break;
                    }
                    body_end = cursor;
                    cursor += 1;
                }
                let body = lines[idx + 1..=body_end]
                    .iter()
                    .map(|line| line.trim())
                    .collect::<Vec<_>>()
                    .join("\n");
                let mut body_tokens = tokenize(&parent);
                body_tokens.extend(tokenize(&body));
                emit(
                    &mut symbols,
                    SymbolKind::Field,
                    &key,
                    &qualified,
                    (!parent.is_empty()).then(|| parent.clone()),
                    path,
                    line_range(line_no, body_end as u32 + 1),
                    "yaml:sequence",
                    vec![Token::new("node", "yaml:sequence", false)],
                    body_tokens,
                );
                idx = body_end + 1;
                continue;
            }
            stack.push(Frame {
                indent,
                path: qualified,
            });
            idx += 1;
            continue;
        }

        let mut body_tokens = tokenize(&parent);
        body_tokens.extend(tokenize(&rest));
        emit(
            &mut symbols,
            SymbolKind::Field,
            &key,
            &qualified,
            (!parent.is_empty()).then(|| parent.clone()),
            path,
            line_range(line_no, line_no),
            "yaml:scalar",
            vec![Token::new("node", "yaml:scalar", false)],
            body_tokens,
        );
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
            "yaml:document",
            vec![Token::new("kind", "yaml:document", false)],
            tokenize(source),
        );
    }
    dedupe(symbols)
}

fn split_yaml_key(content: &str) -> Option<(String, &str)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in content.char_indices() {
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
        if ch == ':' {
            let rest = &content[idx + 1..];
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                let key = content[..idx].trim();
                let key = key.trim_matches(['"', '\'']).trim();
                if key.is_empty() {
                    return None;
                }
                return Some((key.to_string(), rest));
            }
        }
    }
    None
}

fn strip_yaml_comment(value: &str) -> String {
    let mut quote: Option<char> = None;
    let chars: Vec<char> = value.chars().collect();
    for (idx, ch) in chars.iter().enumerate() {
        if let Some(active) = quote {
            if *ch == active {
                quote = None;
            }
            continue;
        }
        if *ch == '"' || *ch == '\'' {
            quote = Some(*ch);
            continue;
        }
        if *ch == '#' && (idx == 0 || chars[idx - 1].is_whitespace()) {
            return chars[..idx].iter().collect();
        }
    }
    value.to_string()
}

// ---------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------

fn parse_markdown(path: &str, source: &str) -> Vec<Symbol> {
    let lines: Vec<&str> = source.lines().collect();
    let mut headings: Vec<(usize, usize, String)> = Vec::new(); // (line index, level, text)
    let mut in_fence = false;
    let mut idx = 0;
    while idx < lines.len() {
        let trimmed = lines[idx].trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            idx += 1;
            continue;
        }
        if in_fence {
            idx += 1;
            continue;
        }
        if let Some((level, text)) = atx_heading(trimmed) {
            headings.push((idx, level, text));
            idx += 1;
            continue;
        }
        // Setext H1: a non-empty line followed by ===
        if idx + 1 < lines.len()
            && !trimmed.is_empty()
            && lines[idx + 1].trim().chars().all(|ch| ch == '=')
            && lines[idx + 1].trim().len() >= 3
        {
            headings.push((idx, 1, trimmed.trim().to_string()));
            idx += 2;
            continue;
        }
        idx += 1;
    }

    let mut symbols = Vec::new();
    let first_heading_line = headings
        .first()
        .map(|(line, _, _)| *line)
        .unwrap_or(lines.len());
    if first_heading_line > 0 {
        let body = lines[..first_heading_line].join("\n");
        if !body.trim().is_empty() {
            let body_tokens = tokenize(&body);
            emit(
                &mut symbols,
                SymbolKind::Module,
                "(preamble)",
                "(preamble)",
                None,
                path,
                line_range(1, first_heading_line.max(1) as u32),
                "markdown:preamble",
                vec![Token::new("section", "preamble", false)],
                body_tokens,
            );
        }
    }

    // Parent chain of (level, qualified name).
    let mut parents: Vec<(usize, String)> = Vec::new();
    for (pos, (line_idx, level, text)) in headings.iter().enumerate() {
        let body_start = line_idx
            + if *level == 1
                && lines
                    .get(line_idx + 1)
                    .map(|line| line.trim().chars().all(|ch| ch == '=') && line.trim().len() >= 3)
                    .unwrap_or(false)
            {
                2
            } else {
                1
            };
        let body_end = headings
            .get(pos + 1)
            .map(|(next_line, _, _)| *next_line)
            .unwrap_or(lines.len());
        while parents
            .last()
            .map(|(parent_level, _)| level <= parent_level)
            .unwrap_or(false)
        {
            parents.pop();
        }
        let parent = parents.last().map(|(_, name)| name.clone());
        let qualified = if let Some(parent) = &parent {
            format!("{parent} > {text}")
        } else {
            text.clone()
        };
        let body_start = body_start.min(lines.len());
        let body_end = body_end.min(lines.len());
        let body = if body_start <= body_end {
            lines[body_start..body_end].join("\n")
        } else {
            String::new()
        };
        let body_tokens = tokenize(&body);
        emit(
            &mut symbols,
            SymbolKind::Module,
            text,
            &qualified,
            parent,
            path,
            line_range(*line_idx as u32 + 1, body_end.max(*line_idx + 1) as u32),
            format!("h{level}"),
            vec![Token::new("level", format!("h{level}"), false)],
            body_tokens,
        );
        parents.push((*level, qualified));
    }

    if headings.is_empty() && !source.trim().is_empty() {
        emit(
            &mut symbols,
            SymbolKind::Module,
            "(document)",
            "(document)",
            None,
            path,
            line_range(1, source.lines().count().max(1) as u32),
            "markdown:document",
            vec![Token::new("section", "document", false)],
            tokenize(source),
        );
    }
    dedupe(symbols)
}

fn atx_heading(line: &str) -> Option<(usize, String)> {
    let hashes = line.chars().take_while(|ch| *ch == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = line[hashes..].trim_start();
    if rest.is_empty() && line.len() == hashes {
        return Some((hashes, String::new()));
    }
    if !line[hashes..].starts_with(char::is_whitespace) {
        return None;
    }
    let text = rest.trim_end_matches('#').trim().to_string();
    Some((hashes, text))
}

// ---------------------------------------------------------------------------
// Prisma schema
// ---------------------------------------------------------------------------

/// Prisma schemas are block-oriented: `model`, `enum`, `type`, `view`,
/// `datasource` and `generator` blocks with fields, enum values and block
/// attributes (`@@index`, `@@map`, ...). This is a conservative line/block
/// extractor rather than the tree-sitter-prisma crate, which requires Rust 1.90
/// while cdiff still supports 1.87.
fn parse_prisma(path: &str, source: &str) -> Vec<Symbol> {
    let lines: Vec<&str> = source.lines().collect();
    let mut symbols = Vec::new();
    let mut idx = 0usize;
    while idx < lines.len() {
        let header = prisma_without_comment(lines[idx]).trim().to_string();
        let Some((keyword, name)) = prisma_block_header(&header) else {
            idx += 1;
            continue;
        };
        let start_line = idx as u32 + 1;
        let mut depth = prisma_brace_delta(&header);
        let mut end = idx;
        while depth > 0 && end + 1 < lines.len() {
            end += 1;
            depth += prisma_brace_delta(&prisma_without_comment(lines[end]));
        }
        let body_start = idx + 1;
        let body_end = end.min(lines.len().saturating_sub(1));
        let is_config = matches!(keyword, "datasource" | "generator");
        let kind = match keyword {
            "enum" => SymbolKind::Enum,
            "type" => SymbolKind::TypeAlias,
            "model" | "view" => SymbolKind::Struct,
            _ => SymbolKind::Const,
        };
        let body_text = if body_start <= body_end {
            lines[body_start..=body_end]
                .iter()
                .map(|line| prisma_without_comment(line))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::new()
        };
        let body_tokens = if is_config {
            tokenize(&body_text)
        } else {
            Vec::new()
        };
        emit(
            &mut symbols,
            kind,
            &name,
            &name,
            None,
            path,
            line_range(start_line, (end as u32) + 1),
            header,
            tokenize(keyword),
            body_tokens,
        );
        if !is_config {
            let mut line_idx = body_start;
            while line_idx < end {
                let first = prisma_without_comment(lines[line_idx]).trim().to_string();
                if first.is_empty() || first == "}" {
                    line_idx += 1;
                    continue;
                }
                if first.starts_with("@@") {
                    emit(
                        &mut symbols,
                        SymbolKind::Const,
                        &first,
                        format!("{name}.{first}"),
                        Some(name.clone()),
                        path,
                        line_range(line_idx as u32 + 1, line_idx as u32 + 1),
                        first.clone(),
                        tokenize(&first),
                        Vec::new(),
                    );
                    line_idx += 1;
                    continue;
                }
                let field_start = line_idx;
                let mut field_text = first.clone();
                while prisma_nesting(&field_text) > 0 && line_idx + 1 < end {
                    line_idx += 1;
                    field_text.push(' ');
                    field_text.push_str(prisma_without_comment(lines[line_idx]).trim());
                }
                let field_end = line_idx;
                if let Some((field_name, rest)) = prisma_field(&field_text) {
                    emit(
                        &mut symbols,
                        SymbolKind::Field,
                        &field_name,
                        format!("{name}.{field_name}"),
                        Some(name.clone()),
                        path,
                        line_range(field_start as u32 + 1, field_end as u32 + 1),
                        rest.clone(),
                        tokenize(&rest),
                        Vec::new(),
                    );
                }
                line_idx += 1;
            }
        }
        idx = end + 1;
    }
    dedupe(symbols)
}

fn prisma_block_header(line: &str) -> Option<(&'static str, String)> {
    let mut parts = line.split_whitespace();
    let keyword = parts.next()?;
    let keyword = match keyword {
        "model" => "model",
        "enum" => "enum",
        "type" => "type",
        "view" => "view",
        "datasource" => "datasource",
        "generator" => "generator",
        _ => return None,
    };
    let name = parts.next()?.trim_end_matches('{').trim();
    if name.is_empty() || !line.contains('{') {
        return None;
    }
    Some((keyword, name.to_string()))
}

fn prisma_field(text: &str) -> Option<(String, String)> {
    let mut parts = text.split_whitespace();
    let name = parts.next()?.trim_end_matches(':').to_string();
    if name.is_empty() || name.starts_with("@@") {
        return None;
    }
    let rest = text[name.len()..].trim().to_string();
    Some((name, rest))
}

fn prisma_without_comment(line: &str) -> String {
    let mut quote = None;
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut idx = 0;
    while idx < chars.len() {
        let ch = chars[idx];
        if let Some(active) = quote {
            out.push(ch);
            if ch == active {
                quote = None;
            }
            idx += 1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            out.push(ch);
            idx += 1;
            continue;
        }
        if ch == '/' && chars.get(idx + 1) == Some(&'/') {
            break;
        }
        out.push(ch);
        idx += 1;
    }
    out
}

fn prisma_brace_delta(line: &str) -> i32 {
    let mut delta = 0;
    let mut quote = None;
    for ch in line.chars() {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '{' {
            delta += 1;
        } else if ch == '}' {
            delta -= 1;
        }
    }
    delta
}

fn prisma_nesting(text: &str) -> i32 {
    let mut depth = 0;
    let mut quote = None;
    for ch in text.chars() {
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '(' || ch == '[' {
            depth += 1;
        } else if ch == ')' || ch == ']' {
            depth -= 1;
        }
    }
    depth
}

// ---------------------------------------------------------------------------
// SQL
// ---------------------------------------------------------------------------

fn parse_sql(path: &str, source: &str) -> Vec<Symbol> {
    let cleaned = clean_psql_script(source);
    let source = cleaned.as_str();
    let sections = split_migration_sections(source);
    let mut symbols = Vec::new();
    match sections {
        Some(sections) => {
            for section in sections {
                let mut part = parse_sql_section(path, &section.text, section.start_line);
                for symbol in &mut part {
                    symbol.set_branch(section.label);
                }
                symbols.extend(part);
            }
        }
        None => symbols = parse_sql_section(path, source, 1),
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
            "sql:document",
            vec![Token::new("kind", "sql:document", false)],
            tokenize(source),
        );
    }
    dedupe(symbols)
}

fn parse_sql_section(path: &str, source: &str, start_line: u32) -> Vec<Symbol> {
    let mut symbols = Vec::new();
    for (statement, relative_start, relative_end) in split_sql_statements(source) {
        let normalized = normalize_sql(&statement);
        if normalized.is_empty() {
            continue;
        }
        let lower = normalized.to_ascii_lowercase();
        if is_noop_sql(&lower) {
            continue;
        }
        classify_sql(
            &statement,
            &normalized,
            &lower,
            relative_start,
            relative_end,
            path,
            &mut symbols,
        );
    }
    if start_line > 1 {
        for symbol in &mut symbols {
            symbol.range.start_line += start_line - 1;
            symbol.range.end_line += start_line - 1;
        }
    }
    symbols
}

struct MigrationSection {
    label: &'static str,
    text: String,
    start_line: u32,
}

fn split_migration_sections(source: &str) -> Option<Vec<MigrationSection>> {
    let lines: Vec<&str> = source.lines().collect();
    let mut markers: Vec<(usize, &'static str)> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let Some(comment) = trimmed.strip_prefix("--") else {
            continue;
        };
        let comment = comment.trim().to_ascii_lowercase();
        if comment.starts_with("migrate:up") {
            markers.push((idx, "migrate:up"));
        } else if comment.starts_with("migrate:down") {
            markers.push((idx, "migrate:down"));
        }
    }
    if markers.is_empty() {
        return None;
    }
    let mut sections = Vec::new();
    for (index, (line_idx, label)) in markers.iter().enumerate() {
        let start = line_idx + 1;
        let end = markers
            .get(index + 1)
            .map(|(next, _)| *next)
            .unwrap_or(lines.len());
        if start > end || start >= lines.len() {
            continue;
        }
        let text = lines[start..end].join("\n");
        if text.trim().is_empty() {
            continue;
        }
        sections.push(MigrationSection {
            label,
            text,
            start_line: start as u32 + 1,
        });
    }
    (!sections.is_empty()).then_some(sections)
}

/// Remove psql meta-commands and `COPY ... FROM stdin` payloads while keeping
/// line numbers stable.
fn clean_psql_script(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut in_copy = false;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if in_copy {
            if trimmed == "\\." {
                in_copy = false;
            }
            out.push('\n');
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("copy ") && lower.contains("from stdin") {
            in_copy = true;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if trimmed.starts_with('\\') {
            out.push('\n');
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn classify_sql(
    statement: &str,
    normalized: &str,
    lower: &str,
    start_line: u32,
    end_line: u32,
    path: &str,
    out: &mut Vec<Symbol>,
) {
    let range = line_range(start_line, end_line);
    let body_tokens = tokenize(normalized);
    if let Some(name) = identifier_after(statement, "create table") {
        emit_table(statement, &name, start_line, end_line, path, out);
        return;
    }
    if let Some(name) = identifier_after(statement, "create view")
        .or_else(|| identifier_after(statement, "create materialized view"))
    {
        emit(
            out,
            SymbolKind::Struct,
            leaf(&name),
            &name,
            None,
            path,
            range,
            "sql:view",
            vec![Token::new("kind", "sql:view", false)],
            body_tokens,
        );
        return;
    }
    if let Some(name) = identifier_after(statement, "create index")
        .or_else(|| identifier_after(statement, "create unique index"))
    {
        emit(
            out,
            SymbolKind::Const,
            leaf(&name),
            &name,
            None,
            path,
            range,
            "sql:index",
            vec![Token::new("kind", "sql:index", false)],
            body_tokens,
        );
        return;
    }
    if let Some(name) = identifier_after(statement, "create function")
        .or_else(|| identifier_after(statement, "create or replace function"))
        .or_else(|| identifier_after(statement, "create procedure"))
    {
        emit(
            out,
            SymbolKind::Function,
            leaf(&name),
            &name,
            None,
            path,
            range,
            "sql:function",
            vec![Token::new("kind", "sql:function", false)],
            body_tokens,
        );
        return;
    }
    if let Some(name) = identifier_after(statement, "create type") {
        let kind = if lower.contains("as enum") {
            SymbolKind::Enum
        } else {
            SymbolKind::TypeAlias
        };
        emit(
            out,
            kind,
            leaf(&name),
            &name,
            None,
            path,
            range,
            "sql:type",
            vec![Token::new("kind", "sql:type", false)],
            body_tokens,
        );
        return;
    }
    if let Some(name) = identifier_after(statement, "alter table") {
        for action in alter_actions(statement, &name, start_line) {
            emit(
                out,
                action.kind,
                action.name,
                action.qualified,
                Some(name.clone()),
                path,
                line_range(action.start_line, action.end_line),
                action.signature.clone(),
                tokenize(&action.signature),
                action.body_tokens,
            );
        }
        return;
    }
    if let Some(name) = identifier_after(statement, "drop table") {
        let display = format!("drop_table:{}", leaf(&name));
        emit(
            out,
            SymbolKind::Const,
            display.clone(),
            display,
            None,
            path,
            range,
            "sql:drop",
            vec![Token::new("kind", "sql:drop", false)],
            body_tokens,
        );
        return;
    }
    // Conservative fallback: name the statement by its leading keywords and
    // object, so an unrelated later edit does not rename it.
    let name = fallback_statement_name(lower);
    emit(
        out,
        SymbolKind::Const,
        name.clone(),
        name.clone(),
        None,
        path,
        range,
        "sql:statement",
        vec![Token::new("kind", "sql:statement", false)],
        body_tokens,
    );
}

fn emit_table(
    statement: &str,
    name: &str,
    start_line: u32,
    end_line: u32,
    path: &str,
    out: &mut Vec<Symbol>,
) {
    let range = line_range(start_line, end_line);
    emit(
        out,
        SymbolKind::Struct,
        leaf(name),
        name,
        None,
        path,
        range,
        "sql:table",
        vec![Token::new("kind", "sql:table", false)],
        Vec::new(),
    );
    for column in table_columns(statement, name, start_line) {
        emit(
            out,
            SymbolKind::Field,
            column.name.clone(),
            column.qualified.clone(),
            Some(name.to_string()),
            path,
            line_range(column.start_line, column.end_line),
            column.definition.clone(),
            tokenize(&column.definition),
            Vec::new(),
        );
    }
    for constraint in table_constraints(statement, name, start_line) {
        emit(
            out,
            SymbolKind::Const,
            constraint.name.clone(),
            constraint.qualified.clone(),
            Some(name.to_string()),
            path,
            line_range(constraint.start_line, constraint.end_line),
            constraint.definition.clone(),
            tokenize(&constraint.definition),
            Vec::new(),
        );
    }
}

struct SqlColumn {
    name: String,
    qualified: String,
    definition: String,
    start_line: u32,
    end_line: u32,
}

fn table_columns(statement: &str, table: &str, statement_start_line: u32) -> Vec<SqlColumn> {
    let Some((open, close)) = first_parenthesized(statement) else {
        return Vec::new();
    };
    let inner = &statement[open + 1..close];
    let inner_lower = inner.to_ascii_lowercase();
    let mut out = Vec::new();
    for part in split_top_level(inner, &inner_lower, ',') {
        let definition = part.trim();
        if definition.is_empty() {
            continue;
        }
        let offset = inner.find(definition).unwrap_or(0);
        let start_line =
            statement_start_line + statement[..open + 1 + offset].matches('\n').count() as u32;
        let end_line = start_line + definition.matches('\n').count() as u32;
        let first = definition
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(['"', '`', '\'']);
        let first_lower = first.to_ascii_lowercase();
        if matches!(
            first_lower.as_str(),
            "constraint" | "primary" | "foreign" | "unique" | "check" | "exclude"
        ) {
            continue;
        }
        if first.is_empty() {
            continue;
        }
        out.push(SqlColumn {
            name: first.to_string(),
            qualified: format!("{table}.{first}"),
            definition: definition.to_string(),
            start_line,
            end_line,
        });
    }
    out
}

struct SqlTableConstraint {
    name: String,
    qualified: String,
    definition: String,
    start_line: u32,
    end_line: u32,
}

fn table_constraints(
    statement: &str,
    table: &str,
    statement_start_line: u32,
) -> Vec<SqlTableConstraint> {
    let Some((open, close)) = first_parenthesized(statement) else {
        return Vec::new();
    };
    let inner = &statement[open + 1..close];
    let inner_lower = inner.to_ascii_lowercase();
    let mut out = Vec::new();
    for part in split_top_level(inner, &inner_lower, ',') {
        let definition = part.trim();
        if definition.is_empty() {
            continue;
        }
        let lower = definition.to_ascii_lowercase();
        let first = lower.split_whitespace().next().unwrap_or("");
        if !matches!(
            first,
            "constraint" | "primary" | "foreign" | "unique" | "check" | "exclude"
        ) {
            continue;
        }
        let name = if first == "constraint" {
            definition
                .split_whitespace()
                .nth(1)
                .unwrap_or("")
                .trim_matches(['"', '`', '\''])
                .to_string()
        } else {
            format!("{first}_key")
        };
        if name.is_empty() {
            continue;
        }
        let offset = inner.find(definition).unwrap_or(0);
        let start_line =
            statement_start_line + statement[..open + 1 + offset].matches('\n').count() as u32;
        let end_line = start_line + definition.matches('\n').count() as u32;
        out.push(SqlTableConstraint {
            name: format!("constraint:{name}"),
            qualified: format!("{table}.constraint:{name}"),
            definition: definition.to_string(),
            start_line,
            end_line,
        });
    }
    out
}

struct SqlAlter {
    kind: SymbolKind,
    name: String,
    qualified: String,
    signature: String,
    body_tokens: Vec<Token>,
    start_line: u32,
    end_line: u32,
}

fn constraint_action(text: &str, lower: &str) -> Option<(String, &'static str)> {
    let (keyword, prefix, fallback) = if lower.starts_with("add constraint") {
        ("constraint", "constraint:", "constraint")
    } else if lower.starts_with("drop constraint") {
        ("constraint", "drop_constraint:", "constraint")
    } else if lower.starts_with("add primary key") {
        ("primary key", "constraint:", "primary_key")
    } else if lower.starts_with("add foreign key") {
        ("foreign key", "constraint:", "foreign_key")
    } else if lower.starts_with("add unique") {
        ("unique", "constraint:", "unique")
    } else if lower.starts_with("add check") {
        ("check", "constraint:", "check")
    } else {
        return None;
    };
    let name = if keyword == "constraint" {
        after_keyword(text, keyword)?
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(['"', '`', '\''])
            .to_string()
    } else {
        fallback.to_string()
    };
    let name = if name.is_empty() {
        fallback.to_string()
    } else {
        name
    };
    Some((name, prefix))
}

fn alter_actions(statement: &str, table: &str, statement_start_line: u32) -> Vec<SqlAlter> {
    let lower = statement.to_ascii_lowercase();
    let Some(after) = lower.find("alter table") else {
        return Vec::new();
    };
    let rest_start = after + "alter table".len();
    let rest = statement[rest_start..].trim_start();
    let rest_lower = rest.to_ascii_lowercase();
    let table_end = rest_lower.find(char::is_whitespace).unwrap_or(rest.len());
    let actions_text = rest[table_end..].trim_start();
    let actions_lower = rest_lower[table_end..].trim_start();
    let mut out = Vec::new();
    for action in split_top_level(actions_text, actions_lower, ',') {
        let trimmed = action.trim().trim_start_matches([',', ';']);
        let trimmed = trimmed.trim();
        if trimmed.is_empty() {
            continue;
        }
        let action_lower = trimmed.to_ascii_lowercase();
        let offset = statement.find(trimmed).unwrap_or(0);
        let start_line = statement_start_line + statement[..offset].matches('\n').count() as u32;
        let end_line = start_line + trimmed.matches('\n').count() as u32;
        if let Some((name, prefix)) = constraint_action(trimmed, &action_lower) {
            let name = format!("{prefix}{name}");
            out.push(SqlAlter {
                kind: SymbolKind::Const,
                qualified: format!("{table}.{name}"),
                name,
                signature: trimmed.to_string(),
                body_tokens: tokenize(&action_lower),
                start_line,
                end_line,
            });
            continue;
        }
        let (kind, target, operation) = if action_lower.starts_with("add column") {
            (
                SymbolKind::Field,
                after_keyword(trimmed, "add column"),
                None,
            )
        } else if action_lower.starts_with("add ") {
            (SymbolKind::Field, after_keyword(trimmed, "add"), None)
        } else if action_lower.starts_with("drop column") {
            (
                SymbolKind::Field,
                after_keyword(trimmed, "drop column"),
                Some("drop_column"),
            )
        } else if action_lower.starts_with("alter column") {
            (
                SymbolKind::Field,
                after_keyword(trimmed, "alter column"),
                Some("alter_column"),
            )
        } else {
            (SymbolKind::Const, None, None)
        };
        if let Some(target) = target {
            let column = target
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(['"', '`', '\''])
                .to_string();
            if column.is_empty() {
                continue;
            }
            let (name, qualified) = match operation {
                Some(operation) => (
                    format!("{operation}:{column}"),
                    format!("{table}.{operation}:{column}"),
                ),
                None => (column.clone(), format!("{table}.{column}")),
            };
            out.push(SqlAlter {
                kind,
                name,
                qualified,
                signature: trimmed.to_string(),
                body_tokens: Vec::new(),
                start_line,
                end_line,
            });
        } else {
            let name = fallback_statement_name(&action_lower);
            out.push(SqlAlter {
                kind: SymbolKind::Const,
                name: name.clone(),
                qualified: format!("{table}.{name}"),
                signature: trimmed.to_string(),
                body_tokens: tokenize(&action_lower),
                start_line,
                end_line,
            });
        }
    }
    out
}

fn identifier_after(statement: &str, keyword: &str) -> Option<String> {
    let lower = statement.to_ascii_lowercase();
    let idx = lower.find(keyword)? + keyword.len();
    let mut rest = statement[idx..].trim_start();
    loop {
        let lower_rest = rest.to_ascii_lowercase();
        let mut advanced = false;
        for optional in ["if not exists", "if exists", "concurrently"] {
            if lower_rest.starts_with(optional) {
                rest = rest[optional.len()..].trim_start();
                advanced = true;
                break;
            }
        }
        if !advanced {
            break;
        }
    }
    let name: String = rest
        .chars()
        .take_while(|ch| {
            ch.is_alphanumeric() || matches!(ch, '_' | '.' | '$' | '"' | '`' | '[' | ']')
        })
        .collect();
    let name = name.trim_matches(['"', '`', '[', ']']).to_string();
    (!name.is_empty()).then_some(name)
}

fn after_keyword<'a>(text: &'a str, keyword: &str) -> Option<&'a str> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find(keyword)? + keyword.len();
    let rest = text[idx..].trim_start();
    (!rest.is_empty()).then_some(rest)
}

fn fallback_statement_name(lower: &str) -> String {
    lower
        .split_whitespace()
        .take(6)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(80)
        .collect()
}

fn leaf(name: &str) -> String {
    name.rsplit(['.', '"', '`', ']'])
        .next()
        .unwrap_or(name)
        .to_string()
}

fn is_noop_sql(lower: &str) -> bool {
    let first = lower.split_whitespace().next().unwrap_or("");
    matches!(first, "begin" | "commit" | "rollback")
        || lower.starts_with("start transaction")
        || lower.starts_with("set search_path")
}

/// Split a SQL script into statements, honoring quotes, dollar quotes and
/// comments. Returns `(text, start_line, end_line)`.
fn split_sql_statements(source: &str) -> Vec<(String, u32, u32)> {
    let chars: Vec<char> = source.chars().collect();
    let mut out = Vec::new();
    let mut buffer = String::new();
    let mut line = 1u32;
    let mut start_line = 1u32;
    let mut idx = 0;
    while idx < chars.len() {
        let ch = chars[idx];
        if ch == '-' && chars.get(idx + 1) == Some(&'-') {
            while idx < chars.len() && chars[idx] != '\n' {
                idx += 1;
            }
            continue;
        }
        if ch == '/' && chars.get(idx + 1) == Some(&'*') {
            idx += 2;
            while idx < chars.len() {
                if chars[idx] == '*' && chars.get(idx + 1) == Some(&'/') {
                    idx += 2;
                    break;
                }
                if chars[idx] == '\n' {
                    line += 1;
                }
                idx += 1;
            }
            continue;
        }
        if ch == '\'' || ch == '"' || ch == '`' {
            let quote = ch;
            buffer.push(ch);
            idx += 1;
            while idx < chars.len() {
                let current = chars[idx];
                buffer.push(current);
                if current == '\n' {
                    line += 1;
                }
                if current == quote {
                    if chars.get(idx + 1) == Some(&quote) {
                        buffer.push(quote);
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                    break;
                }
                idx += 1;
            }
            continue;
        }
        if ch == '$' {
            // Dollar quoting: $$ ... $$ or $tag$ ... $tag$
            if let Some(tag) = dollar_tag(&chars, idx) {
                let closing: Vec<char> = tag.chars().collect();
                for ch in &tag.chars().collect::<Vec<_>>() {
                    buffer.push(*ch);
                }
                idx += tag.chars().count();
                while idx < chars.len() {
                    if chars[idx] == '\n' {
                        line += 1;
                        buffer.push('\n');
                        idx += 1;
                        continue;
                    }
                    if chars[idx] == '$' && chars[idx..].starts_with(&closing) {
                        for ch in &closing {
                            buffer.push(*ch);
                        }
                        idx += closing.len();
                        break;
                    }
                    buffer.push(chars[idx]);
                    idx += 1;
                }
                continue;
            }
        }
        if ch == ';' {
            let text = buffer.trim().to_string();
            if !text.is_empty() {
                out.push((text, start_line, line));
            }
            buffer.clear();
            idx += 1;
            start_line = line;
            continue;
        }
        if ch == '\n' {
            line += 1;
            if buffer.is_empty() {
                idx += 1;
                continue;
            }
        }
        if buffer.is_empty() && !ch.is_whitespace() {
            start_line = line;
        }
        buffer.push(ch);
        idx += 1;
    }
    let text = buffer.trim().to_string();
    if !text.is_empty() {
        out.push((text, start_line, line));
    }
    out
}

fn dollar_tag(chars: &[char], start: usize) -> Option<String> {
    let mut end = start + 1;
    while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
        end += 1;
    }
    if chars.get(end) == Some(&'$') {
        Some(chars[start..=end].iter().collect())
    } else {
        None
    }
}

fn first_parenthesized(text: &str) -> Option<(usize, usize)> {
    let open = text.find('(')?;
    let mut depth = 0usize;
    for (offset, ch) in text[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((open, open + offset));
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level<'a>(text: &'a str, lower: &str, separator: char) -> Vec<&'a str> {
    debug_assert_eq!(text.len(), lower.len());
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (idx, ch) in lower.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ if ch == separator && depth == 0 => {
                out.push(&text[start..idx]);
                start = idx + ch.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&text[start..]);
    out
}

fn normalize_sql(statement: &str) -> String {
    // Lowercase keywords and unquoted identifiers; keep quoted strings,
    // quoted identifiers and dollar-quoted bodies exactly as written.
    let chars: Vec<char> = statement.chars().collect();
    let mut out = String::with_capacity(statement.len());
    let mut quote: Option<char> = None;
    let mut idx = 0;
    while idx < chars.len() {
        let ch = chars[idx];
        if let Some(active) = quote {
            out.push(ch);
            if ch == active {
                quote = None;
            }
            idx += 1;
            continue;
        }
        if ch == '\'' || ch == '"' || ch == '`' {
            quote = Some(ch);
            out.push(ch);
            idx += 1;
            continue;
        }
        if ch == '$' {
            if let Some(tag) = dollar_tag(&chars, idx) {
                for tag_ch in tag.chars() {
                    out.push(tag_ch);
                }
                idx += tag.chars().count();
                let closing: Vec<char> = tag.chars().collect();
                while idx < chars.len() {
                    if chars[idx] == '$' && chars[idx..].starts_with(&closing) {
                        for closing_ch in &closing {
                            out.push(*closing_ch);
                        }
                        idx += closing.len();
                        break;
                    }
                    out.push(chars[idx]);
                    idx += 1;
                }
                continue;
            }
        }
        if ch.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            idx += 1;
            continue;
        }
        out.extend(ch.to_lowercase());
        idx += 1;
    }
    out.trim().to_string()
}
