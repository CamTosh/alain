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
pub fn task_terms(text: &str) -> Vec<String> {
    split_terms(text)
        .into_iter()
        .filter(|term| term.len() >= 2 && !TASK_STOPWORDS.contains(&term.as_str()))
        .collect()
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
    fn token_estimate_is_positive_for_nonempty_text() {
        assert_eq!(estimate_tokens(""), 0);
        assert_eq!(estimate_tokens("abcd"), 1);
        assert_eq!(estimate_tokens("abcde"), 2);
    }
}
