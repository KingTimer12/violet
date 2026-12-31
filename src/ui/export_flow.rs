//! Exporting a tab's rows to a file. A result read a page at a time is read
//! whole first (up to the row limit), so the file holds every row, not just
//! the ones on screen.

use std::path::PathBuf;

use violet_core::{Dialect as _, ResultSet};

use crate::export::{self, Format};
use crate::ui::workspace::thousands;

/// An export waiting for the rest of the rows.
pub struct PendingExport {
    pub path: PathBuf,
    pub format: Format,
    pub title: String,
    /// The table `INSERT`s go into, quoted.
    pub table: String,
    pub dialect: violet_core::SqlDialect,
}

/// Rows ready to be written.
pub struct Export {
    pub pending: PendingExport,
    pub set: ResultSet,
    /// The server has more rows.
    pub more: bool,
}

/// Renders and writes the file, and says what was written; `more` when the
/// server has more rows.
pub fn save(
    pending: &PendingExport,
    set: &ResultSet,
    more: bool,
) -> std::result::Result<String, String> {
    let quote = |name: &str| pending.dialect.quote_ident(name);
    let options = export::Options {
        table: &pending.table,
        quote: &quote,
        title: &pending.title,
        headers: true,
    };
    let bytes = export::render(set, pending.format, &options).map_err(|error| error.to_string())?;
    std::fs::write(&pending.path, bytes)
        .map_err(|error| format!("{}: {error}", pending.path.display()))?;
    let name = pending.path.file_name().map_or_else(
        || pending.path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let rows = thousands(set.rows.len());
    let cut = more || set.truncated;
    Ok(if cut {
        format!("Exported the first {rows} rows to {name}: the row limit was reached")
    } else {
        format!("Exported {rows} rows to {name}")
    })
}

/// `title` without characters file systems reject.
pub fn file_stem(title: &str) -> String {
    let stem: String = title
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let stem = stem.trim().trim_matches('.');
    if stem.is_empty() {
        "rows".to_owned()
    } else {
        stem.to_owned()
    }
}
