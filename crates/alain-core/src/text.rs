//! Small, dependency-free text helpers shared by indexing and ranking.

/// Approximate model tokens. This is deliberately conservative enough to keep
/// packs inside the caller's budget without shipping a tokenizer in the core.
pub fn estimate_tokens(text: &str) -> usize {
    let chars = text.chars().count();
    if chars == 0 {
        0
    } else {
        chars.div_ceil(4).max(1)
    }
}

/// Split a phrase or a code identifier into lower-case terms.
///
/// `retryPayment` yields `retry`, `payment`; `HTTPClient` yields `http`,
/// `client`; punctuation and whitespace are separators.
pub fn split_terms(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut terms = Vec::new();
    let mut current = String::new();

    let flush = |current: &mut String, terms: &mut Vec<String>| {
        if !current.is_empty() {
            let term = current.to_ascii_lowercase();
            if !terms.contains(&term) {
                terms.push(term);
            }
            current.clear();
        }
    };

    for (index, ch) in chars.iter().enumerate() {
        if !ch.is_alphanumeric() {
            flush(&mut current, &mut terms);
            continue;
        }
        let previous = index
            .checked_sub(1)
            .and_then(|index| chars.get(index))
            .copied();
        let next = chars.get(index + 1).copied();
        if !current.is_empty() && ch.is_uppercase() {
            let after_lower = previous.is_some_and(|previous| previous.is_lowercase());
            let acronym_boundary = previous.is_some_and(|previous| previous.is_uppercase())
                && next.is_some_and(|next| next.is_lowercase());
            if after_lower || acronym_boundary {
                flush(&mut current, &mut terms);
            }
        }
        current.push(*ch);
    }
    flush(&mut current, &mut terms);
    terms
}

/// Terms suitable for a task description. Common task words ("fix", "add",
/// "please") are dropped so a request such as "fix retry billing" ranks
/// `retry` and `billing` symbols instead of every `fix` helper in the repo.
///
/// URLs and media tags are removed before splitting: issue bodies often include
/// screenshots and links whose host/path tokens would otherwise compete with
/// code identifiers. Ordinary HTML-like code such as `<textarea>` is kept.
pub fn task_terms(text: &str) -> Vec<String> {
    task_terms_weighted(text)
        .into_iter()
        .map(|term| term.text)
        .collect()
}

pub const TASK_TERM_LIMIT: usize = 128;
pub const TASK_TITLE_WEIGHT: u32 = 3;
pub const TASK_CODE_WEIGHT: u32 = 2;
pub const TASK_FENCE_WEIGHT: u32 = 1;

/// A task term with its relative importance. The first substantive line is
/// the task summary; later lines are details and weigh less.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskTerm {
    pub text: String,
    pub weight: u32,
}

/// Extract weighted task terms. Terms are kept in first-appearance order and
/// capped at 64 so the scorer's term mask and the emitted reasons cover the
/// complete set. Boilerplate sections, URLs, media and contraction fragments
/// are removed before extraction.
pub fn task_terms_weighted(text: &str) -> Vec<TaskTerm> {
    let cleaned = task_text(text);
    let mut terms: Vec<TaskTerm> = Vec::new();
    let mut title_seen = false;
    let mut fence: Option<char> = None;
    for line in cleaned.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(marker) = fence {
            if line.trim().starts_with(&marker.to_string().repeat(3)) {
                fence = None;
                continue;
            }
            add_task_terms(&mut terms, line, TASK_FENCE_WEIGHT);
            continue;
        }
        if line.trim().starts_with("```") || line.trim().starts_with("~~~") {
            fence = Some(if line.trim().starts_with("```") {
                '`'
            } else {
                '~'
            });
            continue;
        }
        let weight = if title_seen { 1 } else { TASK_TITLE_WEIGHT };
        title_seen = true;
        for (segment, is_code) in inline_code_segments(line) {
            add_task_terms(
                &mut terms,
                &segment,
                if is_code { TASK_CODE_WEIGHT } else { weight },
            );
        }
    }
    terms
}

fn add_task_terms(terms: &mut Vec<TaskTerm>, text: &str, weight: u32) {
    for term in split_terms(text) {
        if term.len() < 2 || TASK_STOPWORDS.contains(&term.as_str()) {
            continue;
        }
        if let Some(existing) = terms.iter_mut().find(|existing| existing.text == term) {
            if weight > existing.weight {
                existing.weight = weight;
            }
        } else if terms.len() < TASK_TERM_LIMIT {
            terms.push(TaskTerm { text: term, weight });
        }
    }
}

fn inline_code_segments(line: &str) -> Vec<(String, bool)> {
    let mut segments = Vec::new();
    let bytes = line.as_bytes();
    let mut cursor = 0usize;
    let mut normal_start = 0usize;
    while cursor < bytes.len() {
        if bytes[cursor] != b'`' {
            cursor += 1;
            continue;
        }
        let run_start = cursor;
        let mut run = 0usize;
        while cursor < bytes.len() && bytes[cursor] == b'`' {
            cursor += 1;
            run += 1;
        }
        if normal_start < run_start {
            segments.push((line[normal_start..run_start].to_string(), false));
        }
        let delimiter = run;
        let code_start = cursor;
        let mut close = None;
        let mut scan = cursor;
        while scan < bytes.len() {
            if bytes[scan] != b'`' {
                scan += 1;
                continue;
            }
            let candidate = scan;
            let mut candidate_run = 0usize;
            while scan < bytes.len() && bytes[scan] == b'`' {
                scan += 1;
                candidate_run += 1;
            }
            if candidate_run >= delimiter {
                close = Some((candidate, scan));
                break;
            }
        }
        if let Some((close_start, close_end)) = close {
            if code_start < close_start {
                segments.push((line[code_start..close_start].to_string(), true));
            }
            normal_start = close_end;
            cursor = close_end;
        } else {
            if code_start < bytes.len() {
                segments.push((line[code_start..].to_string(), true));
            }
            normal_start = bytes.len();
            cursor = bytes.len();
        }
    }
    if normal_start < bytes.len() {
        segments.push((line[normal_start..].to_string(), false));
    }
    segments
}

/// Strip URL, media and issue-template noise from a task while preserving
/// technical text.
pub fn task_text(text: &str) -> String {
    strip_urls(&strip_media_tags(&strip_task_sections(text)))
}

fn strip_task_sections(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut skip_level: Option<usize> = None;
    let mut fence: Option<char> = None;
    let mut seen_content = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(marker) = fence {
            if trimmed.starts_with(&marker.to_string().repeat(3)) {
                fence = None;
            }
            if skip_level.is_none() {
                out.push_str(line);
                out.push('\n');
                if !trimmed.is_empty() {
                    seen_content = true;
                }
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = Some(if trimmed.starts_with("```") { '`' } else { '~' });
            if skip_level.is_none() {
                out.push_str(line);
                out.push('\n');
                seen_content = true;
            }
            continue;
        }
        if let Some((level, title)) = markdown_heading(trimmed) {
            if skip_level.is_some_and(|skip| level > skip) {
                continue;
            }
            if skip_level.is_some() {
                skip_level = None;
            }
            if is_boilerplate_heading(title) && seen_content {
                skip_level = Some(level);
                continue;
            }
        } else if skip_level.is_some() {
            continue;
        }
        if seen_content && (is_metadata_line(trimmed) || is_attachment_line(trimmed)) {
            continue;
        }
        out.push_str(line);
        out.push('\n');
        if !trimmed.is_empty() {
            seen_content = true;
        }
    }
    out
}

fn markdown_heading(line: &str) -> Option<(usize, &str)> {
    let level = line.chars().take_while(|ch| *ch == '#').count();
    if !(1..=6).contains(&level) {
        return None;
    }
    let rest = &line[level..];
    if !rest.chars().next().is_some_and(|ch| ch.is_whitespace()) {
        return None;
    }
    let title = rest.trim().trim_end_matches('#').trim();
    Some((level, title))
}

fn is_boilerplate_heading(title: &str) -> bool {
    let mut lower = title.trim().trim_end_matches(':').to_ascii_lowercase();
    if let Some(index) = lower.find('(') {
        lower.truncate(index);
        lower = lower.trim().to_string();
    }
    const BLOCKED: &[&str] = &[
        "environment",
        "additional info",
        "additional information",
        "screenshots",
        "screenshots or video",
        "screen recording",
        "screen recordings",
        "system information",
        "system info",
        "device",
        "platform",
        "metadata",
        "browser",
        "os",
        "video",
        "images",
        "media",
    ];
    BLOCKED.contains(&lower.as_str())
}

fn is_metadata_line(line: &str) -> bool {
    let lower = line.trim_start().to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "os:",
        "browser:",
        "version:",
        "zoom level:",
        "reproducible in incognito:",
        "app:",
        "device:",
        "platform:",
        "node:",
        "npm:",
        "pnpm:",
        "yarn:",
        "chrome:",
        "firefox:",
        "safari:",
        "edge:",
        "chromium:",
        "helium:",
    ];
    PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
}

fn is_attachment_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    if lower.trim_start().starts_with("![") {
        return true;
    }
    const PHRASES: &[&str] = &[
        "video attached",
        "image attached",
        "screenshot attached",
        "see attached",
        "attached below",
        "attached for reference",
    ];
    PHRASES.iter().any(|phrase| lower.contains(phrase))
}

fn strip_media_tags(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'<' {
            let rest = &lower[index..];
            let media = (rest.starts_with("<img") && tag_boundary(rest.as_bytes().get(4).copied()))
                || (rest.starts_with("<video") && tag_boundary(rest.as_bytes().get(6).copied()))
                || (rest.starts_with("<audio") && tag_boundary(rest.as_bytes().get(6).copied()));
            if media {
                if let Some(end) = lower[index..].find('>') {
                    index += end + 1;
                    out.push(' ');
                    continue;
                }
            }
        }
        let ch = text[index..].chars().next().expect("valid char boundary");
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

fn tag_boundary(next: Option<u8>) -> bool {
    matches!(
        next,
        None | Some(b' ') | Some(b'\n') | Some(b'\r') | Some(b'\t') | Some(b'>') | Some(b'/')
    )
}

fn strip_urls(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut start = 0usize;
    while start < bytes.len() {
        let http = lower[start..].find("http://").map(|pos| start + pos);
        let https = lower[start..].find("https://").map(|pos| start + pos);
        let Some(position) = http.into_iter().chain(https).min() else {
            out.push_str(&text[start..]);
            break;
        };
        out.push_str(&text[start..position]);
        let mut end = position
            + if lower[position..].starts_with("https://") {
                8
            } else {
                7
            };
        while end < bytes.len() {
            let ch = text[end..].chars().next().expect("valid char boundary");
            if ch.is_whitespace() || matches!(ch, ')' | ']' | '>' | '"' | '\'') {
                break;
            }
            end += ch.len_utf8();
        }
        start = end;
    }
    out
}

/// Search terms preserve the caller's words; only duplicates are removed.
pub fn search_terms(text: &str) -> Vec<String> {
    split_terms(text)
}

pub const TASK_STOPWORDS: &[&str] = &[
    "the",
    "and",
    "for",
    "with",
    "this",
    "that",
    "from",
    "into",
    "onto",
    "about",
    "after",
    "before",
    "between",
    "without",
    "within",
    "fix",
    "fixes",
    "fixed",
    "fixing",
    "add",
    "adds",
    "added",
    "adding",
    "update",
    "updates",
    "updated",
    "updating",
    "change",
    "changes",
    "changed",
    "changing",
    "refactor",
    "refactoring",
    "refactored",
    "implement",
    "implements",
    "implemented",
    "support",
    "supports",
    "supporting",
    "bug",
    "bugs",
    "issue",
    "issues",
    "please",
    "make",
    "makes",
    "need",
    "needs",
    "needed",
    "when",
    "where",
    "what",
    "which",
    "while",
    "how",
    "why",
    "test",
    "tests",
    "tested",
    "testing",
    "code",
    "function",
    "functions",
    "method",
    "methods",
    "file",
    "files",
    "line",
    "lines",
    "feature",
    "features",
    "task",
    "work",
    "working",
    "a",
    "an",
    "to",
    "in",
    "on",
    "of",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "it",
    "its",
    "we",
    "i",
    "you",
    "our",
    "by",
    "as",
    "at",
    "or",
    "not",
    "no",
    "yes",
    "do",
    "does",
    "did",
    "can",
    "should",
    "would",
    "could",
    "will",
    "use",
    "using",
    "used",
    "return",
    "returns",
    "returned",
    "so",
    "if",
    "then",
    "than",
    "only",
    "also",
    "all",
    "any",
    "some",
    "more",
    "most",
    "new",
    "old",
    "one",
    "two",
    "first",
    "last",
    "next",
    "same",
    "other",
    "such",
    "here",
    "there",
    "now",
    // Contraction fragments left by apostrophe splitting ("drag-and-drop'ing").
    "ed",
    "ing",
    "ll",
    "ve",
    "re",
    "don",
    "doesn",
    "isn",
    "aren",
    "wasn",
    "weren",
    "hasn",
    "haven",
    "hadn",
    "didn",
    "couldn",
    "wouldn",
    "shouldn",
    "mustn",
    "needn",
    "mightn",
    "won",
    // Issue-template labels and fluff. Technical feature nouns such as
    // "browser", "video" or "screenshot" are handled by section/media
    // stripping instead of being banned from real tasks.
    "description",
    "steps",
    "step",
    "reproduce",
    "reproduction",
    "repro",
    "expected",
    "actual",
    "behavior",
    "behaviour",
    "additional",
    "info",
    "information",
];

/// Keep the first `max` lines and say whether anything was dropped.
pub fn truncate_lines(text: &str, max: usize) -> (String, bool) {
    if max == 0 {
        return (String::new(), !text.is_empty());
    }
    let mut lines = text.lines();
    let mut kept = String::new();
    for _ in 0..max {
        match lines.next() {
            Some(line) => {
                kept.push_str(line);
                kept.push('\n');
            }
            None => break,
        }
    }
    let truncated = lines.next().is_some();
    if !truncated {
        if kept.ends_with('\n') {
            kept.pop();
        }
    } else if kept.ends_with('\n') {
        kept.pop();
    }
    (kept, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_split_on_case_and_punctuation() {
        assert_eq!(split_terms("retryPayment"), vec!["retry", "payment"]);
        assert_eq!(split_terms("HTTPClient"), vec!["http", "client"]);
        assert_eq!(
            split_terms("src/retry_payment.ts"),
            vec!["src", "retry", "payment", "ts"]
        );
    }

    #[test]
    fn task_terms_drop_task_boilerplate() {
        assert_eq!(task_terms("fix retry billing"), vec!["retry", "billing"]);
        assert_eq!(task_terms("Please update the README"), vec!["readme"]);
    }

    #[test]
    fn task_terms_drop_urls_and_media_tags() {
        let terms = task_terms(
            "Fix <textarea> wrapping, see https://github.com/org/repo/pull/1 \
             and <img src=\"shot.png\" alt=\"preview\">",
        );
        assert!(terms.contains(&"textarea".to_string()));
        assert!(!terms.contains(&"github".to_string()));
        assert!(!terms.contains(&"https".to_string()));
        assert!(!terms.contains(&"preview".to_string()));
    }

    #[test]
    fn task_terms_weight_first_line() {
        let terms = task_terms_weighted("command palette\n\nrecents in selection mode");
        let command = terms
            .iter()
            .find(|term| term.text == "command")
            .expect("title term");
        let recents = terms
            .iter()
            .find(|term| term.text == "recents")
            .expect("body term");
        assert_eq!(command.weight, TASK_TITLE_WEIGHT);
        assert_eq!(recents.weight, 1);
    }

    #[test]
    fn task_terms_boost_inline_and_fenced_code() {
        let inline = task_terms_weighted("Use `maskUnits` in SVG\n\nbody mask");
        for expected in ["mask", "units"] {
            let found = inline
                .iter()
                .find(|term| term.text == expected)
                .expect("inline code term");
            assert_eq!(found.weight, TASK_CODE_WEIGHT);
        }
        let svg = inline
            .iter()
            .find(|term| term.text == "svg")
            .expect("title prose term");
        assert_eq!(svg.weight, TASK_TITLE_WEIGHT);

        let fenced = task_terms_weighted("Title\n\n```\nrestoreElement\n```\nplain\n");
        for expected in ["restore", "element"] {
            let found = fenced
                .iter()
                .find(|term| term.text == expected)
                .expect("fenced code term");
            assert_eq!(found.weight, TASK_FENCE_WEIGHT);
        }
    }

    #[test]
    fn task_terms_strip_boilerplate_sections_and_metadata() {
        let text = "Fix command palette\n\n### Environment\nOS: MacOS\nBrowser: Chrome\n\n\
                    ### Additional Info\nVideo attached below\n\n\
                    ### Expected Behavior\nstill shows recents\n";
        let terms = task_terms(text);
        for expected in ["command", "palette", "still", "shows", "recents"] {
            assert!(
                terms.contains(&expected.to_string()),
                "missing {expected}: {terms:?}"
            );
        }
        for removed in [
            "mac",
            "chrome",
            "video",
            "attached",
            "environment",
            "expected",
            "behavior",
        ] {
            assert!(
                !terms.contains(&removed.to_string()),
                "kept {removed}: {terms:?}"
            );
        }

        let metadata = task_terms(
            "Instant replacement\n\nOS: MacOS\nBrowser: Helium\nApp: https://excalidraw.com/\n\nfile is replaced",
        );
        for removed in ["mac", "os", "helium", "excalidraw", "https"] {
            assert!(
                !metadata.contains(&removed.to_string()),
                "kept {removed}: {metadata:?}"
            );
        }
        assert!(metadata.contains(&"replacement".to_string()));
    }

    #[test]
    fn task_terms_drop_contraction_fragments() {
        let terms = task_terms("drag-and-drop'ing a file");
        assert!(terms.contains(&"drag".to_string()));
        assert!(terms.contains(&"drop".to_string()));
        for removed in ["ing", "ed", "ll", "ve", "re"] {
            assert!(
                !terms.contains(&removed.to_string()),
                "kept {removed}: {terms:?}"
            );
        }
    }

    #[test]
    fn task_terms_are_capped_and_keep_code_fences() {
        let many = (0..200)
            .map(|index| format!("term{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(task_terms(&many).len(), TASK_TERM_LIMIT);

        let fenced = task_terms("Task\n\n```\n# Environment\nOS: MacOS\n```\nkeep");
        assert!(fenced.contains(&"environment".to_string()));
        assert!(fenced.contains(&"mac".to_string()));
    }

    #[test]
    fn token_estimate_is_positive_for_nonempty_text() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
    }
}
