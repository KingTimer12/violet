//! A table's statistics: size, rows, indexes and their use, last vacuum
//! and analyze, in a dialog opened from the table's menu.

use violet_core::{QueryOutput, Result};

use super::state::Loadable;
use crate::health::bytes;
use crate::stats::TableStats;

/// What the database says of the table, by name.
pub fn facts(stats: &TableStats) -> Vec<(&'static str, String)> {
    let mut facts = Vec::new();
    if let Some(total) = stats.total_bytes {
        let mut text = bytes(total);
        if let (Some(table), Some(index)) = (stats.table_bytes, stats.index_bytes) {
            text.push_str(&format!(
                " ({} table, {} indexes)",
                bytes(table),
                bytes(index)
            ));
        }
        facts.push(("Size", text));
    }
    if let Some(rows) = stats.rows {
        facts.push(("Rows (estimate)", format!("{rows:.0}")));
    }
    if let Some(share) = stats.dead_share() {
        facts.push((
            "Dead rows",
            format!(
                "{:.0} ({:.1}%)",
                stats.dead_rows.unwrap_or(0.0),
                share * 100.0
            ),
        ));
    }
    if stats.last_vacuum.is_some() || stats.last_analyze.is_some() {
        let or_never = |at: &Option<String>| at.clone().unwrap_or_else(|| "never".into());
        facts.push(("Last vacuum", or_never(&stats.last_vacuum)));
        facts.push(("Last analyze", or_never(&stats.last_analyze)));
    }
    if let Some(change) = &stats.last_change {
        facts.push(("Last change", change.clone()));
    }
    facts
}

/// What a table's statistics say, or that they say nothing.
pub fn read(result: &Result<QueryOutput>) -> Loadable<TableStats> {
    match result {
        Ok(output) => match TableStats::from_sets(&output.sets) {
            Some(stats) => Loadable::Ready(stats),
            None => Loadable::Failed("The database reports nothing for this table.".into()),
        },
        Err(error) => Loadable::Failed(error.message.clone()),
    }
}

/// Why an index nobody read is marked.
pub const UNUSED: &str =
    "Nothing has read this index since the statistics were reset. It slows writes and takes space.";
