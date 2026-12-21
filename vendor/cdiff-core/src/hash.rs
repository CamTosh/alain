use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash as _, Hasher};

use crate::model::{Hash, Token};

pub fn hash_bytes(bytes: &[u8]) -> Hash {
    *blake3::hash(bytes).as_bytes()
}

pub fn hash_tokens(label: &str, tokens: &[Token]) -> Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(label.as_bytes());
    hasher.update(&[0]);
    for token in tokens {
        hasher.update(token.kind.as_bytes());
        hasher.update(&[0]);
        hasher.update(token.text.as_bytes());
        hasher.update(&[0]);
        hasher.update(&[token.is_ident as u8]);
    }
    *hasher.finalize().as_bytes()
}

pub fn hash_identity(kind: &str, name: &str, signature_hash: &Hash, body_hash: &Hash) -> Hash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(kind.as_bytes());
    hasher.update(&[0]);
    hasher.update(name.as_bytes());
    hasher.update(&[0]);
    hasher.update(signature_hash);
    hasher.update(body_hash);
    *hasher.finalize().as_bytes()
}

pub fn shingles(tokens: &[Token], n: usize) -> Vec<u64> {
    if tokens.is_empty() {
        return Vec::new();
    }
    let n = n.min(tokens.len()).max(1);
    let mut out = Vec::with_capacity(tokens.len().saturating_sub(n) + 1);
    for window in tokens.windows(n) {
        let mut hasher = DefaultHasher::new();
        for token in window {
            token.kind.hash(&mut hasher);
            token.text.hash(&mut hasher);
            token.is_ident.hash(&mut hasher);
        }
        out.push(hasher.finish());
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub fn jaccard_sorted(a: &[u64], b: &[u64]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut i = 0;
    let mut j = 0;
    let mut intersection = 0usize;
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                intersection += 1;
                i += 1;
                j += 1;
            }
        }
    }
    let union = a.len() + b.len() - intersection;
    if union == 0 {
        1.0
    } else {
        intersection as f64 / union as f64
    }
}

/// Character-bigram Jaccard. Cheap enough for symbol names and robust to
/// small edits (`fetchUser` vs `fetch_user`).
pub fn name_similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let a = a.to_ascii_lowercase();
    let b = b.to_ascii_lowercase();
    if a.len() < 2 || b.len() < 2 {
        return if a == b { 1.0 } else { 0.0 };
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut a_grams: Vec<(char, char)> = a_chars.windows(2).map(|w| (w[0], w[1])).collect();
    let mut b_grams: Vec<(char, char)> = b_chars.windows(2).map(|w| (w[0], w[1])).collect();
    a_grams.sort_unstable();
    a_grams.dedup();
    b_grams.sort_unstable();
    b_grams.dedup();
    let mut i = 0;
    let mut j = 0;
    let mut intersection = 0usize;
    while i < a_grams.len() && j < b_grams.len() {
        match a_grams[i].cmp(&b_grams[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                intersection += 1;
                i += 1;
                j += 1;
            }
        }
    }
    let union = a_grams.len() + b_grams.len() - intersection;
    if union == 0 {
        1.0
    } else {
        intersection as f64 / union as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_similarity_is_high_for_similar_names() {
        assert_eq!(name_similarity("getUser", "getUser"), 1.0);
        assert!(name_similarity("getUser", "get_user") > 0.5);
        assert!(name_similarity("login", "logout") < name_similarity("login", "log_in"));
    }

    #[test]
    fn jaccard_handles_empty_sets() {
        assert_eq!(jaccard_sorted(&[], &[]), 1.0);
        assert_eq!(jaccard_sorted(&[1], &[]), 0.0);
        assert_eq!(jaccard_sorted(&[1, 2, 3], &[2, 3, 4]), 0.5);
    }
}
