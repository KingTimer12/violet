//! An explain's plan in the results pane: as a tree of steps, as a flame
//! graph, or against the explain before.
//!
//! Drawn here rather than with higanbana-gpui's `TreeTable`, whose headings
//! are fixed in Portuguese and which has no room for a step's conditions and
//! warnings, nor for plans with several roots.

use higanbana_gpui::components::{Component, SegmentedControl};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use higanbana_gpui::{pct, scroll_xy};

use super::{Shell, Tab, theme};
use crate::compare::Change;
use crate::plan::{Plan, PlanNode};
use crate::ui::plan_view::{View, delta_text, facts, millis, pages};

const INDENT: f32 = 18.0;
const BAR: f32 = 160.0;
const FLAME_ROW: f32 = 26.0;

/// Which view of the plan shows, over the pane.
pub fn header(cx: &mut RenderCx<'_, Shell>, tab: &Tab) -> Element<Shell> {
    let options = View::options(tab.previous_plan().is_some());
    let selected = options
        .iter()
        .position(|(view, _)| *view == tab.plan_view)
        .unwrap_or(0);
    let views: Vec<View> = options.iter().map(|(view, _)| *view).collect();
    let id = tab.id;
    let control = SegmentedControl::new("plan-view", selected)
        .items(options.into_iter().map(|(_, label)| label))
        .on_change(move |shell: &mut Shell, index, cx| {
            if let Some(tab) = shell.tabs.iter_mut().find(|tab| tab.id == id)
                && let Some(view) = views.get(index)
            {
                tab.plan_view = *view;
                tab.flame_hover = None;
            }
            cx.notify();
        })
        .render(cx);
    div()
        .px(10.0)
        .py(6.0)
        .flex_shrink_0()
        .items_center()
        .child(control)
}

/// The plan itself, in every view but the rows'.
pub fn body(cx: &RenderCx<'_, Shell>, tab: &Tab, plan: &Plan) -> Element<Shell> {
    let theme = cx.theme();
    let mut content = div()
        .flex_col()
        .gap(if tab.plan_view == View::Tree {
            0.0
        } else {
            2.0
        })
        .px(10.0)
        .pb(10.0)
        .min_w(pct(100.0));
    let mut times = Vec::new();
    if let Some(ms) = plan.planning_ms {
        times.push(format!("Planning {}", millis(ms)));
    }
    if let Some(ms) = plan.execution_ms {
        times.push(format!("Execution {}", millis(ms)));
    }
    if let Some(buffers) = &plan.planning_buffers {
        times.push(format!("Planning {}", pages(buffers)));
    }
    if !times.is_empty() {
        content = content.child(line(times.join("  ·  "), theme.muted_foreground));
    }
    if !plan.analyzed() {
        content = content.child(line(
            "Estimates only: Explain analyze adds actual rows and times.".to_owned(),
            theme.muted_foreground,
        ));
    }
    match (tab.plan_view, tab.previous_plan()) {
        (View::Flame, _) => return flame(theme, tab, plan, content),
        (View::Compare, Some(previous)) => content = compare(theme, previous, plan, content),
        _ => {
            let scale = plan.max_weight();
            for root in &plan.roots {
                content = step(theme, root, 0, scale, content);
            }
        }
    }
    scroll_xy(("plan", tab.id as usize))
        .flex_1()
        .min_h(0.0)
        .child(content)
}

fn line(label: String, color: Color) -> Element<Shell> {
    text(label)
        .text_size(13.0)
        .text_color(color)
        .whitespace_nowrap()
}

fn mono(label: String, size: f32, color: Color) -> Element<Shell> {
    line(label, color).text_size(size).font_family(CODE_FONT)
}

/// One step and the ones under it, added to `into`.
fn step(
    theme: &Theme,
    node: &PlanNode,
    depth: usize,
    scale: f64,
    mut into: Element<Shell>,
) -> Element<Shell> {
    let share = if scale > 0.0 {
        (node.weight() / scale).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let flagged = !node.warnings.is_empty();
    let mut title = div().gap(8.0).items_center().child(
        text(node.label.clone())
            .font_weight(600)
            .text_size(13.0)
            .whitespace_nowrap()
            .text_color(if flagged {
                theme.warning
            } else {
                theme.foreground
            }),
    );
    if let Some(target) = &node.target {
        title = title.child(mono(target.clone(), 12.0, theme.link));
    }
    for warning in &node.warnings {
        title = title
            .child(
                div()
                    .px(6.0)
                    .rounded(8.0)
                    .bg(theme.warning.alpha(0.15))
                    .child(line(warning.label().to_owned(), theme.warning)),
            )
            .child(line(warning.hint().to_owned(), theme.muted_foreground));
    }
    let mut body = div().flex_col().gap(2.0).child(title);
    let figures = facts(node);
    if !figures.is_empty() {
        body = body.child(line(figures.join("  ·  "), theme.muted_foreground));
    }
    for detail in &node.details {
        body = body.child(mono(detail.clone(), 11.0, theme::dim(theme)));
    }
    // The step's share of the heaviest one.
    body = body.child(
        div()
            .mt(2.0)
            .w(BAR)
            .h(5.0)
            .rounded(2.5)
            .bg(theme.secondary)
            .child(div().w(BAR * share).h(5.0).rounded(2.5).bg(if flagged {
                theme.warning
            } else {
                theme.link.lerp(theme.primary, share)
            })),
    );
    into = into.child(
        div()
            .pl(18.0 + INDENT * depth as f32)
            .pr(8.0)
            .py(5.0)
            .flex_shrink_0()
            .child(body),
    );
    into = into.child(div().h(1.0).flex_shrink_0().bg(theme.border.alpha(0.5)));
    for child in &node.children {
        into = step(theme, child, depth + 1, scale, into);
    }
    into
}

/// Each step of `new` against the same step of `old`.
fn compare(theme: &Theme, old: &Plan, new: &Plan, mut into: Element<Shell>) -> Element<Shell> {
    if let (Some(was), Some(now)) = (old.execution_ms, new.execution_ms) {
        into = into.child(line(
            format!("Execution {} → {}", millis(was), millis(now)),
            theme.muted_foreground,
        ));
    }
    for change in crate::compare::plans(old, new) {
        let (mark, color) = match change.change {
            Change::Added => ("+ ", theme.success),
            Change::Removed => ("− ", theme.destructive),
            Change::Replaced => ("~ ", theme.warning),
            Change::Same => ("", theme.foreground),
        };
        let mut title = div().gap(6.0).items_center().child(
            text(format!("{mark}{}", change.label))
                .font_bold()
                .whitespace_nowrap()
                .text_color(color),
        );
        if let Some(target) = &change.target {
            title = title.child(line(target.clone(), theme.link));
        }
        if let Some(was) = &change.was {
            title = title.child(line(format!("was {was}"), theme.muted_foreground));
        }
        let figures: Vec<String> = [
            ("cost", change.cost, ""),
            ("rows", change.rows, ""),
            ("time", change.time, " ms"),
        ]
        .into_iter()
        .filter_map(|(name, delta, unit)| delta_text(name, delta, unit))
        .collect();
        let mut body = div().flex_col().gap(2.0).child(title);
        if !figures.is_empty() {
            body = body.child(line(figures.join("  ·  "), theme.muted_foreground));
        }
        into = into.child(
            div()
                .pl(INDENT * change.depth as f32)
                .py(4.0)
                .flex_shrink_0()
                .child(body),
        );
    }
    into
}

/// The root at the bottom, callees above, each bar as wide as its weight.
/// The step under the mouse is described below the graph.
fn flame(theme: &Theme, tab: &Tab, plan: &Plan, notes: Element<Shell>) -> Element<Shell> {
    let bars = plan.flame();
    let rows = bars.iter().map(|bar| bar.depth + 1).max().unwrap_or(0);
    let mut graph = div()
        .relative()
        .w_full()
        .h(FLAME_ROW * rows as f32)
        .flex_shrink_0();
    let id = tab.id;
    for (index, bar) in bars.iter().enumerate() {
        let Some(node) = plan.node(&bar.path) else {
            continue;
        };
        let hovered = tab.flame_hover.as_ref() == Some(&bar.path);
        let fill = if node.warnings.is_empty() {
            theme.primary
        } else {
            theme.warning
        };
        let label = match &node.target {
            Some(target) => format!("{} {target}", node.label),
            None => node.label.clone(),
        };
        let path = bar.path.clone();
        graph = graph.child(
            div()
                .id(("flame-bar", index))
                .absolute()
                .left(pct(bar.start * 100.0))
                .top(FLAME_ROW * (rows - 1 - bar.depth) as f32)
                .w(pct(bar.width * 100.0))
                .h(FLAME_ROW - 2.0)
                .px(5.0)
                .items_center()
                .overflow_hidden()
                .rounded(3.0)
                .border(1.0, theme.background)
                .bg(if hovered { fill } else { fill.alpha(0.7) })
                .on_hover(move |shell: &mut Shell, over, cx| {
                    if let Some(tab) = shell.tabs.iter_mut().find(|tab| tab.id == id) {
                        if over {
                            tab.flame_hover = Some(path.clone());
                        } else if tab.flame_hover.as_ref() == Some(&path) {
                            tab.flame_hover = None;
                        }
                    }
                    cx.notify();
                })
                .child(
                    text(label)
                        .text_size(11.0)
                        .whitespace_nowrap()
                        .text_color(theme.primary_foreground),
                ),
        );
    }
    let mut about = div().flex_col().gap(2.0).pt(8.0).flex_shrink_0();
    match tab.flame_hover.as_ref().and_then(|path| plan.node(path)) {
        Some(node) => {
            about = about.child(text(node.label.clone()).font_bold());
            if let Some(target) = &node.target {
                about = about.child(line(target.clone(), theme.link));
            }
            about = about.child(line(facts(node).join("  ·  "), theme.muted_foreground));
            for warning in &node.warnings {
                about = about.child(line(
                    format!("{}: {}", warning.label(), warning.hint()),
                    theme.warning,
                ));
            }
        }
        None => {
            about = about.child(line(
                "Point at a step to see what it did.".to_owned(),
                theme.muted_foreground,
            ));
        }
    }
    scroll(("flame", tab.id as usize))
        .flex_1()
        .min_h(0.0)
        .child(notes.child(graph).child(about))
}

#[cfg(test)]
mod tests {
    use super::*;
    use higanbana_gpui::anim::Animator;
    use higanbana_gpui::{BackendKind, Stats};
    use violet_core::{ColumnMeta, ResultSet, Rows};

    fn answer(cost: f64) -> ResultSet {
        let json = format!(
            r#"[{{"Plan": {{"Node Type": "Hash Join", "Total Cost": {cost}, "Plan Rows": 10,
                "Plans": [{{"Node Type": "Seq Scan", "Relation Name": "orders",
                            "Total Cost": 5.0, "Plan Rows": 10}}]}}}}]"#
        );
        let mut rows = Rows::new(1);
        rows.push([Some(json.as_str())]);
        ResultSet {
            columns: vec![ColumnMeta {
                name: "QUERY PLAN".into(),
                type_name: None,
                numeric: false,
            }],
            rows,
            ..ResultSet::default()
        }
    }

    fn explained(tab: &mut Tab, sql: &str, cost: f64) {
        tab.sent = sql.to_owned();
        tab.keep_plan(&[answer(cost)]);
    }

    #[test]
    fn a_plan_compares_only_with_the_same_statement() {
        let mut tab = Tab::new(1, "t".into(), None, "");
        explained(&mut tab, "EXPLAIN (FORMAT JSON) SELECT 1", 20.0);
        assert!(tab.plan.is_some() && tab.previous_plan().is_none());
        explained(&mut tab, "EXPLAIN (FORMAT JSON) SELECT 1", 10.0);
        assert!(tab.previous_plan().is_some());
        tab.plan_view = View::Compare;
        explained(&mut tab, "EXPLAIN (FORMAT JSON) SELECT 2", 10.0);
        assert_eq!(tab.plan_view, View::Tree);
    }

    #[test]
    fn a_plain_query_shows_no_plan() {
        let mut tab = Tab::new(1, "t".into(), None, "");
        explained(&mut tab, "EXPLAIN (FORMAT JSON) SELECT 1", 20.0);
        explained(&mut tab, "SELECT 1", 20.0);
        assert!(tab.plan.is_none());
    }

    #[test]
    fn every_view_renders() {
        let mut tab = Tab::new(1, "t".into(), None, "");
        explained(&mut tab, "EXPLAIN (FORMAT JSON) SELECT 1", 20.0);
        explained(&mut tab, "EXPLAIN (FORMAT JSON) SELECT 1", 10.0);
        tab.flame_hover = Some(vec![0]);
        let theme = Theme::dark();
        let mut animator = Animator::default();
        let mut cx = RenderCx::<Shell>::new(
            &theme,
            BackendKind::Auto,
            &[],
            Stats::default(),
            &mut animator,
        );
        let plan = tab.plan.clone().expect("a plan");
        for view in [View::Tree, View::Flame, View::Compare] {
            tab.plan_view = view;
            let _ = header(&mut cx, &tab);
            let _ = body(&cx, &tab, &plan);
        }
    }
}
