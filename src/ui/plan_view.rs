//! An explain's plan drawn as a tree: each step with its cost, rows and
//! time, a bar for its share of the heaviest step, and what to look at.

use egui::{RichText, Sense, Stroke, Ui, Vec2};

use super::theme::{self, Palette};
use super::widgets;
use crate::compare::{Change, Delta};
use crate::plan::{Buffers, Plan, PlanNode};

const INDENT: f32 = 18.0;
const FLAME_ROW: f32 = 26.0;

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

/// Draws `plan` in the results pane.
pub fn show(ui: &mut Ui, tab: u64, plan: &Plan, previous: Option<&Plan>, view: View) {
    let palette = Palette::current(ui.ctx());
    let scale = plan.max_weight();
    egui::ScrollArea::both()
        .id_salt(("plan", tab))
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add_space(6.0);
            if plan.planning_ms.is_some() || plan.execution_ms.is_some() {
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    for (label, ms) in [
                        ("Planning", plan.planning_ms),
                        ("Execution", plan.execution_ms),
                    ] {
                        if let Some(ms) = ms {
                            ui.label(
                                RichText::new(format!("{label} {}", millis(ms)))
                                    .color(palette.secondary),
                            );
                        }
                    }
                });
                ui.add_space(4.0);
            }
            if let Some(buffers) = &plan.planning_buffers {
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(format!("Planning {}", pages(buffers)))
                            .color(palette.secondary),
                    );
                });
                ui.add_space(4.0);
            }
            if !plan.analyzed() {
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(
                            "Estimates only: Explain analyze adds actual rows and times.",
                        )
                        .color(palette.dim),
                    );
                });
                ui.add_space(4.0);
            }
            if view == View::Flame {
                flame(ui, &palette, plan);
            } else if let (View::Compare, Some(previous)) = (view, previous) {
                compare(ui, &palette, previous, plan);
            } else {
                for root in &plan.roots {
                    node(ui, &palette, root, 0, scale);
                }
            }
            ui.add_space(8.0);
        });
}

fn node(ui: &mut Ui, palette: &Palette, step: &PlanNode, depth: usize, scale: f64) {
    let share = if scale > 0.0 {
        (step.weight() / scale).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let flagged = !step.warnings.is_empty();
    let frame = egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(8, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(10.0 + INDENT * depth as f32);
                ui.vertical(|ui| {
                    ui.horizontal_wrapped(|ui| {
                        let color = if flagged {
                            palette.warning
                        } else {
                            palette.text
                        };
                        ui.label(
                            RichText::new(&step.label)
                                .font(theme::semibold(13.0))
                                .color(color),
                        );
                        if let Some(target) = &step.target {
                            ui.label(
                                RichText::new(target)
                                    .font(theme::mono(12.0))
                                    .color(palette.accent),
                            );
                        }
                        for warning in &step.warnings {
                            widgets::pill(
                                ui,
                                warning.label(),
                                palette.warning,
                                palette.warning.gamma_multiply(0.15),
                            )
                            .on_hover_text(warning.hint());
                        }
                    });
                    let facts = facts(step);
                    if !facts.is_empty() {
                        ui.label(RichText::new(facts.join("  ·  ")).color(palette.secondary));
                    }
                    for detail in &step.details {
                        ui.label(
                            RichText::new(detail)
                                .font(theme::mono(11.0))
                                .color(palette.dim),
                        );
                    }
                    // The step's share of the heaviest one.
                    let (bar, _) = ui.allocate_exact_size(Vec2::new(160.0, 4.0), Sense::hover());
                    ui.painter().rect_filled(bar, 2.0, palette.outline);
                    let mut filled = bar;
                    filled.set_width(bar.width() * share);
                    let fill = if flagged {
                        palette.warning
                    } else {
                        palette.accent
                    };
                    ui.painter().rect_filled(filled, 2.0, fill);
                });
            });
        });
    ui.painter().hline(
        frame.response.rect.x_range(),
        frame.response.rect.bottom(),
        Stroke::new(1.0, palette.outline.gamma_multiply(0.5)),
    );
    for child in &step.children {
        node(ui, palette, child, depth + 1, scale);
    }
}

/// Each step of `new` against the same step of `old`.
fn compare(ui: &mut Ui, palette: &Palette, old: &Plan, new: &Plan) {
    if let (Some(was), Some(now)) = (old.execution_ms, new.execution_ms) {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                RichText::new(format!("Execution {} → {}", millis(was), millis(now)))
                    .color(palette.secondary),
            );
        });
    }
    for line in crate::compare::plans(old, new) {
        let color = match line.change {
            Change::Added => palette.success,
            Change::Removed => palette.danger,
            Change::Replaced => palette.warning,
            Change::Same => palette.text,
        };
        ui.horizontal(|ui| {
            ui.add_space(10.0 + INDENT * line.depth as f32);
            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    let mark = match line.change {
                        Change::Added => "+ ",
                        Change::Removed => "− ",
                        Change::Replaced => "~ ",
                        Change::Same => "",
                    };
                    ui.label(
                        RichText::new(format!("{mark}{}", line.label))
                            .font(theme::semibold(13.0))
                            .color(color),
                    );
                    if let Some(target) = &line.target {
                        ui.label(
                            RichText::new(target)
                                .font(theme::mono(12.0))
                                .color(palette.accent),
                        );
                    }
                    if let Some(was) = &line.was {
                        ui.label(RichText::new(format!("was {was}")).color(palette.dim));
                    }
                });
                let mut facts = Vec::new();
                for (name, delta, unit) in [
                    ("cost", line.cost, ""),
                    ("rows", line.rows, ""),
                    ("time", line.time, " ms"),
                ] {
                    if let Some(text) = delta_text(name, delta, unit) {
                        facts.push(text);
                    }
                }
                if !facts.is_empty() {
                    ui.label(RichText::new(facts.join("  ·  ")).color(palette.secondary));
                }
            });
        });
        ui.add_space(4.0);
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

/// The plan as a flame graph: the root at the bottom, callees above, each
/// bar as wide as its weight. Hovering one tells what the step did.
fn flame(ui: &mut Ui, palette: &Palette, plan: &Plan) {
    let bars = plan.flame();
    let rows = bars.iter().map(|bar| bar.depth).max().map_or(0, |d| d + 1);
    let width = (ui.available_width() - 20.0).max(200.0);
    let height = FLAME_ROW * rows as f32;
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        let (area, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
        for bar in &bars {
            let Some(step) = plan.node(&bar.path) else {
                continue;
            };
            let top = area.bottom() - FLAME_ROW * (bar.depth + 1) as f32;
            let rect = egui::Rect::from_min_size(
                egui::pos2(area.left() + area.width() * bar.start, top),
                Vec2::new(area.width() * bar.width, FLAME_ROW),
            )
            .shrink(1.0);
            let flagged = !step.warnings.is_empty();
            let fill = if flagged {
                palette.warning
            } else {
                palette.accent
            };
            let response = ui.interact(rect, ui.id().with(&bar.path), Sense::hover());
            let fill = if response.hovered() {
                fill
            } else {
                fill.gamma_multiply(0.7)
            };
            ui.painter().rect_filled(rect, 3.0, fill);
            if rect.width() > 24.0 {
                let label = match &step.target {
                    Some(target) => format!("{} {target}", step.label),
                    None => step.label.clone(),
                };
                ui.painter()
                    .with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
                    .text(
                        rect.left_center() + Vec2::new(5.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        label,
                        theme::mono(11.0),
                        palette.on_accent,
                    );
            }
            response.on_hover_ui(|ui| {
                ui.label(RichText::new(&step.label).font(theme::semibold(13.0)));
                if let Some(target) = &step.target {
                    ui.label(RichText::new(target).font(theme::mono(12.0)));
                }
                for fact in facts(step) {
                    ui.label(fact);
                }
                for warning in &step.warnings {
                    ui.label(
                        RichText::new(format!("{}: {}", warning.label(), warning.hint()))
                            .color(palette.warning),
                    );
                }
            });
        }
    });
}

/// The pages a step touched, and how many came from the cache.
pub fn pages(buffers: &Buffers) -> String {
    let mut text = format!("pages hit {:.0} read {:.0}", buffers.hit, buffers.read);
    if let Some(ratio) = buffers.hit_ratio() {
        text.push_str(&format!(" ({:.0}% cached)", ratio * 100.0));
    }
    if buffers.written > 0.0 {
        text.push_str(&format!(" written {:.0}", buffers.written));
    }
    if buffers.temp_written > 0.0 || buffers.temp_read > 0.0 {
        text.push_str(&format!(
            " temp {:.0}/{:.0}",
            buffers.temp_read, buffers.temp_written
        ));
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
