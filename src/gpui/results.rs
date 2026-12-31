//! The results pane: the bar over the rows, the rows, and the bar that
//! reads more of them; and the whole area of a data tab.

use std::time::Duration;

use higanbana_gpui::components::{
    Button, Component, ComponentSize, ContextMenu, DropdownMenu, GridTarget, IconButton, Input,
    Kbd, MenuItem, SegmentedControl, Select, Selection, SortDir, Spinner, Tooltip, Variant,
};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use higanbana_gpui::{Enter, Theme, scroll};
use violet_app::CachePolicy;
use violet_core::{DbError, ErrorKind};

use super::ai::selectable;
use super::motion::{self, Moves};
use super::{Outcome, Shell, Tab, message, plan, theme};
use crate::export::Format;
use crate::ui::cells::Look;
use crate::ui::chrome::AUTO_REFRESH;
use crate::ui::edit_flow::Editing;
use crate::ui::plan_view::View as PlanView;
use crate::ui::results::{FETCH_SIZES, format_age};
use crate::ui::workspace::{Count, DataView, Paging, format_duration, thousands};

/// `Delete row`, `Delete 3 rows`.
fn of_rows(verb: &str, count: usize) -> String {
    match count {
        0 | 1 => format!("{verb} row"),
        count => format!("{verb} {} rows", thousands(count)),
    }
}

/// What the pane shows before the first run: what it is for, and the keys.
fn no_results(cx: &mut RenderCx<'_, Shell>) -> Element<Shell> {
    use crate::ui::shortcuts::Command;
    let theme = cx.theme().clone();
    let mut keys = div().flex_col().gap(8.0).pt(6.0);
    for (label, command) in [
        ("Run the statement under the cursor", Command::RunStatement),
        ("Run the whole script", Command::RunScript),
        ("See how the server would run it", Command::Explain),
    ] {
        let Some(stroke) = super::keys::keystroke(command) else {
            continue;
        };
        keys = keys.child(
            div()
                .w(340.0)
                .items_center()
                .justify_between()
                .child(text(label).text_color(theme.muted_foreground))
                .child(Kbd::keystroke(&stroke).render(cx)),
        );
    }
    div()
        .size_full()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(10.0)
        .child(
            div()
                .size(44.0)
                .items_center()
                .justify_center()
                .rounded(theme.radius_lg)
                .bg(theme.link.alpha(0.12))
                .text_color(theme.link)
                .child(icon("rows").size(20.0)),
        )
        .child(text("Results show here").text_size(15.0).font_weight(600))
        .child(keys)
        .rise("no-results", 0)
}

/// Rows yet to come, fainter the further down.
fn waiting_rows(theme: &Theme) -> Element<Shell> {
    const WIDTHS: [f32; 5] = [44.0, 150.0, 90.0, 210.0, 120.0];
    let rows = (0..14).map(|row| {
        let faint = 1.0 - row as f32 / 14.0;
        let cells = WIDTHS.iter().enumerate().map(|(column, width)| {
            // Not one long column of equal bars.
            let share = 0.55 + 0.45 * ((row * 7 + column * 5) % 10) as f32 / 10.0;
            div().w(*width).flex_shrink_0().child(
                div()
                    .w(width * share)
                    .h(9.0)
                    .rounded(4.5)
                    .bg(theme.skeleton),
            )
        });
        div()
            .h(28.0)
            .px(14.0)
            .gap(28.0)
            .items_center()
            .flex_shrink_0()
            .opacity(faint)
            .children(cells)
    });
    div()
        .absolute()
        .inset(0.0)
        .pt(8.0)
        .flex_col()
        .children(rows)
}

/// A small rounded label.
fn pill(label: impl Into<String>, color: Color) -> Element<Shell> {
    div()
        .px(8.0)
        .py(2.0)
        .rounded(999.0)
        .flex_shrink_0()
        .bg(color.alpha(0.15))
        .child(
            text(label.into())
                .text_size(11.5)
                .text_color(color)
                .whitespace_nowrap(),
        )
}

impl Shell {
    /// `button` with its name shown when the mouse rests on it.
    pub(super) fn tipped(
        &self,
        button: IconButton<Self>,
        key: &'static str,
        label: impl Into<String>,
    ) -> IconButton<Self> {
        self.tipped_at(button, (key, 0), label)
    }

    /// `tipped` for one of a row of buttons alike.
    pub(super) fn tipped_at(
        &self,
        button: IconButton<Self>,
        key: (&'static str, usize),
        label: impl Into<String>,
    ) -> IconButton<Self> {
        let state = self.tips.get(&key).copied().unwrap_or_default();
        button.tooltip(
            &state,
            move |shell: &mut Self| shell.tips.entry(key).or_default(),
            label.into(),
        )
    }

    /// `element` with `label` shown when the mouse rests on it; `key` names
    /// the tip in the window.
    pub(super) fn tip(
        &self,
        cx: &mut RenderCx<'_, Self>,
        key: &'static str,
        label: impl Into<String>,
        element: Element<Self>,
    ) -> Element<Self> {
        let state = self.tips.get(&(key, 0)).copied().unwrap_or_default();
        Tooltip::new(
            key,
            &state,
            move |shell: &mut Self| shell.tips.entry((key, 0)).or_default(),
            element,
            label.into(),
        )
        .side(Side::Bottom)
        .render(cx)
    }

    /// A small button with only an icon that acts on tab `tab`.
    pub(super) fn act(
        &self,
        cx: &mut RenderCx<'_, Self>,
        (key, icon, label): (&'static str, &'static str, impl Into<String>),
        disabled: bool,
        act: impl Fn(&mut Self, &mut EventCx) + 'static,
    ) -> Element<Self> {
        let button = IconButton::new(key, icon)
            .size(ComponentSize::Sm)
            .disabled(disabled)
            .on_click(move |shell: &mut Self, _, cx| {
                act(shell, cx);
                cx.notify();
            });
        self.tipped(button, key, label).render(cx)
    }

    pub(super) fn results(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Element<Self> {
        let theme = cx.theme().clone();
        let id = tab.id;
        let body: Element<Self> = match &tab.outcome {
            _ if tab.running.is_some() && !tab.reading.append => self.running(cx, tab),
            None if tab.reading.view.is_some() => message("Not read yet.", theme.muted_foreground),
            None => no_results(cx),
            Some(Outcome::Done(said)) => div()
                .size_full()
                .flex_col()
                .child(self.results_bar(cx, tab))
                .child(
                    div()
                        .p(16.0)
                        .gap(10.0)
                        .items_center()
                        .child(icon("circle-check").size(18.0).text_color(theme.success))
                        .child(text(said.clone()))
                        .rise(("done", tab.runs), 0),
                ),
            Some(Outcome::Failed(error)) => self.error_card(cx, tab, error),
            Some(Outcome::Rows(grid)) => {
                let bar = self.results_bar(cx, tab);
                let explained = tab.plan.as_ref().map(|_| plan::header(cx, tab));
                let content = div().size_full().flex_col().child(bar).children(explained);
                match tab
                    .plan
                    .as_ref()
                    .filter(|_| tab.plan_view != PlanView::Rows)
                {
                    Some(shown) => content.child(plan::body(cx, tab, shown)),
                    None => content
                        .child(
                            div()
                                .flex_1()
                                .min_h(0.0)
                                .child(tab.render_grid(grid, self.reference_panel(cx, id), cx))
                                .appear(("rows-in", tab.runs)),
                        )
                        .children(
                            tab.reading
                                .paging
                                .as_ref()
                                .map(|paging| self.paging_bar(cx, tab, paging)),
                        ),
                }
            }
        };
        let menu = ContextMenu::new("grid-menu", &self.grid_menu, |shell: &mut Self| {
            &mut shell.grid_menu
        })
        .items(self.grid_menu_items())
        .render(cx);
        div()
            .size_full()
            .flex_col()
            .bg(theme.background)
            .child(body)
            .child(menu)
            .child(self.reference_menu(cx))
    }

    /// How long the run has taken, and a way to stop it.
    fn running(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Element<Self> {
        let id = tab.id;
        let elapsed = tab
            .reading
            .started
            .map_or(Duration::ZERO, |at| at.elapsed());
        cx.request_redraw_in(Duration::from_millis(100));
        let cancelling = tab.cancelling.is_some() && tab.cancelling == tab.running;
        let theme = cx.theme().clone();
        let card = div()
            .flex_col()
            .items_center()
            .gap(12.0)
            .px(28.0)
            .py(18.0)
            .rounded(theme.radius_lg)
            .border(1.0, theme.border)
            .bg(theme.popover)
            .shadow(
                Color::BLACK.alpha(if theme.dark { 0.40 } else { 0.10 }),
                20.0,
            )
            .child(
                div()
                    .gap(10.0)
                    .items_center()
                    .child(Spinner::new("running").size(16.0).render(cx))
                    .child(text("Running").font_weight(600))
                    .child(
                        // As wide as it gets: the digits do not push the rest.
                        text(format_duration(elapsed))
                            .w(64.0)
                            .font_family(CODE_FONT)
                            .text_size(12.5)
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                Button::new(
                    "running-cancel",
                    if cancelling {
                        "Cancelling…"
                    } else {
                        "Cancel"
                    },
                )
                .variant(Variant::Secondary)
                .size(ComponentSize::Sm)
                .icon(icon("stop"))
                .disabled(cancelling)
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.cancel_run(id);
                    cx.notify();
                })
                .render(cx),
            );
        // A quick query is over before any of this shows.
        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .child(waiting_rows(&theme))
            .child(
                div()
                    .absolute()
                    .inset(0.0)
                    .items_center()
                    .justify_center()
                    .child(card),
            )
            .id(("running", tab.id as usize))
            .enter(Enter::fade(), motion::REVEAL.delay(140))
    }

    /// Why a run failed: what the server says of it, and where.
    fn error_card(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab, error: &DbError) -> Element<Self> {
        let theme = cx.theme().clone();
        let title = match error.kind {
            ErrorKind::Cancelled => "Query cancelled",
            ErrorKind::NotConnected => "Not connected",
            ErrorKind::Connection => "Connection error",
            _ => "Query failed",
        };
        let mut head = div()
            .gap(10.0)
            .items_center()
            .child(
                div()
                    .size(30.0)
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius)
                    .bg(theme.destructive.alpha(0.14))
                    .child(
                        icon("circle-alert")
                            .size(17.0)
                            .text_color(theme.destructive),
                    ),
            )
            .child(
                text(title)
                    .text_size(14.0)
                    .font_weight(600)
                    .text_color(theme.destructive),
            );
        if let Some(code) = &error.code {
            head = head.child(pill(code.clone(), theme.muted_foreground));
        }
        head = head.child(div().flex_1());
        if fixable(tab) {
            head = head.child(
                Button::new("fix-with-ai", "Fix with AI")
                    .variant(Variant::Outline)
                    .size(ComponentSize::Sm)
                    .icon(icon("sparkles"))
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.open_ai(crate::ui::ai_flow::Mode::Fix, cx);
                        cx.notify();
                    })
                    .render(cx),
            );
        }
        let mut card = div()
            .w_full()
            .flex_col()
            .gap(8.0)
            .px(16.0)
            .py(14.0)
            .rounded(theme.radius_lg)
            .border(1.0, theme.destructive.alpha(0.30))
            .bg(theme.destructive.alpha(0.06))
            .child(head)
            .child(
                selectable(cx, "error-message", &error.message)
                    .font_family(CODE_FONT)
                    .text_size(13.0),
            );
        if let Some((line, column)) = failed_at(tab, error) {
            card = card.child(
                text(format!("at line {line}, column {column}")).text_color(theme.muted_foreground),
            );
        }
        for (id, label, value) in [
            ("error-detail", "Detail", &error.detail),
            ("error-hint", "Hint", &error.hint),
        ] {
            if let Some(value) = value {
                card = card.child(
                    div()
                        .flex_col()
                        .gap(2.0)
                        .child(
                            text(label)
                                .text_size(12.5)
                                .font_weight(600)
                                .text_color(theme.muted_foreground),
                        )
                        .child(selectable(cx, id, value)),
                );
            }
        }
        scroll("error-card").size_full().child(
            div()
                .w_full()
                .p(14.0)
                .child(card)
                .rise(("error-in", tab.runs), 0),
        )
    }

    /// Which result shows, its changes, and what it read.
    fn results_bar(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Element<Self> {
        let theme = cx.theme().clone();
        let id = tab.id;
        let reading = &tab.reading;
        let grid = tab.grid();
        let mut bar = div()
            .h(40.0)
            .px(10.0)
            .gap(8.0)
            .items_center()
            .flex_shrink_0()
            .child(if tab.result_count() > 1 {
                SegmentedControl::new("result-sets", tab.active_result)
                    .items((1..=tab.result_count()).map(|n| format!("Result {n}")))
                    .on_change(move |shell: &mut Self, index, cx| {
                        if let Some(tab) = shell.tab_mut(id) {
                            tab.show_result(index);
                        }
                        cx.notify();
                    })
                    .render(cx)
            } else {
                text(if grid.is_some() { "Result" } else { "Command" }).font_weight(600)
            });
        if grid.is_some() {
            bar = bar.children(self.edit_bar(cx, tab));
        }
        bar = bar.child(div().flex_1());
        if let Some(grid) = grid {
            let held = grid.set().rows.len();
            let rows = thousands(held);
            if grid.set().truncated {
                let limited = pill(format!("Limited to {rows}"), theme.warning);
                bar = bar.child(self.tip(
                    cx,
                    "limited-tip",
                    "The server had more rows: only the first ones were kept",
                    limited,
                ));
            }
            let more = reading
                .paging
                .as_ref()
                .is_some_and(|paging| paging.has_more);
            bar = bar.child(pill(
                match (held, more) {
                    (1, false) => "1 row".to_owned(),
                    (_, false) => format!("{rows} rows"),
                    (_, true) => format!("{rows}+ rows"),
                },
                theme.link,
            ));
        }
        if let Some(age) = reading.cached {
            let cached = pill(format!("Cached · {}", format_age(age)), theme.success);
            bar = bar.child(self.tip(
                cx,
                "cached-tip",
                "Read earlier and kept in memory; refresh to ask the server",
                cached,
            ));
        }
        if let Some((elapsed, _)) = tab.measured {
            bar = bar.child(self.run_time(cx, tab, elapsed));
        }
        if reading.ran.is_some() {
            bar = bar.child(self.act(
                cx,
                ("rows-refresh", "refresh-cw", "Read again from the server"),
                tab.running.is_some(),
                move |shell, _| shell.refresh_rows(id),
            ));
        }
        if grid.is_none() {
            return bar;
        }
        let copy = self.act(
            cx,
            ("rows-csv", "copy", "Copy all rows as CSV"),
            false,
            move |shell, cx| shell.copy_csv(id, cx),
        );
        let formats = Format::ALL.into_iter().map(|format| {
            MenuItem::action(format.label(), move |shell: &mut Self, cx| {
                shell.export(id, format, cx);
            })
            .icon("download")
        });
        let export = DropdownMenu::new(
            "export-menu",
            &self.export_menu,
            |shell: &mut Self| &mut shell.export_menu,
            div()
                .size(28.0)
                .items_center()
                .justify_center()
                .child(icon("download").size(15.0)),
        )
        .items(formats)
        .render(cx);
        let export = self.tip(cx, "export-tip", "Export rows…", export);
        bar.child(copy).child(export)
    }

    /// Adding and deleting rows, and the changes waiting to be saved or why
    /// the rows cannot change.
    fn edit_bar(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Vec<Element<Self>> {
        let theme = cx.theme().clone();
        let id = tab.id;
        let reading = &tab.reading;
        let Some(grid) = tab.grid() else {
            return Vec::new();
        };
        let ghost = |key: &'static str, name: &'static str, label: String| {
            Button::new(key, label)
                .variant(Variant::Ghost)
                .size(ComponentSize::Sm)
                .icon(icon(name))
        };
        let mut parts = Vec::new();
        if reading
            .target()
            .is_some_and(super::super::ui::edit_flow::EditTarget::rows_change)
        {
            parts.push(
                ghost("add-row", "plus", "Add row".into())
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.add_row(id, cx);
                        cx.notify();
                    })
                    .render(cx),
            );
            // Picked rows all marked are kept instead.
            let (marked, kept): (Vec<usize>, Vec<usize>) = grid
                .picked_rows()
                .into_iter()
                .partition(|row| reading.deleted.contains(row));
            parts.push(if kept.is_empty() && !marked.is_empty() {
                ghost("keep-rows", "undo-2", of_rows("Keep", marked.len()))
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.restore_rows(id, &marked);
                        cx.notify();
                    })
                    .render(cx)
            } else {
                ghost("delete-rows", "trash-2", of_rows("Delete", kept.len()))
                    .disabled(kept.is_empty())
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.delete_rows(id, kept.clone());
                        cx.notify();
                    })
                    .render(cx)
            });
        }
        let held = grid.set().rows.len();
        let cells = reading
            .edits
            .keys()
            .filter(|(row, _)| *row < held && !reading.deleted.contains(row))
            .count();
        let mut changes = Vec::new();
        if cells > 0 {
            let noun = if cells == 1 { "cell" } else { "cells" };
            changes.push(format!("{cells} {noun} changed"));
        }
        if reading.added > 0 {
            changes.push(format!("{} added", reading.added));
        }
        if !reading.deleted.is_empty() {
            changes.push(format!("{} to delete", reading.deleted.len()));
        }
        if !changes.is_empty() {
            parts.push(pill(changes.join(" · "), theme.warning));
            if matches!(reading.editing, Editing::On(_)) {
                parts.push(
                    Button::new("save-rows", "Save…")
                        .size(ComponentSize::Sm)
                        .icon(icon("save"))
                        .on_click(move |shell: &mut Self, _, cx| {
                            shell.review_edits(id);
                            cx.notify();
                        })
                        .render(cx),
                );
            }
            parts.push(
                Button::new("discard-rows", "Discard")
                    .variant(Variant::Ghost)
                    .size(ComponentSize::Sm)
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.discard_edits(id);
                        cx.notify();
                    })
                    .render(cx),
            );
            return parts;
        }
        match &reading.editing {
            Editing::On(_) => parts.push(
                text("Double-click a cell to edit")
                    .text_color(theme::dim(&theme))
                    .whitespace_nowrap(),
            ),
            Editing::Off(reason) if !reason.is_empty() => {
                let why = reason.clone();
                let label = pill("Read-only", theme.muted_foreground)
                    .id("read-only")
                    .cursor_pointer()
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.info(why.clone());
                        cx.notify();
                    });
                parts.push(self.tip(cx, "read-only-tip", reason.clone(), label));
            }
            Editing::Off(_) | Editing::Loading => {}
        }
        parts
    }

    /// How much is loaded, and buttons to read more or count the rest.
    fn paging_bar(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab, paging: &Paging) -> Element<Self> {
        let theme = cx.theme().clone();
        let dim = theme::dim(&theme);
        let id = tab.id;
        let loaded = thousands(paging.loaded);
        let mut bar = div()
            .h(36.0)
            .px(10.0)
            .gap(8.0)
            .items_center()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .child(
                text(match (paging.loaded, paging.has_more) {
                    (_, true) => format!("{loaded} rows fetched"),
                    (0, false) => "No rows".to_owned(),
                    (1, false) => "The only row fetched".to_owned(),
                    (_, false) => format!("All {loaded} rows fetched"),
                })
                .text_color(theme.muted_foreground),
            );
        let counting = matches!(paging.total, Some(Count::Running(_)));
        match &paging.total {
            Some(Count::Done(total)) => {
                bar = bar.child(text(format!("of {}", thousands(*total))).text_color(dim));
            }
            Some(Count::Failed(error)) => {
                bar =
                    bar.child(text(format!("count failed: {error}")).text_color(theme.destructive));
            }
            Some(Count::Running(_)) | None => {}
        }
        if counting || tab.reading.append {
            bar = bar.child(Spinner::new("fetching").size(12.0).render(cx));
        }
        let busy = tab.running.is_some() || !paging.has_more;
        let size = self.settings.fetch_size;
        let mut sizes = FETCH_SIZES.to_vec();
        // One set in the settings file, or typed.
        if !sizes.contains(&size) {
            sizes.push(size);
            sizes.sort_unstable();
        }
        let picked = sizes.iter().position(|at| *at == size);
        let select = match &self.fetch_custom {
            Some(typed) => Input::new("fetch-custom", typed, |shell: &mut Self| {
                shell.fetch_custom.get_or_insert_default()
            })
            .placeholder("1 to 100,000")
            .height(28.0)
            .on_submit(|shell: &mut Self, _, cx| {
                shell.set_custom_size();
                cx.notify();
            })
            .render(cx)
            .w(110.0),
            None => Select::new("fetch-size", &self.fetch_select, |shell: &mut Self| {
                &mut shell.fetch_select
            })
            .selected(picked)
            .items(sizes.iter().map(|size| thousands(*size)))
            .item("Custom…")
            .width(110.0)
            .on_change(move |shell: &mut Self, index, cx| {
                match sizes.get(index) {
                    Some(size) => {
                        shell.settings.fetch_size = *size;
                        shell.save_settings();
                    }
                    None => {
                        shell.fetch_custom = Some(TextInputState::default());
                        cx.focus("fetch-custom");
                    }
                }
                cx.notify();
            })
            .render(cx),
        };
        let select = self.tip(cx, "fetch-size-tip", "Rows read at a time", select);
        let next = Button::new("fetch-next", format!("Next {}", thousands(size)))
            .variant(Variant::Secondary)
            .size(ComponentSize::Sm)
            .icon(icon("chevron-down"))
            .disabled(busy)
            .on_click(move |shell: &mut Self, _, cx| {
                shell.fetch_more(id, false);
                cx.notify();
            })
            .render(cx);
        bar.child(div().flex_1())
            .child(select)
            .child(next)
            .child(self.act(
                cx,
                (
                    "fetch-all",
                    "chevrons-down",
                    "Fetch all rows (up to the row limit)",
                ),
                busy,
                move |shell, _| shell.fetch_more(id, true),
            ))
            .child(self.act(
                cx,
                ("count-rows", "hash", "Count all rows"),
                counting,
                move |shell, _| shell.count_rows(id),
            ))
    }

    // ---- data tabs ----------------------------------------------------

    /// A data tab: its bar, its filter, and its rows down to the bottom.
    pub(super) fn data_area(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Element<Self> {
        let Some(view) = &tab.reading.view else {
            return div().flex_1();
        };
        div()
            .flex_1()
            .flex_col()
            .min_w(0.0)
            .min_h(0.0)
            .child(self.data_toolbar(cx, tab, view))
            .child(self.filter_bar(cx, tab, view))
            .child(div().flex_1().min_h(0.0).child(self.results(cx, tab)))
    }

    /// Refresh, stop, and what is being browsed.
    fn data_toolbar(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: &Tab,
        view: &DataView,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let id = tab.id;
        let running = tab.running.is_some() || self.queued.contains_key(&id);
        let refresh = Button::new("data-refresh", if running { "Reading…" } else { "Refresh" })
            // Saving what changed is the one that stands out.
            .variant(Variant::Secondary)
            .icon(icon("refresh-cw"))
            .disabled(running)
            .on_click(move |shell: &mut Self, _, cx| {
                shell.refresh_rows(id);
                cx.notify();
            })
            .render(cx);
        let every = tab.reading.auto_refresh.map(|(every, _)| every.as_secs());
        // One picker serves every tab: it says what this one does.
        let picked = every
            .and_then(|secs| AUTO_REFRESH.iter().position(|(at, _)| *at == secs))
            .map(|index| index + 1);
        let auto = Select::new("auto-refresh", &self.refresh_select, |shell: &mut Self| {
            &mut shell.refresh_select
        })
        .selected(picked)
        .item("Off")
        .items(AUTO_REFRESH.iter().map(|(_, label)| *label))
        .placeholder("Auto-refresh off")
        .width(150.0)
        .on_change(move |shell: &mut Self, index, cx| {
            let every = index
                .checked_sub(1)
                .and_then(|index| AUTO_REFRESH.get(index))
                .map(|(secs, _)| Duration::from_secs(*secs));
            shell.set_auto_refresh(id, every, cx);
            cx.notify();
        })
        .render(cx);
        let auto = self.tip(
            cx,
            "auto-refresh-tip",
            "Read the rows again on their own, as long as no cell is changed",
            auto,
        );
        let refresh = self.tip(
            cx,
            "data-refresh-tip",
            "Read the rows again from the server, past the cache",
            refresh,
        );
        let stop = running.then(|| {
            self.act(
                cx,
                (
                    "data-stop",
                    "stop",
                    format!(
                        "Cancel ({})",
                        super::keys::hint(crate::ui::shortcuts::Command::Cancel)
                    ),
                ),
                false,
                move |shell, _| shell.cancel_run(id),
            )
            .appear("data-stop-in")
        });
        let connection = tab.connection;
        let subtype = view.subtype.clone();
        let schema = view.schema.clone();
        let query = tab.sent.clone();
        let editor = self.act(
            cx,
            ("data-editor", "terminal", "Open this query in an editor"),
            query.is_empty(),
            move |shell, _| {
                if subtype.is_some() {
                    if let Some(connection) = connection {
                        shell.redis_editor(connection, &schema, &query);
                    }
                } else {
                    shell.open_tab(connection, &format!("{query};\n"));
                }
            },
        );
        let (name, kind) = match &view.subtype {
            Some(subtype) => (
                format!("{} · {} · {subtype}", view.schema, view.relation),
                "key",
            ),
            None => (format!("{}.{}", view.schema, view.relation), "table"),
        };
        // The tab and the title bar say which table it is too.
        let narrow = cx
            .bounds("data-bar")
            .is_some_and(|bounds| bounds.size.width < super::NARROW_TOOLBAR);
        let bar = div()
            .id("data-bar")
            .track_bounds()
            .h(46.0)
            .px(12.0)
            .gap(10.0)
            .items_center()
            .flex_shrink_0()
            .overflow_hidden()
            .children(self.table_switch(cx, tab, narrow))
            .child(refresh)
            .children(stop)
            .child(auto)
            .child(editor)
            .children(self.transaction_controls(cx, tab));
        if narrow {
            return bar;
        }
        bar.child(div().flex_1())
            .child(icon(kind).size(14.0).text_color(theme.link))
            .child(
                text(name)
                    .font_family(CODE_FONT)
                    .text_size(12.5)
                    .text_color(theme.muted_foreground)
                    .line_clamp(1),
            )
            .children(connection.map(|id| text(self.name(id)).text_color(theme::dim(&theme))))
    }

    /// The filter: a `WHERE` condition, or a glob on a key's fields or
    /// members, applied on Enter.
    fn filter_bar(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab, view: &DataView) -> Element<Self> {
        let theme = cx.theme().clone();
        let dim = theme::dim(&theme);
        let id = tab.id;
        let active = !view.applied.is_empty();
        let bar = div()
            .h(38.0)
            .px(12.0)
            .gap(8.0)
            .items_center()
            .flex_shrink_0()
            .child(
                icon("funnel")
                    .size(14.0)
                    .text_color(if active { theme.link } else { dim }),
            );
        let (word, hint) = match view.subtype.as_deref() {
            None => (
                "WHERE",
                "Filter rows, e.g. id > 10 AND name ILIKE 'a%'  —  press Enter",
            ),
            Some("hash") => ("MATCH", "Match fields, e.g. name*  —  press Enter"),
            Some("set" | "zset") => ("MATCH", "Match members, e.g. user:*  —  press Enter"),
            Some(_) => {
                return bar.child(
                    text("Only hashes, sets and sorted sets can be filtered").text_color(dim),
                );
            }
        };
        let field = Input::new(
            ("data-filter", id as usize),
            &tab.reading.filter,
            move |shell: &mut Self| match shell.tabs.iter().position(|tab| tab.id == id) {
                Some(index) => &mut shell.tabs[index].reading.filter,
                None => &mut shell.spare_text,
            },
        )
        .placeholder(hint)
        .height(28.0)
        .on_change(|_: &mut Self, _, cx| cx.notify())
        .on_submit(move |shell: &mut Self, _, cx| {
            shell.run_data(id, CachePolicy::Use);
            cx.notify();
        })
        .render(cx);
        let typed = tab.reading.filter.text().trim();
        let apply = (typed != view.applied).then(|| {
            self.act(
                cx,
                ("filter-apply", "check", "Apply the filter (Enter)"),
                false,
                move |shell, _| shell.run_data(id, CachePolicy::Use),
            )
        });
        let clear = (active || !typed.is_empty()).then(|| {
            self.act(
                cx,
                ("filter-clear", "x", "Clear the filter"),
                false,
                move |shell, _| shell.clear_filter(id),
            )
        });
        bar.child(
            text(word)
                .font_family(CODE_FONT)
                .text_size(12.0)
                .text_color(theme.link),
        )
        .child(div().flex_1().min_w(0.0).child(field))
        .children(apply)
        .children(clear)
    }

    // ---- the grid's menu ----------------------------------------------

    pub(super) fn open_grid_menu(
        &mut self,
        tab: u64,
        target: GridTarget,
        selection: &Selection,
        point: higanbana_gpui::Point,
    ) {
        self.grid_menu_for = Some((tab, target, selection.clone()));
        self.grid_menu.open_at(point);
    }

    fn set_custom_size(&mut self) {
        let Some(typed) = self.fetch_custom.take() else {
            return;
        };
        let digits: String = typed.text().chars().filter(char::is_ascii_digit).collect();
        match digits.parse() {
            Ok(size @ 1..=100_000) => {
                self.settings.fetch_size = size;
                self.save_settings();
            }
            _ => self.info("Type a number of rows from 1 to 100,000"),
        }
    }

    pub(super) fn grid_menu_items(&self) -> Vec<MenuItem<Self>> {
        let Some((id, target, selection)) = self.grid_menu_for.clone() else {
            return Vec::new();
        };
        let Some((tab, grid)) = self.tab(id).and_then(|tab| Some((tab, tab.grid()?))) else {
            return Vec::new();
        };
        // The cell under the mouse, which may not be the one with the
        // keyboard.
        let under = match target {
            GridTarget::Header(column) => return column_items(tab, column),
            GridTarget::Cell(cell) => Some(grid.order().cell(cell)),
            GridTarget::Row(_) => None,
        };
        let reading = &tab.reading;
        let rows: Vec<usize> = selection
            .rows()
            .into_iter()
            .map(|row| grid.order().source(row))
            .collect();
        let mut items = Vec::new();
        let cell = under.or_else(|| selection.focus.map(|cell| grid.order().cell(cell)));
        if let Some(cell) = cell.filter(|cell| tab.can_edit(*cell)) {
            items.push(
                MenuItem::action("Edit value…", move |shell: &mut Self, _| {
                    shell.edit_cell(id, cell);
                })
                .icon("pencil"),
            );
            items.push(
                MenuItem::action("Set to NULL", move |shell: &mut Self, _| {
                    shell.set_cell(id, cell, None);
                })
                .icon("x"),
            );
            if reading.edits.contains_key(&cell) {
                let added = cell.0 >= grid.set().rows.len();
                let label = if added {
                    "Use the default"
                } else {
                    "Revert change"
                };
                items.push(
                    MenuItem::action(label, move |shell: &mut Self, _| {
                        shell.revert_cell(id, cell);
                    })
                    .icon("undo-2"),
                );
            }
            items.push(MenuItem::separator());
        }
        if let Some(cell) = cell.filter(|cell| !tab.can_edit(*cell))
            && tab
                .shown(cell.0, cell.1)
                .is_some_and(|value| value.contains('\n') || value.chars().count() > 40)
        {
            items.push(
                MenuItem::action("View value…", move |shell: &mut Self, _| {
                    shell.view_cell(id, cell);
                })
                .icon("type"),
            );
            items.push(MenuItem::separator());
        }
        if reading
            .target()
            .is_some_and(super::super::ui::edit_flow::EditTarget::rows_change)
        {
            items.push(
                MenuItem::action("Add row", move |shell: &mut Self, cx| {
                    shell.add_row(id, cx);
                })
                .icon("plus"),
            );
            let (marked, kept): (Vec<usize>, Vec<usize>) = rows
                .iter()
                .copied()
                .partition(|row| reading.deleted.contains(row));
            if !kept.is_empty() {
                let label = of_rows("Delete", kept.len());
                items.push(
                    MenuItem::action(label, move |shell: &mut Self, _| {
                        shell.delete_rows(id, kept.clone());
                    })
                    .icon("trash-2")
                    .shortcut("delete"),
                );
            }
            if !marked.is_empty() {
                let label = of_rows("Keep", marked.len());
                items.push(
                    MenuItem::action(label, move |shell: &mut Self, _| {
                        shell.restore_rows(id, &marked);
                    })
                    .icon("undo-2"),
                );
            }
            items.push(MenuItem::separator());
        }
        let label = match selection.len() {
            0 | 1 => "Copy value".to_owned(),
            cells => format!("Copy {} cells", thousands(cells)),
        };
        let other = selection.clone();
        items.push(
            MenuItem::action(label, move |shell: &mut Self, cx| {
                shell.copy_results(id, &selection, false, cx);
            })
            .icon("copy")
            .shortcut("cmd-c"),
        );
        items.push(
            MenuItem::action("Copy with column names", move |shell: &mut Self, cx| {
                shell.copy_results(id, &other, true, cx);
            })
            .icon("copy"),
        );
        if let Some((row, column)) = cell {
            if grid.look(column) == Look::Geometry
                && let Some(wkt) = tab.shown(row, column).and_then(crate::geometry::wkt)
            {
                items.push(
                    MenuItem::action("Copy as WKT", move |shell: &mut Self, cx| {
                        shell.copy_text(&wkt, cx);
                    })
                    .icon("copy"),
                );
            }
            let linked = reading.links.get(column).copied().unwrap_or(false)
                && row < grid.set().rows.len()
                && !reading.deleted.contains(&row)
                && tab.shown(row, column).is_some();
            if linked {
                items.push(
                    MenuItem::action("Open referenced row", move |shell: &mut Self, _| {
                        shell.follow_key(id, row, column);
                    })
                    .icon("arrow-up-right"),
                );
            }
        }
        items.push(
            MenuItem::action("Advanced copy…", move |shell: &mut Self, _| {
                shell.open_copy_dialog(id);
            })
            .icon("copy")
            .shortcut("cmd-shift-c"),
        );
        items.push(MenuItem::separator());
        let named = rows.clone();
        let label = of_rows("Copy", rows.len());
        items.push(
            MenuItem::action(label.clone(), move |shell: &mut Self, cx| {
                shell.copy_rows(id, &rows, false, cx);
            })
            .icon("rows"),
        );
        items.push(
            MenuItem::action(
                format!("{label} with column names"),
                move |shell: &mut Self, cx| shell.copy_rows(id, &named, true, cx),
            )
            .icon("rows"),
        );
        if let Some((_, column)) = cell {
            items.push(MenuItem::separator());
            items.extend(column_items(tab, column));
        }
        items
    }
}

/// What a column's header offers, and the end of its cells' menu.
fn column_items(tab: &Tab, column: usize) -> Vec<MenuItem<Shell>> {
    let id = tab.id;
    let Some(grid) = tab.grid() else {
        return Vec::new();
    };
    let mut items = Vec::new();
    // Redis returns a key's elements in its own order.
    let sortable = (tab.reading.view.as_ref()).is_none_or(|view| view.subtype.is_none());
    if sortable {
        let sorted = grid.state.sort;
        let sort = |label: &'static str, on: bool, sort: Option<(usize, SortDir)>| {
            MenuItem::check(label, on, move |shell: &mut Shell, _| {
                shell.grid_state(id).sort = sort;
                shell.sort_results(id, sort);
            })
        };
        let (up, down) = ((column, SortDir::Asc), (column, SortDir::Desc));
        items.push(sort("Sort ascending", sorted == Some(up), Some(up)));
        items.push(sort("Sort descending", sorted == Some(down), Some(down)));
        if sorted.is_some() {
            items.push(sort("Clear sort", false, None));
        }
        items.push(MenuItem::separator());
    }
    if let Some(name) = grid.names().into_iter().nth(column) {
        items.push(
            MenuItem::action("Copy column name", move |shell: &mut Shell, cx| {
                shell.copy_text(&name, cx);
            })
            .icon("columns"),
        );
    }
    items
}

/// Whether an editor's last run failed in a way the AI may fix: the
/// statement was refused, not cancelled or cut off.
pub(super) const fn fixable(tab: &Tab) -> bool {
    // A data tab's statement is Violet's, not the user's.
    tab.is_editor()
        && matches!(
            &tab.outcome,
            Some(Outcome::Failed(error)) if !matches!(
                error.kind,
                ErrorKind::Cancelled | ErrorKind::NotConnected | ErrorKind::Connection
            )
        )
}

/// The line and column of the editor a failed run points at.
fn failed_at(tab: &Tab, error: &DbError) -> Option<(usize, usize)> {
    let failure = super::ai::failure(tab)?;
    let position = (error.position? as usize).saturating_sub(failure.shift);
    let text = tab.editor.text();
    let before = text.get(..failure.offset)?.chars().count();
    Some(crate::sql::line_column(text, before + position))
}
