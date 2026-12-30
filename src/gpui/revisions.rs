//! The earlier versions of a saved script: a list of them, what changed
//! from each to the script as it is now, and a way to put one back in the
//! editor. The versions are `ui::revisions_flow`'s; the diff is the
//! library's.

use std::path::PathBuf;

use higanbana_gpui::components::{
    Badge, Button, Component, Dialog, DialogSize, DiffState, DiffView, SegmentedControl, TextArea,
    Variant,
};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use higanbana_gpui::{Theme, scroll};
use violet_storage::Performance;

use super::{Shell, error_toast};
use crate::ui::revisions_flow::{
    Version, View as Shown, first_changed, format_ms, second_line, statement_line, versions_of,
};
use crate::ui::script_flow::script_title;
use crate::ui::workspace::thousands;

const LIST_WIDTH: f32 = 250.0;
const DIFF: &str = "revisions-diff";
/// Unchanged lines kept around a change.
const CONTEXT: usize = 2;

/// The dialog, always in the shell; `open` says whether it shows.
pub struct RevisionsDialog {
    pub open: bool,
    path: PathBuf,
    name: String,
    pub(super) versions: Vec<Version>,
    pub(super) selected: usize,
    pub(super) shown: Shown,
    /// The script as it is now, which the versions are compared with.
    current: String,
    /// The selected version as `shown` has it.
    pub(super) diff: DiffState,
    /// The selected version's comment, as typed.
    pub(super) comment: RichTextState,
}

impl Default for RevisionsDialog {
    fn default() -> Self {
        Self {
            open: false,
            path: PathBuf::new(),
            name: String::new(),
            versions: Vec::new(),
            selected: 0,
            shown: Shown::Changes,
            current: String::new(),
            diff: DiffState::default(),
            comment: RichTextState::default(),
        }
    }
}

impl Shell {
    /// Opens the history of the script at `path`.
    pub(super) fn open_revisions(&mut self, path: PathBuf) {
        // The editor's text when it is open, else the file's.
        let current = self
            .tabs
            .iter()
            .find(|tab| tab.file.as_ref().is_some_and(|file| file.path == path))
            .map(|tab| tab.editor.text().to_owned())
            .or_else(|| violet_storage::scripts::read(&path).ok())
            .unwrap_or_default();
        let versions = match versions_of(&self.services.scripts, &path, &current) {
            Ok(versions) => versions,
            Err(error) => {
                self.toasts
                    .push(error_toast("Could not read the history", error.to_string()));
                return;
            }
        };
        let selected = first_changed(&versions);
        self.revisions = RevisionsDialog {
            open: true,
            name: script_title(&self.services.scripts, &path),
            path,
            comment: comment_of(&versions, selected),
            versions,
            selected,
            shown: Shown::Changes,
            current,
            diff: DiffState::default(),
        };
        self.compare_revision();
    }

    /// Builds the diff of the selected version, or its whole text.
    pub(super) fn compare_revision(&mut self) {
        let dialog = &mut self.revisions;
        let Some(version) = dialog.versions.get(dialog.selected) else {
            return;
        };
        let store = &self.services.scripts;
        let text = store
            .read_revision(&dialog.path, version.revision.id)
            .unwrap_or_default();
        dialog.diff = match dialog.shown {
            Shown::Changes => DiffState::new(&text, &dialog.current).context(CONTEXT),
            // Both sides the same, with no line folded away.
            Shown::Full => DiffState::new(&text, &text).context(text.lines().count()),
        };
    }

    pub(super) fn close_revisions(&mut self) {
        self.keep_comment();
        // What it held goes once closed: the texts may be large.
        self.revisions = RevisionsDialog::default();
    }

    pub(super) fn select_revision(&mut self, index: usize, cx: &mut EventCx) {
        self.keep_comment();
        let dialog = &mut self.revisions;
        dialog.selected = index;
        dialog.comment = comment_of(&dialog.versions, index);
        self.compare_revision();
        scroll_to_top(cx);
    }

    /// Writes the selected version's comment when it was changed.
    fn keep_comment(&mut self) {
        let dialog = &mut self.revisions;
        let Some(version) = dialog.versions.get_mut(dialog.selected) else {
            return;
        };
        let typed = dialog.comment.text().trim();
        if typed == version.note.comment {
            return;
        }
        version.note.comment = typed.to_owned();
        let store = &self.services.scripts;
        if let Err(error) =
            store.set_revision_note(&dialog.path, version.revision.id, &version.note)
        {
            self.toasts
                .push(error_toast("Could not save the comment", error.to_string()));
        }
    }

    /// Puts the selected version in the script's editor, opening it first;
    /// it stays unsaved until saved.
    pub(super) fn restore_revision(&mut self) {
        let dialog = &self.revisions;
        let Some(version) = dialog.versions.get(dialog.selected) else {
            return;
        };
        let path = dialog.path.clone();
        let text = self
            .services
            .scripts
            .read_revision(&path, version.revision.id);
        self.close_revisions();
        let text = match text {
            Ok(text) => text,
            Err(error) => {
                self.toasts.push(error_toast(
                    "Could not restore the version",
                    error.to_string(),
                ));
                return;
            }
        };
        self.open_script(path.clone());
        let Some(tab) = self.script_tab(&path).and_then(|id| self.tab_mut(id)) else {
            return;
        };
        // An edit like any other: undo brings the text back.
        let all = 0..tab.editor.text().len();
        tab.editor.replace_range(all, &text);
        self.focus_editor = true;
        self.toasts
            .push_success("Version restored. Save the script to keep it.");
    }

    pub(super) fn revisions_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let d = &self.revisions;
        let dialog = Dialog::new("revisions", d.open)
            .size(DialogSize::Xl)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.close_revisions();
                }
                cx.notify();
            });
        if !d.open {
            return dialog.render(cx);
        }
        let theme = cx.theme().clone();
        let count = d.versions.len();
        let dialog = dialog
            .title(format!("History · {}", d.name))
            .description(format!(
                "{count} saved version{}, the newest {} are kept",
                if count == 1 { "" } else { "s" },
                violet_storage::REVISIONS_KEPT
            ));
        let close = Button::new("revisions-close", "Close")
            .variant(Variant::Ghost)
            .on_click(|shell: &mut Self, _, cx| {
                shell.close_revisions();
                cx.notify();
            });
        let Some(version) = d.versions.get(d.selected) else {
            return dialog
                .child(
                    div()
                        .flex_col()
                        .items_center()
                        .gap(4.0)
                        .py(32.0)
                        .child(text("No earlier versions yet").font_bold())
                        .child(
                            text("Each time you save the script, a version is kept here.")
                                .text_color(theme.muted_foreground),
                        ),
                )
                .cancel(close)
                .render(cx);
        };
        // What the window leaves the diff once the rest of the dialog is in.
        let diff_height = (cx.viewport().height - 560.0).clamp(140.0, 320.0);
        let comment = TextArea::new("revision-comment", &d.comment, |shell: &mut Self| {
            &mut shell.revisions.comment
        })
        .placeholder("Comment on this version: what changed, why")
        .rows(2)
        .max_rows(3)
        .render(cx);
        let shown = SegmentedControl::by_value(
            "revision-view",
            &d.shown,
            [(Shown::Changes, "Changes"), (Shown::Full, "Full version")],
            |shell: &mut Self, shown, cx| {
                shell.revisions.shown = shown;
                shell.compare_revision();
                scroll_to_top(cx);
                cx.notify();
            },
        )
        .render(cx);
        let note = match d.shown {
            Shown::Changes => "Red: in this version. Green: in the script now.",
            Shown::Full => "This version, as it was saved.",
        };
        let code = DiffView::new(DIFF, &d.diff, |shell: &mut Self| &mut shell.revisions.diff)
            .show_identical(d.shown == Shown::Full)
            .toolbar(d.shown == Shown::Changes)
            .identical("Identical to the script now.")
            .empty("This version is empty.")
            .render(cx);
        let preview = div()
            .flex_1()
            .min_w(0.0)
            .flex_col()
            .gap(10.0)
            .child(comment)
            .child(performance_card(
                cx,
                &theme,
                version.note.performance.as_ref(),
            ))
            .child(
                div()
                    .gap(10.0)
                    .items_center()
                    .child(shown)
                    .child(text(note).text_color(theme.muted_foreground)),
            )
            .child(
                div()
                    .h(diff_height)
                    .flex_shrink_0()
                    .flex_col()
                    .rounded(theme.radius)
                    .border(1.0, theme.border)
                    .overflow_hidden()
                    .child(code),
            );
        let list = scroll("revisions-list")
            .w(LIST_WIDTH)
            .flex_shrink_0()
            .h(diff_height + 220.0)
            .child(self.revision_list(&theme));
        dialog
            .child(div().gap(16.0).items_start().child(list).child(preview))
            .child(
                text("Restoring puts the version in the editor. Nothing is saved until you save.")
                    .text_color(theme.muted_foreground),
            )
            .cancel(close)
            .primary(
                Button::new("revision-restore", "Restore this version")
                    .icon(icon("undo-2"))
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.restore_revision();
                        cx.notify();
                    }),
            )
            .render(cx)
    }

    /// The versions, newest first, by day.
    fn revision_list(&self, theme: &Theme) -> Element<Self> {
        let d = &self.revisions;
        let mut list = div().flex_col().gap(2.0);
        let mut day = "";
        for (index, version) in d.versions.iter().enumerate() {
            if version.day != day {
                day = &version.day;
                list = list.child(
                    div()
                        .px(8.0)
                        .pt(if index == 0 { 0.0 } else { 10.0 })
                        .pb(4.0)
                        .text_size(11.0)
                        .text_color(theme.muted_foreground)
                        .child(text(day.to_owned())),
                );
            }
            let mut line = div()
                .gap(7.0)
                .items_center()
                .child(text(version.time.clone()).font_bold())
                .child(
                    text(format!("#{}", d.versions.len() - index))
                        .text_size(11.0)
                        .text_color(theme.muted_foreground),
                )
                .child(div().flex_1());
            if version.added + version.removed == 0 {
                line = line.child(text("same").text_color(theme.muted_foreground));
            } else {
                line = line
                    .child(text(format!("+{}", version.added)).text_color(theme.success))
                    .child(
                        text(format!("\u{2212}{}", version.removed)).text_color(theme.destructive),
                    );
            }
            let hover = theme.list_hover;
            let mut row = div()
                .id(("revision", index))
                .flex_col()
                .gap(2.0)
                .px(8.0)
                .py(7.0)
                .rounded(theme.radius)
                .cursor_pointer()
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.select_revision(index, cx);
                    cx.notify();
                })
                .child(line);
            row = if index == d.selected {
                row.bg(theme.list_active)
            } else {
                row.hover(move |s| s.bg(hover))
            };
            if let Some((second, is_comment)) = second_line(&version.note) {
                let color = if is_comment {
                    theme.foreground
                } else {
                    theme.muted_foreground
                };
                row = row.child(text(second).text_size(11.5).text_color(color).line_clamp(1));
            }
            list = list.child(row);
        }
        list
    }
}

fn comment_of(versions: &[Version], index: usize) -> RichTextState {
    RichTextState::with_text(
        versions
            .get(index)
            .map_or("", |version| version.note.comment.as_str()),
    )
}

fn scroll_to_top(cx: &mut EventCx) {
    let diff = DiffView::<Shell>::scroll_id(DIFF);
    cx.scroll_to_xy(diff, higanbana_gpui::point(0.0, 0.0));
}

/// How the script ran when the version was saved.
fn performance_card(
    cx: &mut RenderCx<'_, Shell>,
    theme: &Theme,
    performance: Option<&Performance>,
) -> Element<Shell> {
    let muted = theme.muted_foreground;
    let mut card = div()
        .flex_col()
        .gap(4.0)
        .px(12.0)
        .py(9.0)
        .rounded(theme.radius)
        .border(1.0, theme.border)
        .child(
            div()
                .gap(6.0)
                .items_center()
                .child(icon("activity").size(14.0))
                .child(text("Performance when saved").font_bold()),
        );
    let Some(performance) = performance else {
        return card.child(
            text("Nothing was measured. Run the script before saving to keep its timing.")
                .text_color(muted),
        );
    };
    let code = |line: String| {
        text(line)
            .font_family(CODE_FONT)
            .text_size(11.5)
            .text_color(muted)
            .line_clamp(1)
    };
    if let Some(run) = &performance.run {
        let mut line = div()
            .gap(8.0)
            .items_center()
            .child(text("Run").text_color(muted))
            .child(text(format_ms(run.elapsed_ms)).font_bold());
        if let Some(rows) = run.rows {
            line = line.child(text(format!(
                "{} row{}",
                thousands(rows as usize),
                if rows == 1 { "" } else { "s" }
            )));
        }
        card = card.child(
            line.child(
                div()
                    .flex_1()
                    .min_w(0.0)
                    .child(code(statement_line(&run.statement))),
            ),
        );
    }
    if let Some(plan) = &performance.plan {
        let mut line = div()
            .gap(8.0)
            .items_center()
            .flex_wrap()
            .child(text("Plan").text_color(muted));
        for (label, value) in [
            ("planning", plan.planning_ms),
            ("execution", plan.execution_ms),
        ] {
            if let Some(ms) = value {
                line = line.child(text(format!("{label} {}", format_ms(ms))).font_bold());
            }
        }
        for warning in &plan.warnings {
            line = line.child(
                Badge::new(warning.clone())
                    .variant(Variant::Secondary)
                    .render(cx),
            );
        }
        card = card.child(line);
        for step in &plan.heaviest {
            card = card.child(code(step.clone()));
        }
    }
    card
}
