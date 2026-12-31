//! An explain's plan drawn as a tree: each step with its cost, rows and
//! time, a bar for its share of the heaviest step, and what to look at.

use crate::compare::Delta;
use crate::plan::{Buffers, PlanNode};
use std::fmt::Write as _;

/// How an explain's result is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    /// Steps indented under their parents.
    #[default]
    Tree,
    /// Steps as bars as wide as their weight, callees above.
    Flame,
    /// Each step against the same step of the explain before.
    Compare,
    /// The rows the server returned.
    Rows,
}

impl View {
    /// The choices; comparing needs an earlier explain of the statement.
    pub fn options(compare: bool) -> Vec<(Self, &'static str)> {
        let mut options = vec![(Self::Tree, "Plan"), (Self::Flame, "Flame")];
        if compare {
            options.push((Self::Compare, "Compare"));
        }
        options.push((Self::Rows, "Rows"));
        options
    }
}

/// `cost 800 → 80 (-90%)`.
pub fn delta_text(name: &str, delta: Delta, unit: &str) -> Option<String> {
    let figure = |value: f64| {
        if value.abs() >= 100.0 {
            format!("{value:.0}{unit}")
        } else {
            format!("{value:.2}{unit}")
        }
    };
    match (delta.old, delta.new) {
        (Some(old), Some(new)) => {
            let change = delta.change().map_or(String::new(), |change| {
                format!(" ({:+.0}%)", change * 100.0)
            });
            Some(format!("{name} {} → {}{change}", figure(old), figure(new)))
        }
        (None, Some(new)) => Some(format!("{name} {}", figure(new))),
        (Some(old), None) => Some(format!("{name} was {}", figure(old))),
        (None, None) => None,
    }
}

/// What a step cost and did, as short phrases.
pub fn facts(step: &PlanNode) -> Vec<String> {
    let mut facts = Vec::new();
    if let Some(cost) = step.cost {
        facts.push(format!("cost {cost:.2}"));
    }
    match (step.est_rows, step.actual_rows) {
        (Some(est), Some(actual)) => facts.push(format!("rows {actual:.0} (est {est:.0})")),
        (Some(est), None) => facts.push(format!("rows est {est:.0}")),
        (None, Some(actual)) => facts.push(format!("rows {actual:.0}")),
        (None, None) => {}
    }
    if let Some(examined) = step.examined {
        facts.push(format!("examined {examined:.0}"));
    }
    if let Some(ms) = step.time_ms {
        facts.push(millis(ms));
    }
    if let Some(loops) = step.loops.filter(|loops| *loops > 1.0) {
        facts.push(format!("x{loops:.0} loops"));
    }
    if let Some(buffers) = &step.buffers {
        facts.push(pages(buffers));
    }
    facts
}

/// The pages a step touched, and how many came from the cache.
pub fn pages(buffers: &Buffers) -> String {
    let mut text = format!("pages hit {:.0} read {:.0}", buffers.hit, buffers.read);
    if let Some(ratio) = buffers.hit_ratio() {
        let _ = write!(text, " ({:.0}% cached)", ratio * 100.0);
    }
    if buffers.written > 0.0 {
        let _ = write!(text, " written {:.0}", buffers.written);
    }
    if buffers.temp_written > 0.0 || buffers.temp_read > 0.0 {
        let _ = write!(
            text,
            " temp {:.0}/{:.0}",
            buffers.temp_read, buffers.temp_written
        );
    }
    text
}

/// A time in milliseconds, in the unit that reads best.
pub fn millis(ms: f64) -> String {
    if ms >= 1000.0 {
        format!("{:.2} s", ms / 1000.0)
    } else {
        format!("{ms:.2} ms")
    }
}
