//! The earlier versions of a saved script: a list of them, what changed
//! from each to the script as it is now, and a way to put one back in
//! the editor.

use std::fmt::Write as _;
use std::time::Duration;

use violet_core::QueryOutput;
use violet_storage::{Performance, PlanSummary, Revision, RevisionNote, RunSummary};

use super::workspace::PlanRun;

/// The most lines compared line by line; past it the whole text counts as
/// changed.
const DIFF_CELLS: usize = 1_000_000;

/// Statement text kept with a run, in characters.
const STATEMENT_CHARS: usize = 200;

/// The steps of a plan kept with a version.
const HEAVIEST: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    Changes,
    Full,
}

/// A saved version, compared with the script as it is now.
pub(crate) struct Version {
    pub revision: Revision,
    /// The comment, and how the script ran when it was saved.
    pub note: RevisionNote,
    pub added: usize,
    pub removed: usize,
    /// The day it was saved: `Today`, `Yesterday` or a date.
    pub day: String,
    /// The time of day, to the second.
    pub time: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Change {
    Same,
    Removed,
    Added,
}

/// The saved versions of the script at `path`, newest first, each compared
/// with `current`, the script as it is now.
pub(crate) fn versions_of(
    store: &violet_storage::ScriptStore,
    path: &std::path::Path,
    current: &str,
) -> violet_core::Result<Vec<Version>> {
    let now = jiff::Zoned::now();
    Ok(store
        .revisions(path)?
        .into_iter()
        .filter_map(|revision| {
            let text = store.read_revision(path, revision.id).ok()?;
            let note = store.revision_note(path, revision.id);
            Some(Version::new(revision, note, &text, current, &now))
        })
        .collect())
}

/// The version to start on. The newest save is often the script as it is:
/// the first one that shows something.
pub(crate) fn first_changed(versions: &[Version]) -> usize {
    versions
        .iter()
        .position(|version| version.added + version.removed > 0)
        .unwrap_or(0)
}

impl Version {
    fn new(
        revision: Revision,
        note: RevisionNote,
        text: &str,
        current: &str,
        now: &jiff::Zoned,
    ) -> Self {
        let (day, time) = stamp(revision.id, now);
        let diff = line_diff(text, current);
        let count = |wanted| diff.iter().filter(|(change, _)| *change == wanted).count();
        let (added, removed) = (count(Change::Added), count(Change::Removed));
        Self {
            revision,
            note,
            added,
            removed,
            day,
            time,
        }
    }
}

/// The line under a version's time in the list: its comment, else how
/// the script ran. `true` for a comment.
pub(crate) fn second_line(note: &RevisionNote) -> Option<(String, bool)> {
    if let Some(first) = note.comment.lines().find(|line| !line.trim().is_empty()) {
        return Some((first.trim().to_owned(), true));
    }
    let run = note.performance.as_ref()?.run.as_ref()?;
    let mut text = format_ms(run.elapsed_ms);
    if let Some(rows) = run.rows {
        let _ = write!(text, " \u{B7} {} rows", super::workspace::thousands(rows));
    }
    Some((text, false))
}

/// `0.8 ms`, `42 ms`, `1.25 s`.
pub(crate) fn format_ms(ms: f64) -> String {
    if ms >= 1000.0 {
        format!("{:.2} s", ms / 1000.0)
    } else if ms >= 10.0 {
        format!("{ms:.0} ms")
    } else {
        format!("{ms:.1} ms")
    }
}

/// A statement on one line.
pub(crate) fn statement_line(statement: &str) -> String {
    statement.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The rows a run returned or changed.
pub(crate) fn row_count(output: &QueryOutput) -> Option<u64> {
    output.sets.first().map(|set| {
        if set.rows.is_empty() {
            set.affected.unwrap_or(0)
        } else {
            set.rows.len() as u64
        }
    })
}

/// How `script` ran: `ran`, the text sent last, with its time and rows when
/// it finished, and the last plan. `None` once the script no longer holds
/// what ran.
pub(crate) fn performance(
    script: &str,
    ran: &str,
    run: Option<(Duration, Option<u64>)>,
    plan: Option<&PlanRun>,
) -> Option<Performance> {
    let ran = ran.trim();
    if ran.is_empty() || !script.contains(ran) {
        return None;
    }
    let run = run.map(|(elapsed, rows)| RunSummary {
        statement: shorten(ran),
        elapsed_ms: elapsed.as_secs_f64() * 1000.0,
        rows,
    });
    let plan = plan.map(|run| summarize_plan(&run.sql, &run.plan));
    (run.is_some() || plan.is_some()).then_some(Performance { run, plan })
}

fn summarize_plan(sql: &str, plan: &crate::plan::Plan) -> PlanSummary {
    let mut steps = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut pending: Vec<&crate::plan::PlanNode> = plan.roots.iter().collect();
    while let Some(node) = pending.pop() {
        steps.push(node);
        for warning in &node.warnings {
            let label = warning.label().to_owned();
            if !warnings.contains(&label) {
                warnings.push(label);
            }
        }
        pending.extend(&node.children);
    }
    steps.sort_by(|a, b| b.weight().total_cmp(&a.weight()));
    let heaviest = steps
        .into_iter()
        .filter(|node| node.weight() > 0.0)
        .take(HEAVIEST)
        .map(|node| {
            let mut line = node.label.clone();
            if let Some(target) = &node.target {
                let _ = write!(line, " on {target}");
            }
            match (node.time_ms, node.cost) {
                (Some(ms), _) => {
                    let _ = write!(line, " \u{B7} {}", format_ms(ms));
                }
                (None, Some(cost)) => {
                    let _ = write!(line, " \u{B7} cost {cost:.0}");
                }
                (None, None) => {}
            }
            line
        })
        .collect();
    PlanSummary {
        statement: shorten(sql.trim()),
        planning_ms: plan.planning_ms,
        execution_ms: plan.execution_ms,
        heaviest,
        warnings,
    }
}

fn shorten(statement: &str) -> String {
    let mut short: String = statement.chars().take(STATEMENT_CHARS).collect();
    if statement.chars().count() > STATEMENT_CHARS {
        short.push('\u{2026}');
    }
    short
}

/// The day and the time of day a version was saved, in the local time
/// zone: (`Today`, `14:03:22`).
fn stamp(at: u64, now: &jiff::Zoned) -> (String, String) {
    let Ok(timestamp) = jiff::Timestamp::from_millisecond(i64::try_from(at).unwrap_or(i64::MAX))
    else {
        return (String::new(), String::new());
    };
    let time = timestamp.to_zoned(now.time_zone().clone());
    let (date, today) = (time.date(), now.date());
    let day = if date == today {
        "Today".to_owned()
    } else if today.yesterday().is_ok_and(|yesterday| yesterday == date) {
        "Yesterday".to_owned()
    } else if date.year() == today.year() {
        time.strftime("%b %-d").to_string()
    } else {
        time.strftime("%b %-d, %Y").to_string()
    };
    (day, time.strftime("%H:%M:%S").to_string())
}

/// The lines of `old` and `new` side by side: what only `old` has, what
/// only `new` has, and what both do.
fn line_diff<'a>(old: &'a str, new: &'a str) -> Vec<(Change, &'a str)> {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_mid, new_mid) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);

    let mut out: Vec<(Change, &'a str)> = old[..head]
        .iter()
        .map(|line| (Change::Same, *line))
        .collect();
    if old_mid.len().saturating_mul(new_mid.len()) > DIFF_CELLS {
        out.extend(old_mid.iter().map(|line| (Change::Removed, *line)));
        out.extend(new_mid.iter().map(|line| (Change::Added, *line)));
    } else {
        // `lcs[i][j]`: the longest run in common of `old_mid[i..]` and
        // `new_mid[j..]`.
        let width = new_mid.len() + 1;
        let mut lcs = vec![0u32; (old_mid.len() + 1) * width];
        for i in (0..old_mid.len()).rev() {
            for j in (0..new_mid.len()).rev() {
                lcs[i * width + j] = if old_mid[i] == new_mid[j] {
                    lcs[(i + 1) * width + j + 1] + 1
                } else {
                    lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < old_mid.len() && j < new_mid.len() {
            if old_mid[i] == new_mid[j] {
                out.push((Change::Same, old_mid[i]));
                i += 1;
                j += 1;
            } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
                out.push((Change::Removed, old_mid[i]));
                i += 1;
            } else {
                out.push((Change::Added, new_mid[j]));
                j += 1;
            }
        }
        out.extend(old_mid[i..].iter().map(|line| (Change::Removed, *line)));
        out.extend(new_mid[j..].iter().map(|line| (Change::Added, *line)));
    }
    out.extend(
        old[old.len() - tail..]
            .iter()
            .map(|line| (Change::Same, *line)),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marks(diff: &[(Change, &str)]) -> String {
        diff.iter()
            .map(|(change, line)| match change {
                Change::Same => format!(" {line}"),
                Change::Removed => format!("-{line}"),
                Change::Added => format!("+{line}"),
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    #[test]
    fn a_changed_line_is_removed_and_added() {
        let diff = line_diff("a\nb\nc", "a\nx\nc");
        assert_eq!(marks(&diff), " a|-b|+x| c");
    }

    #[test]
    fn lines_only_one_side_has_are_marked() {
        assert_eq!(marks(&line_diff("a\nb", "a")), " a|-b");
        assert_eq!(marks(&line_diff("a", "a\nb")), " a|+b");
        assert_eq!(marks(&line_diff("", "")), "");
    }

    #[test]
    fn a_line_moved_inside_the_middle_is_found() {
        let diff = line_diff("a\nb\nc\nd", "a\nc\nb\nd");
        assert!(diff.iter().any(|(change, _)| *change == Change::Removed));
        assert!(diff.iter().any(|(change, _)| *change == Change::Added));
        assert_eq!(diff.first().map(|(change, _)| *change), Some(Change::Same));
        assert_eq!(diff.last().map(|(change, _)| *change), Some(Change::Same));
    }
}
