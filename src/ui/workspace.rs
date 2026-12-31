//! Open tabs: SQL editors and table data views.

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use violet_app::{ExecOptions, RequestId};
use violet_core::{ConnectionId, OrderBy};

/// A data tab's relation and how it is filtered and sorted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataView {
    pub schema: String,
    pub relation: String,
    /// The filter box as typed.
    pub filter: String,
    /// The filter the rows shown were read with.
    pub applied: String,
    pub order: Option<OrderBy>,
    /// For a key-value store's key, its type (`hash`, `zset`...): what it
    /// reads with and how its rows are written back. The relation is then
    /// the key, and the filter a glob on its fields or members.
    pub subtype: Option<String>,
}

impl DataView {
    pub const fn new(schema: String, relation: String) -> Self {
        Self {
            schema,
            relation,
            filter: String::new(),
            applied: String::new(),
            order: None,
            subtype: None,
        }
    }
}

/// What a table's tab shows of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TableView {
    /// The table and the ones its keys link it to.
    #[default]
    Diagram,
    /// Its rows.
    Data,
}

/// A plan an explain returned, and the statement that asked for it.
#[derive(Clone, Debug)]
pub struct PlanRun {
    pub sql: String,
    pub plan: crate::plan::Plan,
}

/// The plan the last explain of the same statement returned before the
/// latest of `runs`.
pub fn previous_plan(runs: &[PlanRun]) -> Option<&crate::plan::Plan> {
    let (latest, before) = runs.split_last()?;
    before
        .iter()
        .rev()
        .find(|run| run.sql == latest.sql)
        .map(|run| &run.plan)
}

/// A result read a page at a time.
#[derive(Debug)]
pub struct Paging {
    /// The single statement being paged, as the user wrote it.
    pub base: String,
    /// How the first page was run; later pages run the same way.
    pub options: ExecOptions,
    pub loaded: u64,
    pub has_more: bool,
    pub total: Option<Count>,
}

/// A `count(*)` of a paged result.
#[derive(Debug)]
pub enum Count {
    Running(RequestId),
    Done(u64),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct ScriptFile {
    pub path: PathBuf,
    pub saved: String,
}

/// Where the server's `position` of an error is in the editor: `sql` was
/// sent, `shift` characters of it Violet's, and the rest starts at byte
/// `offset` of the text.
pub(crate) fn error_offset(sql: &str, shift: usize, offset: usize, position: u32) -> Option<usize> {
    let position = usize::try_from(position).ok()?;
    let mut chars = sql.char_indices().skip(shift);
    let start = chars.clone().next().map_or(sql.len(), |(at, _)| at);
    let within = chars
        .nth(position.saturating_sub(shift + 1))
        .map_or(sql.len(), |(at, _)| at);
    Some(offset + within.max(start) - start)
}

/// The SQL editors open when Violet closed, to open them again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SavedSession {
    pub tabs: Vec<SavedTab>,
    pub active: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SavedTab {
    pub title: String,
    pub connection: Option<ConnectionId>,
    pub sql: String,
    /// The file the script is saved in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

/// `850 ms`, `2.31 s`, `1 m 05 s`.
pub fn format_duration(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis < 1_000 {
        format!("{millis} ms")
    } else if millis < 60_000 {
        format!("{:.2} s", duration.as_secs_f64())
    } else {
        let seconds = duration.as_secs();
        format!("{} m {:02} s", seconds / 60, seconds % 60)
    }
}

/// `12345` as `12,345`.
pub fn thousands(value: impl fmt::Display) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_previous_plan_is_of_the_same_statement() {
        let run = |sql: &str, cost: f64| PlanRun {
            sql: sql.into(),
            plan: crate::plan::Plan {
                roots: vec![crate::plan::PlanNode {
                    cost: Some(cost),
                    ..crate::plan::PlanNode::default()
                }],
                ..crate::plan::Plan::default()
            },
        };
        let cost = |runs: &[PlanRun]| previous_plan(runs).and_then(|plan| plan.roots[0].cost);
        assert_eq!(cost(&[]), None);
        assert_eq!(cost(&[run("a", 1.0)]), None);
        assert_eq!(
            cost(&[run("a", 1.0), run("b", 2.0), run("a", 3.0)]),
            Some(1.0)
        );
        assert_eq!(cost(&[run("a", 1.0), run("b", 2.0)]), None);
    }

    #[test]
    fn numbers_and_durations_read_well() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(format_duration(Duration::from_millis(42)), "42 ms");
        assert_eq!(format_duration(Duration::from_millis(2_310)), "2.31 s");
        assert_eq!(format_duration(Duration::from_secs(65)), "1 m 05 s");
    }
}
