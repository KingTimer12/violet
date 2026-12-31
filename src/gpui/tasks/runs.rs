//! The tasks running and done: their panel at the foot of the sidebar, and
//! the log of one.

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, Component, Dialog, IconButton, Progress, ProgressSize, RunTimer,
    Spinner, VirtualList,
};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use violet_core::TaskKind;

use super::super::motion::{self, Moves};
use super::super::{ComponentSize, Shell, Variant};
use super::TaskRun;
use crate::ui::tasks::{Severity, bytes, finished, reveal, severity, stopped};
use crate::ui::workspace::format_duration;

/// The height of a line of the log.
const LINE: f32 = 16.0;
const LOG: &str = "task-log-lines";

impl TaskRun {
    /// How it goes, or how it went.
    fn state(&self, cx: &mut RenderCx<'_, Shell>) -> Element<Shell> {
        let notice = |kind, title: String| Callout::<Shell>::new(kind, title);
        match &self.result {
            None => {
                let doing = match self.kind {
                    TaskKind::Backup => "Backing up…",
                    TaskKind::Restore => "Restoring…",
                };
                div()
                    .gap(8.0)
                    .items_center()
                    .child(Spinner::new("task-log-spinner").size(16.0).render(cx))
                    .child(text(doing).font_weight(500))
                    .child(
                        RunTimer::new(&self.timer)
                            .format(format_duration)
                            .render(cx),
                    )
                    .children(self.size.map(|size| text(format!("· {}", bytes(size)))))
            }
            Some(Ok(summary)) => {
                notice(CalloutKind::Success, finished(self.kind, summary)).render(cx)
            }
            Some(Err(failure)) if failure.stopped => {
                notice(CalloutKind::Warning, stopped(self.kind).to_owned()).render(cx)
            }
            Some(Err(failure)) => {
                notice(CalloutKind::Error, format!("{} failed", self.kind.label()))
                    .description(failure.message.clone())
                    .render(cx)
            }
        }
    }
}

impl Shell {
    pub(super) fn log_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let run = self
            .task_log
            .and_then(|id| self.runs.iter().find(|run| run.id == id));
        let dialog = Dialog::new("task-log", run.is_some())
            .width(760.0)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.task_log = None;
                }
                cx.notify();
            });
        let Some(run) = run else {
            return dialog.render(cx);
        };
        let id = run.id;
        let theme = cx.theme().clone();
        let lines: Element<Self> = if run.log.is_empty() {
            text(if run.running() {
                "Waiting for output…"
            } else {
                "Nothing printed."
            })
            .text_color(theme.muted_foreground)
        } else {
            // At the end, it stays there as lines come.
            if cx.scroll_offset(LOG) >= cx.scroll_max(LOG) - 0.5 {
                cx.scroll_to(LOG, f32::MAX);
            }
            VirtualList::uniform(LOG, run.log.len(), LINE).render(cx, |at, _| {
                let line = &run.log[at];
                let color = match severity(line) {
                    Severity::Error => theme.destructive,
                    Severity::Warning => theme.warning,
                    Severity::Plain => theme.muted_foreground,
                };
                text(line.clone()).text_color(color).whitespace_nowrap()
            })
        };
        let log = div()
            .h(330.0)
            .flex_col()
            .flex_shrink_0()
            .px(12.0)
            .py(9.0)
            .rounded(theme.radius)
            .border(1.0, theme.border)
            .bg(theme.muted)
            .overflow_hidden()
            .font_family(CODE_FONT)
            .text_size(11.5)
            .child(lines);
        let dialog = dialog
            .title(format!(
                "{} of {}",
                run.kind.label(),
                self.name(run.connection)
            ))
            .description(run.path.display().to_string())
            .child(run.state(cx))
            .child(log);
        let copy = self.act(
            cx,
            ("task-copy-log", "copy", "Copy the log"),
            run.log.is_empty(),
            move |shell, cx| {
                let run = shell.runs.iter().find(|run| run.id == id);
                let lines: Vec<&str> = run
                    .into_iter()
                    .flat_map(|run| run.log.iter().map(String::as_str))
                    .collect();
                shell.copy_text(&lines.join("\n"), cx);
            },
        );
        let close = Button::new(
            "task-log-close",
            if run.running() { "Close" } else { "Done" },
        )
        .variant(if run.running() {
            Variant::Ghost
        } else {
            Variant::Default
        })
        .on_click(|shell: &mut Self, _, cx| {
            shell.task_log = None;
            cx.notify();
        })
        .render(cx);
        let mut footer = div().gap(8.0);
        if run.running() {
            let stop = Button::new("task-log-stop", "Stop")
                .variant(Variant::Destructive)
                .icon(icon("stop"))
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.services.backend.cancel_task(id);
                    cx.notify();
                })
                .render(cx);
            footer = footer.child(close).child(stop);
        } else {
            if run.kind == TaskKind::Backup && matches!(run.result, Some(Ok(_))) {
                let path = run.path.clone();
                footer = footer.child(
                    Button::new("task-log-reveal", "Show in folder")
                        .variant(Variant::Secondary)
                        .icon(icon("folder-open"))
                        .on_click(move |_: &mut Self, _, _| reveal(&path))
                        .render(cx),
                );
            }
            footer = footer
                .child(
                    Button::new("task-again", "Run again")
                        .variant(Variant::Secondary)
                        .icon(icon("refresh-cw"))
                        .on_click(move |shell: &mut Self, _, cx| {
                            shell.run_task_again(id);
                            cx.notify();
                        })
                        .render(cx),
                )
                .child(close);
        }
        dialog.footer_start(copy).footer(footer).render(cx)
    }

    /// The running and finished tasks, at the foot of the sidebar.
    pub(in crate::gpui) fn task_panel(&self, cx: &mut RenderCx<'_, Self>) -> Option<Element<Self>> {
        if self.runs.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let mut rows = div().flex_col().gap(6.0).px(6.0).pb(8.0);
        for (index, run) in self.runs.iter().enumerate() {
            let id = run.id;
            let name = format!("{} of {}", run.kind.label(), self.name(run.connection));
            let action = if run.running() {
                IconButton::new(("task-stop", index), "stop")
                    .size(ComponentSize::Sm)
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.services.backend.cancel_task(id);
                        cx.stop_propagation();
                        cx.notify();
                    })
                    .render(cx)
            } else {
                IconButton::new(("task-dismiss", index), "x")
                    .size(ComponentSize::Sm)
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.runs.retain(|run| run.id != id);
                        cx.stop_propagation();
                        cx.notify();
                    })
                    .render(cx)
            };
            let note = |label: String, color| {
                text(label)
                    .text_size(11.0)
                    .text_color(color)
                    .whitespace_nowrap()
            };
            let (timing, reason) = match &run.result {
                None => {
                    let timer = RunTimer::new(&run.timer)
                        .format(format_duration)
                        .size(11.0)
                        .render(cx);
                    let size = run
                        .size
                        .map(|size| note(format!("· {}", bytes(size)), theme.muted_foreground));
                    (div().gap(4.0).child(timer).children(size), None)
                }
                Some(Ok(summary)) => {
                    let done = format!("Done in {}", format_duration(summary.elapsed));
                    (note(done, theme.success), None)
                }
                Some(Err(failure)) if failure.stopped => {
                    (note("Stopped".to_owned(), theme.muted_foreground), None)
                }
                Some(Err(failure)) => (
                    note("Failed".to_owned(), theme.destructive),
                    Some(
                        text(failure.message.clone())
                            .text_size(11.0)
                            .text_color(theme.destructive)
                            .line_clamp(2),
                    ),
                ),
            };
            let glyph = match run.kind {
                TaskKind::Backup => "archive",
                TaskKind::Restore => "archive-restore",
            };
            let mut row = div()
                .id(("task-row", index))
                .flex_col()
                .gap(4.0)
                .p(8.0)
                .rounded(theme.radius)
                .border(1.0, theme.border)
                .bg(theme.card)
                .cursor_pointer()
                .enter(higanbana_gpui::Enter::from(0.0, 8.0), motion::REVEAL)
                .hover({
                    let over = theme.list_hover;
                    move |style| style.bg(over)
                })
                .softly()
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.task_log = Some(id);
                    cx.notify();
                })
                .child(
                    div()
                        .gap(6.0)
                        .items_center()
                        .child(icon(glyph).size(14.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(0.0)
                                .child(text(name).whitespace_nowrap()),
                        )
                        .child(timing)
                        .child(action),
                )
                .children(reason);
            if run.running() {
                row = row.child(
                    Progress::new(("task-progress", index))
                        .indeterminate()
                        .size(ProgressSize::XSmall)
                        .render(cx),
                );
            }
            rows = rows.child(row);
        }
        Some(
            div()
                .flex_col()
                .flex_shrink_0()
                .child(div().h(1.0).bg(theme.sidebar_border))
                .child(
                    div()
                        .h(32.0)
                        .px(12.0)
                        .items_center()
                        .child(text("Tasks").font_bold().text_color(theme.foreground)),
                )
                .child(rows),
        )
    }
}
