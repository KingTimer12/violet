//! Advanced copy (Ctrl+Shift+C): the picked cells copied in any of the
//! export's text formats, with a preview of what lands on the clipboard.

use std::collections::BTreeMap;

use violet_core::ResultSet;

/// Characters the preview shows.
const PREVIEW: usize = 6_000;

/// `rows` by `columns` of `set` with its `edits`, as a result set of its
/// own; cells not `picked` are NULL.
pub fn block(
    set: &ResultSet,
    edits: &BTreeMap<(usize, usize), Option<String>>,
    rows: Vec<usize>,
    columns: &[usize],
    picked: impl Fn((usize, usize)) -> bool,
) -> ResultSet {
    let mut out = ResultSet {
        columns: columns.iter().map(|c| set.columns[*c].clone()).collect(),
        ..ResultSet::default()
    };
    for row in rows {
        out.rows.push(columns.iter().map(|column| {
            let cell = (row, *column);
            if !picked(cell) {
                return None;
            }
            match edits.get(&cell) {
                Some(change) => change.as_deref(),
                None => set.rows.get(row, *column).flatten(),
            }
        }));
    }
    out
}

/// What a preview of `text` shows of it.
pub fn preview(text: &str) -> String {
    match text.char_indices().nth(PREVIEW) {
        Some((end, _)) => format!("{}\n…", &text[..end]),
        None => text.to_owned(),
    }
}
