//! Detail-level agent behavior: sub-function hunks, snippet caps and paging.

use cdiff_core::detail::{attach_hunks, paginate, HunkSource};
use cdiff_core::model::Language;
use cdiff_core::model::SourceRange;
use cdiff_core::schema::{
    Change, ChangeType, DiffResponse, EffectiveMode, Location, Options, Stats,
};

fn ts_change(name: &str, old_line: u32, new_line: u32, end_old: u32, end_new: u32) -> Change {
    let location = |file: &str, line: u32, end: u32| Location {
        file: file.to_string(),
        qualified_name: name.to_string(),
        range: SourceRange {
            start_line: line,
            start_column: 1,
            end_line: end,
            end_column: 1,
        },
        branch: None,
    };
    Change {
        id: format!("chg_{name}"),
        kind: ChangeType::Modify,
        symbol_kind: cdiff_core::model::SymbolKind::Function,
        name: name.to_string(),
        old: Some(location("big.ts", old_line, end_old)),
        new: Some(location("big.ts", new_line, end_new)),
        confidence: 0.95,
        confidence_bucket: None,
        evidence: Vec::new(),
        attributes: Default::default(),
        hunks: Vec::new(),
        hunks_truncated: false,
        impact: None,
        role: None,
    }
}

#[test]
fn hunks_are_sub_function_and_clipped_to_the_symbol() {
    let old = "export function big() {\n  const a = 1;\n  const b = 2;\n  const c = 3;\n  const d = 4;\n  return a + b + c + d;\n}\n\nexport function other() {\n  return 9;\n}\n";
    let new = old
        .replace("const a = 1;", "const a = 10;")
        .replace("const c = 3;", "const c = 30;")
        .replace("return 9;", "return 99;");
    let options = Options::default();
    let mut changes = vec![
        ts_change("big", 1, 1, 7, 7),
        ts_change("other", 9, 9, 11, 11),
    ];
    attach_hunks(
        &mut changes,
        &[HunkSource {
            old_path: "big.ts",
            new_path: "big.ts",
            old,
            new: &new,
        }],
        &options,
    );

    let big = &changes[0];
    assert_eq!(big.hunks.len(), 2, "{:?}", big.hunks);
    assert!(big.hunks.iter().all(|hunk| {
        hunk.old
            .map(|range| range.start_line >= 1 && range.end_line <= 7)
            .unwrap_or(true)
            && hunk
                .new
                .map(|range| range.start_line >= 1 && range.end_line <= 7)
                .unwrap_or(true)
    }));
    assert!(big
        .hunks
        .iter()
        .any(|hunk| hunk.added.iter().any(|line| line.contains("a = 10"))));
    assert!(big
        .hunks
        .iter()
        .any(|hunk| hunk.added.iter().any(|line| line.contains("c = 30"))));

    let other = &changes[1];
    assert_eq!(other.hunks.len(), 1);
    assert!(other.hunks[0].added.iter().any(|line| line.contains("99")));

    // A symbol with no changed line gets no hunks.
    let mut no_hunks = vec![ts_change("other", 9, 9, 11, 11)];
    attach_hunks(
        &mut no_hunks,
        &[HunkSource {
            old_path: "big.ts",
            new_path: "big.ts",
            old: "export function other() {\n  return 9;\n}\n",
            new: "export function other() {\n  return 9;\n}\n",
        }],
        &options,
    );
    assert!(no_hunks[0].hunks.is_empty());
}

#[test]
fn snippet_lines_and_max_hunks_are_bounded_and_reported() {
    let old = (1..=20).map(|n| format!("line {n};\n")).collect::<String>();
    let new = (1..=20)
        .map(|n| {
            if n % 2 == 0 {
                format!("line {n} changed;\n")
            } else {
                format!("line {n};\n")
            }
        })
        .collect::<String>();
    let mut change = ts_change("big", 1, 1, 20, 20);
    let options = Options {
        max_hunks: 3,
        ..Default::default()
    };
    attach_hunks(
        std::slice::from_mut(&mut change),
        &[HunkSource {
            old_path: "big.ts",
            new_path: "big.ts",
            old: &old,
            new: &new,
        }],
        &options,
    );
    assert_eq!(change.hunks.len(), 3);
    assert!(change.hunks_truncated);

    // One contiguous replacement larger than snippet_lines is clipped and
    // flagged by the hunk itself.
    let old_block = "a1;\na2;\na3;\na4;\na5;\n";
    let new_block = "b1;\nb2;\nb3;\nb4;\nb5;\n";
    let mut big_hunk = ts_change("big", 1, 1, 5, 5);
    let options = Options {
        snippet_lines: 1,
        ..Default::default()
    };
    attach_hunks(
        std::slice::from_mut(&mut big_hunk),
        &[HunkSource {
            old_path: "big.ts",
            new_path: "big.ts",
            old: old_block,
            new: new_block,
        }],
        &options,
    );
    assert_eq!(big_hunk.hunks.len(), 1);
    assert!(big_hunk.hunks[0].truncated);
    assert!(big_hunk.hunks[0].removed.len() <= 1);
    assert!(big_hunk.hunks[0].added.len() <= 1);

    let mut disabled = ts_change("big", 1, 1, 20, 20);
    let options = Options {
        snippets: false,
        ..Default::default()
    };
    attach_hunks(
        std::slice::from_mut(&mut disabled),
        &[HunkSource {
            old_path: "big.ts",
            new_path: "big.ts",
            old: &old,
            new: &new,
        }],
        &options,
    );
    assert!(disabled.hunks.is_empty());
}

#[test]
fn pagination_keeps_totals_and_reports_the_next_page() {
    let changes = (0..5)
        .map(|n| ts_change(&format!("f{n}"), 1, 1, 1, 1))
        .collect::<Vec<_>>();
    let mut response = DiffResponse::new(
        Language::TypeScript,
        EffectiveMode::Fast,
        changes,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Stats {
            semantic_changes: 5,
            ..Default::default()
        },
        Vec::new(),
    );
    let options = Options {
        offset: 1,
        limit: 2,
        ..Default::default()
    };
    response.pagination = paginate(&mut response, &options);
    assert_eq!(response.changes.len(), 2);
    let page = response.pagination.as_ref().unwrap();
    assert_eq!(page.changes.total, 5);
    assert_eq!(page.changes.offset, 1);
    assert_eq!(page.changes.returned, 2);
    assert!(page.changes.has_more);
    assert_eq!(page.changes.next_offset, Some(3));
    assert_eq!(page.files.total, 0);
    assert!(page.hint.as_deref().unwrap_or("").contains("--offset 3"));
}

#[test]
fn hunks_are_clipped_to_the_symbol_range_instead_of_touching_neighbours() {
    let old = "function a() {\n  return 1;\n}\nfunction b() {\n  return 2;\n}\n";
    let new = "function a() {\n  return 1;\n};\nfunction bee() {\n  return 2;\n}\n";
    let mut change = ts_change("b", 4, 4, 6, 6);
    attach_hunks(
        std::slice::from_mut(&mut change),
        &[HunkSource {
            old_path: "big.ts",
            new_path: "big.ts",
            old,
            new,
        }],
        &Options::default(),
    );
    assert_eq!(change.hunks.len(), 1, "{:?}", change.hunks);
    let hunk = &change.hunks[0];
    assert_eq!(hunk.old, Some(cdiff_core::schema::LineRange::new(4, 4)));
    assert_eq!(hunk.new, Some(cdiff_core::schema::LineRange::new(4, 4)));
    assert_eq!(hunk.removed, vec!["function b() {".to_string()]);
    assert_eq!(hunk.added, vec!["function bee() {".to_string()]);
    assert!(!hunk.truncated);
}

#[test]
fn a_clipped_long_line_sets_truncated() {
    let old = format!("const x = \"{}\";\n", "a".repeat(300));
    let new = format!("const x = \"{}\";\n", "b".repeat(300));
    let mut change = ts_change("x", 1, 1, 1, 1);
    attach_hunks(
        std::slice::from_mut(&mut change),
        &[HunkSource {
            old_path: "big.ts",
            new_path: "big.ts",
            old: &old,
            new: &new,
        }],
        &Options::default(),
    );
    let hunk = &change.hunks[0];
    assert!(hunk.truncated);
    assert!(hunk.removed[0].ends_with('…'));
    assert!(hunk.added[0].ends_with('…'));
}
