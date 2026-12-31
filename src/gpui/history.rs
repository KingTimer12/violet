//! The query history: every query run from an editor and every grid change
//! written, searchable, to run again or bring back into an editor.

use std::fmt::Write as _;
use std::time::{Duration, SystemTime};

use higanbana_gpui::code::CodeEditorState;
use higanbana_gpui::components::{
    Button, CodeEditor, Component, ComponentSize, Dialog, DialogSize, Input, SegmentedControl,
    Variant, VirtualList,
};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll;
use violet_core::ports::HistoryEntry;
use violet_core::{ConnectionId, DbError, Language, QueryOutput};

use super::motion::Moves;
use super::{Shell, error_toast, theme};
use crate::compare::RunStats;
use crate::ui::HISTORY_SIZE;
use crate::ui::history::when;
use crate::ui::workspace::{format_duration, thousands};

const ROW_HEIGHT: f32 = 52.0;

/// The dialog, always there; `open` says whether it shows.
#[derive(Default)]
pub struct HistoryDialog {
    pub open: bool,
    pub search: TextInputState,
    /// Only the active editor's connection.
    pub this_connection: bool,
    /// The picked entry, by its index in the history.
    pub selected: Option<usize>,
    confirm_clear: bool,
    /// The picked entry's text on show, and its index.
    pub(super) preview: CodeEditorState,
    previewed: Option<usize>,
}

/// A run that ended, to keep.
pub struct Ran<'a> {
    pub connection: Option<ConnectionId>,
    pub language: Language,
    pub sql: &'a str,
    pub elapsed: Duration,
    pub result: Result<&'a QueryOutput, &'a DbError>,
}

impl Shell {
    pub(super) fn load_history(&mut self) {
        match self.services.history.load() {
            Ok(entries) => self.history = entries,
            Err(error) => {
                self.toasts.push(error_toast(
                    "The query history could not be read",
                    error.to_string(),
                ));
            }
        }
    }

    /// Keeps a finished run, without the passwords it may carry.
    pub(super) fn record(&mut self, ran: &Ran<'_>) {
        let entry = HistoryEntry {
            at: SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |since| {
                    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
                }),
            connection: ran.connection,
            source: ran.connection.map(|id| self.name(id)).unwrap_or_default(),
            sql: crate::lang::redact_secrets(ran.language, ran.sql),
            elapsed_ms: u64::try_from(ran.elapsed.as_millis()).unwrap_or(u64::MAX),
            rows: ran.result.ok().map(|output| {
                output
                    .sets
                    .iter()
                    .map(|set| {
                        if set.has_rows() {
                            set.rows.len() as u64
                        } else {
                            set.affected.unwrap_or(0)
                        }
                    })
                    .sum()
            }),
            // A server may quote the statement back, password included.
            error: ran.result.err().map(|error| {
                if crate::lang::sets_secret(ran.language, ran.sql) {
                    "Failed (message hidden: the statement carries a password)".to_owned()
                } else {
                    error.message.clone()
                }
            }),
        };
        if let Err(error) = self.services.history.append(&entry) {
            log::warn!("history: {error}");
        }
        self.history.push(entry);
        if self.history.len() > HISTORY_SIZE {
            let excess = self.history.len() - HISTORY_SIZE;
            self.history.drain(..excess);
            self.history_dialog.selected = None;
        }
    }

    pub(super) fn open_history(&mut self) {
        self.history_dialog = HistoryDialog {
            open: true,
            ..HistoryDialog::default()
        };
        self.history_dialog.selected = self.history_shown().first().copied();
    }

    fn history_connection(&self) -> Option<ConnectionId> {
        self.tabs.get(self.active).and_then(|tab| tab.connection)
    }

    /// The entries the search leaves, newest first, by index.
    pub(super) fn history_shown(&self) -> Vec<usize> {
        let dialog = &self.history_dialog;
        let needle = dialog.search.text().trim().to_lowercase();
        let only = self.history_connection().filter(|_| dialog.this_connection);
        (0..self.history.len())
            .rev()
            .filter(|&index| {
                let entry = &self.history[index];
                only.is_none_or(|id| entry.connection == Some(id))
                    && (needle.is_empty()
                        || entry.sql.to_lowercase().contains(&needle)
                        || entry.source.to_lowercase().contains(&needle))
            })
            .collect()
    }

    /// Whether the active tab has an editor to insert into.
    fn has_editor(&self) -> bool {
        self.tabs
            .get(self.active)
            .is_some_and(super::Tab::is_editor)
    }

    /// Puts the picked query in the active editor, or in a new one.
    pub(super) fn use_history(&mut self, insert: bool) {
        let Some(entry) = self
            .history_dialog
            .selected
            .and_then(|index| self.history.get(index))
        else {
            return;
        };
        let (sql, connection) = (entry.sql.clone(), entry.connection);
        self.history_dialog = HistoryDialog::default();
        if insert && self.has_editor() {
            self.insert_sql(&sql);
            return;
        }
        // One of a connection deleted since opens on the active one.
        let connection = connection
            .filter(|id| self.profile(*id).is_some())
            .or_else(|| self.history_connection())
            .or(self.selected);
        self.open_tab(connection, &sql);
    }

    /// Puts the picked entry's text in the preview, and takes back the first
    /// click on "Clear history" once the keyboard or the mouse goes elsewhere.
    pub(super) fn follow_history(&mut self, cx: &RenderCx<'_, Self>) {
        self.history_dialog.confirm_clear &= cx.is_focused("history-clear");
        let picked = self.history_dialog.selected;
        if !self.history_dialog.open || picked == self.history_dialog.previewed {
            return;
        }
        self.history_dialog.previewed = picked;
        let Some(entry) = picked.and_then(|index| self.history.get(index)) else {
            return;
        };
        let language = (entry.connection).map_or(Language::Sql, |id| self.language(id));
        let text = CodeEditorState::with_text(entry.sql.as_str()).read_only(true);
        self.history_dialog.preview = super::lexers::apply(text, language);
    }

    fn clear_history(&mut self) {
        if !std::mem::take(&mut self.history_dialog.confirm_clear) {
            self.history_dialog.confirm_clear = true;
            return;
        }
        match self.services.history.clear() {
            Ok(()) => {
                self.history.clear();
                self.history_dialog.selected = None;
            }
            Err(error) => {
                self.toasts.push(error_toast(
                    "Could not clear the history",
                    error.to_string(),
                ));
            }
        }
    }

    /// Moves the pick by `by` rows of the list.
    fn step_history(&mut self, by: isize, cx: &mut EventCx) {
        let shown = self.history_shown();
        let at = self
            .history_dialog
            .selected
            .and_then(|picked| shown.iter().position(|index| *index == picked));
        let next = at
            .map_or(0, |at| at.saturating_add_signed(by))
            .min(shown.len().saturating_sub(1));
        self.history_dialog.selected = shown.get(next).copied();
        // A row of context above it.
        let above = next.saturating_sub(2) as f32;
        cx.scroll_to("history-list", above * ROW_HEIGHT);
    }

    pub(super) fn history_window(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let state = &self.history_dialog;
        let dialog = Dialog::new("history-dialog", state.open)
            .size(DialogSize::Lg)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.history_dialog = HistoryDialog::default();
                }
                cx.notify();
            });
        if !state.open {
            return dialog.render(cx);
        }
        let theme = cx.theme().clone();
        let shown = self.history_shown();
        let search = Input::new("history-search", &state.search, |shell: &mut Self| {
            &mut shell.history_dialog.search
        })
        .prefix("search")
        .placeholder("Search queries and connections")
        .on_change(|shell: &mut Self, _, cx| {
            shell.history_dialog.selected = shell.history_shown().first().copied();
            cx.notify();
        })
        .on_submit(|shell: &mut Self, _, cx| {
            shell.use_history(true);
            cx.notify();
        })
        .render(cx);
        let mut head = div()
            .gap(10.0)
            .items_center()
            .child(div().flex_1().child(search));
        // The arrows pick a query from anywhere in the dialog.
        let whole = div()
            .flex_col()
            .gap(12.0)
            .on_key_down(|shell: &mut Self, event, cx| {
                let by = match event.key {
                    higanbana_gpui::Key::Down => 1,
                    higanbana_gpui::Key::Up => -1,
                    _ => return,
                };
                shell.step_history(by, cx);
                cx.stop_propagation();
                cx.notify();
            });
        if self.history_connection().is_some() {
            head = head.child(
                SegmentedControl::new("history-scope", usize::from(state.this_connection))
                    .items(["All", "This connection"])
                    .on_change(|shell: &mut Self, index, cx| {
                        shell.history_dialog.this_connection = index == 1;
                        shell.history_dialog.selected = shell.history_shown().first().copied();
                        cx.notify();
                    })
                    .render(cx),
            );
        }
        let mut body = whole.child(head);
        let picked = state.selected.and_then(|index| self.history.get(index));
        if shown.is_empty() {
            body = body.child(
                div()
                    .h(160.0)
                    .items_center()
                    .justify_center()
                    .text_color(theme.muted_foreground)
                    .child(text(if self.history.is_empty() {
                        "Queries you run from an editor show up here."
                    } else {
                        "No query matches."
                    })),
            );
        } else {
            let now = jiff::Zoned::now();
            let list = VirtualList::uniform("history-list", shown.len(), ROW_HEIGHT)
                .render(cx, |at, cx| self.history_row(cx, shown[at], &now));
            body = body.child(div().h(ROW_HEIGHT * 5.0).flex_col().child(list));
        }
        if let Some(entry) = picked {
            body = body.child(preview(cx, state, &entry.sql));
            let stats = RunStats::of(&self.history, entry);
            if stats.times.len() > 1 {
                body = body.child(runs(&stats, &theme));
            }
        }
        let ready = picked.is_some();
        let mut buttons = div().gap(8.0).items_center().w_full();
        if !self.history.is_empty() {
            buttons = buttons.child(
                Button::new(
                    "history-clear",
                    if state.confirm_clear {
                        "Click again to clear"
                    } else {
                        "Clear history"
                    },
                )
                .variant(if state.confirm_clear {
                    Variant::Destructive
                } else {
                    Variant::Ghost
                })
                .size(ComponentSize::Sm)
                .icon(icon("trash-2"))
                .on_click(|shell: &mut Self, _, cx| {
                    shell.clear_history();
                    cx.notify();
                })
                .render(cx),
            );
        }
        let sql = picked.map(|entry| entry.sql.clone()).unwrap_or_default();
        let buttons = buttons
            .child(div().flex_1())
            .child(
                Button::new("history-copy", "Copy")
                    .variant(Variant::Ghost)
                    .icon(icon("copy"))
                    .disabled(!ready)
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.copy_text(&sql, cx);
                        cx.notify();
                    })
                    .render(cx),
            )
            .child(
                Button::new("history-insert", "Insert at cursor")
                    .variant(Variant::Secondary)
                    .icon(icon("file-code"))
                    .disabled(!ready || !self.has_editor())
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.use_history(true);
                        cx.notify();
                    })
                    .render(cx),
            )
            .child(
                Button::new("history-open", "Open in new editor")
                    .icon(icon("terminal"))
                    .disabled(!ready)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.use_history(false);
                        cx.notify();
                    })
                    .render(cx),
            );
        dialog
            .initial_focus("history-search")
            .title("Query history")
            .description(format!(
                "{} {}, kept on this machine only. Enter uses the one selected.",
                thousands(self.history.len()),
                if self.history.len() == 1 {
                    "query"
                } else {
                    "queries"
                }
            ))
            .child(scroll("history-body").max_h(620.0).child(body))
            .footer(buttons)
            .render(cx)
    }

    fn history_row(
        &self,
        cx: &mut RenderCx<'_, Self>,
        index: usize,
        now: &jiff::Zoned,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let Some(entry) = self.history.get(index) else {
            return div().h(ROW_HEIGHT);
        };
        let picked = self.history_dialog.selected == Some(index);
        let mut meta = format!(
            "{}  ·  {}  ·  {}",
            when(entry.at, now),
            entry.source,
            format_duration(Duration::from_millis(entry.elapsed_ms))
        );
        if let (None, Some(rows)) = (&entry.error, entry.rows) {
            let _ = write!(
                meta,
                "  ·  {} {}",
                thousands(rows),
                if rows == 1 { "row" } else { "rows" }
            );
        }
        // Only the start fits a line.
        let line: String = entry
            .sql
            .split_whitespace()
            .take(60)
            .collect::<Vec<_>>()
            .join(" ");
        let (state, hover) = (
            if entry.error.is_some() {
                theme.destructive
            } else {
                theme.success
            },
            theme.list_hover,
        );
        let row = div()
            .id(("history-row", index))
            .h(ROW_HEIGHT)
            .w_full()
            .px(12.0)
            .flex_col()
            .justify_center()
            .gap(3.0)
            .rounded(theme.radius)
            .cursor_pointer()
            .softly()
            .on_click(move |shell: &mut Self, _, cx| {
                shell.history_dialog.selected = Some(index);
                cx.notify();
            })
            .on_double_click(move |shell: &mut Self, _, cx| {
                shell.history_dialog.selected = Some(index);
                shell.use_history(true);
                cx.notify();
            })
            .child(
                text(line)
                    .font_family(CODE_FONT)
                    .text_size(12.5)
                    .text_color(if picked {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .line_clamp(1),
            )
            .child(
                div()
                    .gap(6.0)
                    .items_center()
                    .text_size(11.5)
                    .child(div().size(6.0).rounded_full().flex_shrink_0().bg(state))
                    .child(
                        text(meta)
                            .text_color(theme::dim(&theme))
                            .whitespace_nowrap(),
                    )
                    .children(entry.error.as_ref().map(|error| {
                        text(error.clone())
                            .text_color(theme.destructive)
                            .line_clamp(1)
                    })),
            );
        if picked {
            row.bg(theme.list_active)
        } else {
            row.hover(move |style| style.bg(hover))
        }
    }
}

/// The picked query, coloured and wrapped; it scrolls past a few lines.
fn preview(cx: &mut RenderCx<'_, Shell>, state: &HistoryDialog, sql: &str) -> Element<Shell> {
    const LINE: f32 = 18.0;
    // About what fits a line of the dialog.
    const COLUMNS: usize = 90;
    let lines: usize = (sql.lines().take(8))
        .map(|line| line.chars().count().div_ceil(COLUMNS).max(1))
        .sum();
    let syntax = super::theme::syntax(cx.theme());
    CodeEditor::new("history-sql", &state.preview, |shell: &mut Shell| {
        &mut shell.history_dialog.preview
    })
    .syntax(syntax)
    .font_size(12.0)
    .gutter(false)
    .wrap(true)
    .render(cx)
    .w_full()
    .h(lines.clamp(1, 7) as f32 * LINE + 18.0)
}

/// How the runs of the picked query went: their times, and how the last
/// compares with the one before.
fn runs(stats: &RunStats, theme: &higanbana_gpui::Theme) -> Element<Shell> {
    let mut line = format!(
        "{} runs · last {} ms · best {} ms · median {} ms · worst {} ms",
        stats.times.len(),
        stats.last().unwrap_or(0),
        stats.best().unwrap_or(0),
        stats.median().unwrap_or(0),
        stats.worst().unwrap_or(0)
    );
    if stats.failed > 0 {
        let _ = write!(line, " · {} failed", stats.failed);
    }
    let change = stats.change().map(|change| {
        let (color, word) = if change > 0.1 {
            (theme.warning, "slower")
        } else if change < -0.1 {
            (theme.success, "faster")
        } else {
            (theme::dim(theme), "about the same")
        };
        text(format!(
            "{:+.0}% vs the run before ({word})",
            change * 100.0
        ))
        .text_color(color)
    });
    // One bar per run, the latest twenty, as tall as their time.
    let shown = &stats.times[stats.times.len().saturating_sub(20)..];
    let top = shown.iter().max().copied().unwrap_or(1).max(1) as f32;
    let latest = shown.len().saturating_sub(1);
    let bars = shown.iter().enumerate().map(|(index, ms)| {
        div()
            .w(6.0)
            .h((24.0 * *ms as f32 / top).max(2.0))
            .rounded(2.0)
            // The run just picked out from the ones before it.
            .bg(theme.link.alpha(if index == latest { 1.0 } else { 0.4 }))
    });
    div()
        .flex_col()
        .gap(6.0)
        .child(
            div()
                .gap(8.0)
                .child(text(line).text_color(theme.muted_foreground))
                .children(change),
        )
        .child(div().h(24.0).gap(2.0).items_end().children(bars))
}
