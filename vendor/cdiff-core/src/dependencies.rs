//! File-level import dependency changes.

use std::collections::BTreeSet;

use crate::model::FileUnit;
use crate::schema::DependencyChange;

/// Compare the import sets of two versions of one file.
///
/// `file` is the new path when the file exists on the new side, otherwise the
/// old path. Both lists are sorted and deduplicated.
pub fn diff_imports(
    file: &str,
    old_imports: &[String],
    new_imports: &[String],
) -> Option<DependencyChange> {
    let old: BTreeSet<&str> = old_imports.iter().map(String::as_str).collect();
    let new: BTreeSet<&str> = new_imports.iter().map(String::as_str).collect();
    let added: Vec<String> = new
        .difference(&old)
        .map(|import| (*import).to_string())
        .collect();
    let removed: Vec<String> = old
        .difference(&new)
        .map(|import| (*import).to_string())
        .collect();
    if added.is_empty() && removed.is_empty() {
        return None;
    }
    Some(DependencyChange {
        file: file.to_string(),
        added,
        removed,
    })
}

pub fn diff_units(old: &FileUnit, new: &FileUnit) -> Option<DependencyChange> {
    let file = if new.path.is_empty() {
        old.path.as_str()
    } else {
        new.path.as_str()
    };
    diff_imports(file, &old.imports, &new.imports)
}
