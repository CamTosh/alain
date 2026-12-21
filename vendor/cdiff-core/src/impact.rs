//! Lexical impact checks for renames, removals and signature changes.
//!
//! This is deliberately a scan, not a type-checked reference graph. It answers
//! the two questions agents actually ask before claiming a refactor is done —
//! "does the old name still appear?" and "where are the call sites?" — across
//! the whole compared tree. The default indexed mode reports `method: "index"`
//! and classifies sites as code, comment, string or doc; `method: "text_scan"`
//! is the plain `--impact repo` fallback. Callers can price that uncertainty
//! correctly.

use std::collections::HashMap;

use rayon::prelude::*;

use crate::model::Language;
use crate::schema::{
    Change, ChangeType, Impact, ImpactKind, ImpactSite, ImpactStatus, Location, ReferenceKind,
};

#[derive(Clone, Debug)]
pub struct ReferenceHit {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub text: String,
    pub kind: ReferenceKind,
}

pub const MAX_EXCERPT_CHARS: usize = 160;

/// The identifier a change needs to search for, if any.
///
/// - rename/remove: the old name, to prove no stale call site remains;
/// - modify with a signature change: the current name, to list call sites that
///   may need argument updates.
pub fn search_name(change: &Change) -> Option<(String, ImpactKind)> {
    // Key/section/statement renames in documents are not code references.
    let document = change
        .new
        .as_ref()
        .or(change.old.as_ref())
        .and_then(|location| Language::from_extension(&location.file))
        .map(Language::is_document)
        .unwrap_or(false);
    if document {
        return None;
    }
    // A rename can be classified as `rename`, `modify` or `move` depending on
    // what else changed at the same time. `renamed_from` is the reliable
    // signal, so check it before the change type.
    if let Some(old) = change
        .attributes
        .get("renamed_from")
        .and_then(|value| value.as_str())
    {
        return Some((leaf_name(old), ImpactKind::StaleReferences));
    }
    match change.kind {
        ChangeType::Rename | ChangeType::Move => {
            let old = change.old.as_ref()?;
            let new = change.new.as_ref()?;
            let old_leaf = leaf_name(&old.qualified_name);
            if old_leaf != leaf_name(&new.qualified_name) {
                Some((old_leaf, ImpactKind::StaleReferences))
            } else {
                signature_call_sites(change)
            }
        }
        ChangeType::Remove => {
            let old = change.old.as_ref()?;
            Some((leaf_name(&old.qualified_name), ImpactKind::StaleReferences))
        }
        ChangeType::Modify => signature_call_sites(change),
        ChangeType::Add => None,
    }
}

fn signature_call_sites(change: &Change) -> Option<(String, ImpactKind)> {
    let signature_changed = change
        .attributes
        .get("aspects")
        .and_then(|value| value.as_array())
        .map(|aspects| {
            aspects
                .iter()
                .any(|aspect| aspect.as_str() == Some("signature"))
        })
        .unwrap_or(false);
    signature_changed.then(|| (change.name.clone(), ImpactKind::CallSites))
}

fn leaf_name(qualified: &str) -> String {
    qualified
        .rsplit('.')
        .next()
        .unwrap_or(qualified)
        .to_string()
}

/// Attach an [`Impact`] to every change that has a meaningful reference check.
///
/// `hits` must already contain all textual hits for the searched tree. The
/// function filters out the declaration itself and caps the reported sites.
pub fn attach_impact(
    changes: &mut [Change],
    hits: &[ReferenceHit],
    scope: impl Into<String>,
    max_sites: usize,
    search_truncated: bool,
    note: Option<String>,
) {
    attach_impact_with_method(
        changes,
        hits,
        scope,
        max_sites,
        search_truncated,
        note,
        "text_scan",
        false,
    );
}

/// Attach impact from an indexed lexical scan. Sites carry `code`, `comment`
/// or `string` kinds and the code/text counts are reported separately.
pub fn attach_indexed_impact(
    changes: &mut [Change],
    hits: &[ReferenceHit],
    scope: impl Into<String>,
    max_sites: usize,
    search_truncated: bool,
) {
    attach_impact_with_method(
        changes,
        hits,
        scope,
        max_sites,
        search_truncated,
        None,
        "index",
        true,
    );
}

#[allow(clippy::too_many_arguments)]
fn attach_impact_with_method(
    changes: &mut [Change],
    hits: &[ReferenceHit],
    scope: impl Into<String>,
    max_sites: usize,
    search_truncated: bool,
    note: Option<String>,
    method: &'static str,
    indexed: bool,
) {
    let scope = scope.into();
    // Most searched names are plain identifiers. Index the hits once so each
    // change only visits lines that mention its name instead of rescanning the
    // whole hit set (which is O(changes * hits) on a large commit). Names that
    // are not plain identifiers keep the full scan in the helper.
    let hit_index = if hits.is_empty() {
        HashMap::new()
    } else {
        hit_identifier_index(hits)
    };
    changes.par_iter_mut().for_each(|change| {
        attach_impact_to_change(
            change,
            hits,
            &hit_index,
            &scope,
            max_sites,
            search_truncated,
            note.as_deref(),
            method,
            indexed,
        );
    });
}

#[allow(clippy::too_many_arguments)]
fn attach_impact_to_change(
    change: &mut Change,
    hits: &[ReferenceHit],
    hit_index: &HashMap<&str, Vec<usize>>,
    scope: &str,
    max_sites: usize,
    search_truncated: bool,
    note: Option<&str>,
    method: &'static str,
    indexed: bool,
) {
    let Some((name, kind)) = search_name(change) else {
        return;
    };
    let declaration = change.new.as_ref();
    let origin = match kind {
        ImpactKind::StaleReferences => change.old.as_ref().or(change.new.as_ref()),
        ImpactKind::CallSites => change.new.as_ref().or(change.old.as_ref()),
    };
    let origin_file = origin.map(|location| location.file.as_str());
    let qualifier = reference_qualifier(change, kind);
    let mut references = 0usize;
    let mut code_references = 0usize;
    let mut text_references = 0usize;
    let mut sites: Vec<ImpactSite> = Vec::new();
    let mut consider = |hit: &ReferenceHit| {
        if !contains_identifier(&hit.text, &name) {
            return;
        }
        let same_file = origin_file == Some(hit.file.as_str());
        if !matches_reference(&hit.text, &name, qualifier.as_deref(), same_file) {
            return;
        }
        if kind == ImpactKind::CallSites && is_declaration_line(declaration, hit) {
            return;
        }
        references += 1;
        match hit.kind {
            ReferenceKind::Code => code_references += 1,
            ReferenceKind::Comment | ReferenceKind::String | ReferenceKind::Doc => {
                text_references += 1;
            }
        }
        if sites.len() < max_sites {
            sites.push(ImpactSite {
                file: hit.file.clone(),
                line: hit.line,
                column: hit.column,
                excerpt: excerpt(&hit.text),
                kind: hit.kind,
            });
        }
    };
    if is_plain_identifier(&name) {
        if let Some(candidates) = hit_index.get(name.as_str()) {
            for &idx in candidates {
                consider(&hits[idx]);
            }
        }
    } else {
        for hit in hits {
            consider(hit);
        }
    }
    let status = if references == 0 {
        ImpactStatus::NoReferencesFound
    } else {
        ImpactStatus::ReferencesFound
    };
    let mut impact_note = note.map(str::to_string);
    if impact_note.is_none() {
        impact_note = Some(if indexed {
            "lexical whole-repo index; code references exclude comments, strings and docs, which are reported separately as text references".to_string()
        } else {
            match kind {
                ImpactKind::StaleReferences => {
                    "name-only textual scan; includes comments, strings, docs and same-named symbols in other scopes".to_string()
                }
                ImpactKind::CallSites => {
                    "textual scan; call sites may need argument or type updates".to_string()
                }
            }
        });
    }
    if let (Some(note), Some(qualifier)) = (impact_note.as_mut(), qualifier.as_deref()) {
        note.push_str(&format!(
            "; `{qualifier}.{name}` is a member, so only qualified or member-access references (`.{name}`) outside its declaring file are counted"
        ));
    }
    change.impact = Some(Impact {
        kind,
        status,
        method,
        scope: scope.to_string(),
        references,
        code_references,
        text_references,
        truncated: search_truncated || references > sites.len(),
        sites,
        note: impact_note,
    });
}

/// A name that is exactly one identifier under [`is_ident_byte`], the same
/// boundary rule `contains_identifier` uses. Anything else falls back to a
/// full hit scan so private names (`#field`) and Unicode still work.
fn is_plain_identifier(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(is_ident_byte)
}

fn hit_identifier_index<'a>(hits: &'a [ReferenceHit]) -> HashMap<&'a str, Vec<usize>> {
    let mut index: HashMap<&'a str, Vec<usize>> = HashMap::new();
    for (hit_idx, hit) in hits.iter().enumerate() {
        let bytes = hit.text.as_bytes();
        let mut start = None;
        for (pos, &byte) in bytes.iter().enumerate() {
            if is_ident_byte(byte) {
                start.get_or_insert(pos);
            } else if let Some(from) = start.take() {
                index_hit(&mut index, &hit.text[from..pos], hit_idx);
            }
        }
        if let Some(from) = start {
            index_hit(&mut index, &hit.text[from..], hit_idx);
        }
    }
    index
}

fn index_hit<'a>(index: &mut HashMap<&'a str, Vec<usize>>, token: &'a str, hit_idx: usize) {
    let entry = index.entry(token).or_default();
    if entry.last().copied() != Some(hit_idx) {
        entry.push(hit_idx);
    }
}

/// Mark changes that could have been checked but were not, so the absence of
/// an `impact` object is never ambiguous.
pub fn mark_not_checked(changes: &mut [Change], reason: &str) {
    for change in changes.iter_mut() {
        if search_name(change).is_none() {
            continue;
        }
        let (_, kind) = search_name(change).unwrap();
        change.impact = Some(Impact {
            kind,
            status: ImpactStatus::NotChecked,
            method: "text_scan",
            scope: "none".to_string(),
            references: 0,
            code_references: 0,
            text_references: 0,
            sites: Vec::new(),
            truncated: false,
            note: Some(reason.to_string()),
        });
    }
}

fn is_declaration_line(declaration: Option<&Location>, hit: &ReferenceHit) -> bool {
    let Some(declaration) = declaration else {
        return false;
    };
    declaration.file == hit.file && hit.line == declaration.range.start_line
}

/// Immediate container of a member symbol (`Store` for `Store.cookie`), if the
/// qualified name has one. Top-level names have no qualifier.
fn reference_qualifier(change: &Change, kind: ImpactKind) -> Option<String> {
    let location = match kind {
        ImpactKind::StaleReferences => change.old.as_ref().or(change.new.as_ref()),
        ImpactKind::CallSites => change.new.as_ref().or(change.old.as_ref()),
    }?;
    let (parent, _) = location.qualified_name.rsplit_once('.')?;
    let leaf_parent = parent.rsplit('.').next().unwrap_or(parent);
    (!leaf_parent.is_empty()).then(|| leaf_parent.to_string())
}

/// True when `text` mentions the symbol in a way that can plausibly refer to a
/// member. A bare same-named local variable in another file must not count;
/// `Store.cookie`, `this.cookie`, `store?.cookie`, `Type::cookie` and (in the
/// declaring file) a bare `cookie` do.
pub fn matches_reference(text: &str, name: &str, qualifier: Option<&str>, same_file: bool) -> bool {
    let Some(parent) = qualifier else {
        return contains_identifier(text, name);
    };
    if contains_identifier(text, &format!("{parent}.{name}")) {
        return true;
    }
    if contains_member_access(text, name) {
        return true;
    }
    same_file && contains_identifier(text, name)
}

fn contains_member_access(text: &str, name: &str) -> bool {
    for separator in [".", "?.", "::", "->"] {
        let pattern = format!("{separator}{name}");
        let bytes = text.as_bytes();
        let needle = pattern.as_bytes();
        let mut start = 0;
        while let Some(found) = text[start..].find(&pattern) {
            let idx = start + found;
            let after = idx + needle.len();
            if after >= bytes.len() || !is_ident_byte(bytes[after]) {
                return true;
            }
            start = idx + pattern.len().max(1);
            if start >= text.len() {
                break;
            }
        }
    }
    false
}

pub fn excerpt(text: &str) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let clipped: String = chars.by_ref().take(MAX_EXCERPT_CHARS).collect();
    if chars.next().is_some() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

/// True when `name` appears as a whole identifier in `haystack`.
pub fn contains_identifier(haystack: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let needle = name.as_bytes();
    let mut start = 0;
    while let Some(found) = haystack[start..].find(name) {
        let idx = start + found;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let after = idx + needle.len();
        let after_ok = after >= bytes.len() || !is_ident_byte(bytes[after]);
        if before_ok && after_ok {
            return true;
        }
        start = idx + name.len().max(1);
        if start >= haystack.len() {
            break;
        }
    }
    false
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Byte column (1-based) of the first whole-identifier occurrence.
pub fn column_of(haystack: &str, name: &str) -> u32 {
    if name.is_empty() {
        return 1;
    }
    let bytes = haystack.as_bytes();
    let needle = name.as_bytes();
    let mut start = 0;
    while let Some(found) = haystack[start..].find(name) {
        let idx = start + found;
        let before_ok = idx == 0 || !is_ident_byte(bytes[idx - 1]);
        let after = idx + needle.len();
        let after_ok = after >= bytes.len() || !is_ident_byte(bytes[after]);
        if before_ok && after_ok {
            return (idx + 1) as u32;
        }
        start = idx + name.len().max(1);
        if start >= haystack.len() {
            break;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_need_word_boundaries() {
        assert!(contains_identifier("let x = fetchUser(id)", "fetchUser"));
        assert!(!contains_identifier(
            "let x = fetchUserCache(id)",
            "fetchUser"
        ));
        assert!(!contains_identifier("obj.fetchUser", "fetch"));
        assert!(contains_identifier("obj.fetch", "fetch"));
        assert!(contains_identifier("fetch_user", "fetch_user"));
    }

    #[test]
    fn column_is_one_based() {
        assert_eq!(column_of("  fetchUser(id)", "fetchUser"), 3);
    }
}
