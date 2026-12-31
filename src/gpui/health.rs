//! The server health panel: figures and tables each database keeps about
//! itself, read on demand or every few seconds, with cancel and terminate
//! for the sessions that can be stopped.

use std::collections::HashMap;
use std::time::Duration;

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, CellContent, Checkbox, Component, ComponentSize, DataGrid,
    DataGridState, Dialog, DialogSize, GridColumn, IconButton, SegmentedControl, Spinner, Variant,
    default_width,
};
use higanbana_gpui::prelude::*;
use violet_app::{ExecOptions, RequestId};
use violet_core::{ConnectionId, QueryOutput};

use super::motion::Moves;
use super::run::REREAD;
use super::{Shell, error_toast};
use crate::health::{self, Card, Level, Section, Server, Table};
use crate::ui::health_flow::{Asked, Stop, section_table};

/// How often a panel with auto-refresh reads again.
const EVERY: Duration = Duration::from_secs(5);
/// Rows sampled to size a column.
const SAMPLE: usize = 50;

/// What reading a section came to.
enum Loaded {
    Loading,
    Ready {
        cards: Vec<Card>,
        table: Table,
        took: Duration,
    },
    Failed(String),
}

/// The open panel.
pub struct Health {
    connection: ConnectionId,
    server: Server,
    sections: Vec<Section>,
    current: usize,
    loaded: HashMap<&'static str, Loaded>,
    auto: bool,
    /// Tells this panel's timer from one a closed panel left behind.
    generation: u64,
    grid: DataGridState,
    /// What the session column says of the row picked, kept by value: the
    /// rows move when the panel reads again.
    picked: Option<String>,
    confirm: Option<Stop>,
}

impl Health {
    /// Reading for the first time or again.
    fn reading(&self, pending: &HashMap<RequestId, (u64, Asked)>) -> bool {
        pending
            .values()
            .any(|(generation, _)| *generation == self.generation)
    }

    /// The table on show and its column of session ids, when it has one.
    fn table(&self) -> Option<(&Table, Option<usize>)> {
        let section = self.sections.get(self.current)?;
        match self.loaded.get(section.id)? {
            Loaded::Ready { table, .. } => {
                Some((table, section.stoppable.and_then(|name| table.column(name))))
            }
            _ => None,
        }
    }

    /// Follows the grid's selection to a session.
    fn pick(&mut self) {
        let row = self.grid.selection.rows().first().copied();
        let picked = self.table().and_then(|(table, column)| {
            Some(table.rows.get(row?)?.get(column?)?.clone()).filter(|id| !id.is_empty())
        });
        if picked != self.picked {
            self.confirm = None;
            self.picked = picked;
        }
    }
}

impl Shell {
    pub(super) fn open_health(&mut self, connection: ConnectionId) {
        if !self.link(connection).is_online() {
            self.when_connected(connection, move |shell| shell.open_health(connection));
            return;
        }
        let server = Server::of(self.language(connection), self.family(connection));
        if server == Server::Unknown {
            self.info("Violet does not know this database's catalog, so it has no health panel");
            return;
        }
        self.health_generation += 1;
        self.health = Some(Health {
            connection,
            server,
            sections: health::sections(server),
            current: 0,
            loaded: HashMap::new(),
            auto: false,
            generation: self.health_generation,
            grid: DataGridState::new(),
            picked: None,
            confirm: None,
        });
        self.refresh_health();
    }

    /// Reads the overview and the section on show.
    fn refresh_health(&mut self) {
        let Some(current) = self.health.as_ref().map(|view| view.current) else {
            return;
        };
        self.load_section(0);
        if current != 0 {
            self.load_section(current);
        }
    }

    fn load_section(&mut self, index: usize) {
        let Some(view) = &mut self.health else { return };
        let Some(section) = view.sections.get(index) else {
            return;
        };
        // What is on show stays until the new answer comes.
        if !matches!(view.loaded.get(section.id), Some(Loaded::Ready { .. })) {
            view.loaded.insert(section.id, Loaded::Loading);
        }
        let request = self
            .services
            .backend
            .execute(view.connection, section.sql.clone(), REREAD);
        self.health_requests.insert(
            request,
            (view.generation, Asked::Section(section.id, false)),
        );
    }

    /// An answer to something a panel asked; one closed since is not told.
    pub(super) fn health_answered(
        &mut self,
        generation: u64,
        asked: Asked,
        result: violet_core::Result<QueryOutput>,
    ) {
        let current = self
            .health
            .as_ref()
            .is_some_and(|view| view.generation == generation);
        match asked {
            Asked::Stop(what) => {
                match result {
                    Ok(_) => {
                        self.toasts.push_success(what);
                    }
                    Err(error) => {
                        self.toasts
                            .push(error_toast("Could not stop it", error.message));
                    }
                }
                if current {
                    self.refresh_health();
                }
            }
            Asked::Section(id, tried_fallback) => {
                let Some(view) = self.health.as_mut().filter(|_| current) else {
                    return;
                };
                let Some(section) = view.sections.iter().find(|section| section.id == id) else {
                    return;
                };
                let loaded = match result {
                    Ok(output) => Loaded::Ready {
                        cards: if id == "overview" {
                            health::overview(view.server, &output.sets)
                        } else {
                            Vec::new()
                        },
                        table: section_table(view.server, id, &output.sets),
                        took: output.elapsed,
                    },
                    Err(error) => {
                        if let (false, Some(fallback)) = (tried_fallback, &section.fallback) {
                            let request = self.services.backend.execute(
                                view.connection,
                                fallback.clone(),
                                REREAD,
                            );
                            self.health_requests
                                .insert(request, (generation, Asked::Section(id, true)));
                            return;
                        }
                        let mut message = error.message;
                        if !section.needs.is_empty() {
                            message.push_str("\n\nThis needs: ");
                            message.push_str(section.needs);
                        }
                        Loaded::Failed(message)
                    }
                };
                view.loaded.insert(id, loaded);
                if view.sections.get(view.current).is_some_and(|s| s.id == id) {
                    // Row numbers mean other sessions now.
                    view.grid.selection.clear();
                    let gone = view.table().is_none_or(|(table, column)| {
                        column.is_none_or(|column| {
                            !table
                                .rows
                                .iter()
                                .any(|row| row.get(column) == view.picked.as_ref())
                        })
                    });
                    if gone {
                        view.picked = None;
                        view.confirm = None;
                    }
                }
            }
        }
    }

    /// Ends a session or its query, once confirmed.
    fn stop_session(&mut self, stop: &Stop) {
        let Some(view) = &mut self.health else { return };
        view.confirm = None;
        let Some(sql) = view.server.stop(&stop.id, stop.whole) else {
            self.info("This database cannot stop that");
            return;
        };
        let what = if stop.whole && view.server.cancels_query() {
            format!("Ended session {}", stop.id)
        } else {
            format!("Stopped {}", stop.id)
        };
        let request = self
            .services
            .backend
            .execute(view.connection, sql, ExecOptions::WRITE);
        self.health_requests
            .insert(request, (view.generation, Asked::Stop(what)));
    }

    /// Reads again every [`EVERY`] while the panel asks to.
    fn health_timer(&mut self, generation: u64, cx: &mut EventCx) {
        cx.spawn_timer(EVERY, move |shell: &mut Self, cx| {
            let Some(view) = &shell.health else { return };
            if view.generation != generation || !view.auto {
                return;
            }
            if !view.reading(&shell.health_requests) {
                shell.refresh_health();
                cx.notify();
            }
            shell.health_timer(generation, cx);
        });
    }

    /// The grid's state, for `DataGrid`'s lens.
    const fn health_grid(&mut self) -> &mut DataGridState {
        match &mut self.health {
            Some(view) => &mut view.grid,
            None => &mut self.spare_grid,
        }
    }

    pub(super) fn health_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("health", self.health.is_some())
            .size(DialogSize::Xl)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.health = None;
                }
                cx.notify();
            });
        let Some(view) = &self.health else {
            return dialog.render(cx);
        };
        let theme = cx.theme().clone();
        let auto = Checkbox::new("health-auto", view.auto)
            .label("Read again every 5 s")
            .on_change(|shell: &mut Self, on, cx| {
                if let Some(view) = &mut shell.health {
                    view.auto = on;
                    // Off and on again may leave two timers: harmless, as a
                    // tick skips while something is being read.
                    let generation = view.generation;
                    if on {
                        shell.refresh_health();
                        shell.health_timer(generation, cx);
                    }
                }
                cx.notify();
            })
            .render(cx);
        let refresh = IconButton::new("health-refresh", "refresh-cw")
            .size(ComponentSize::Sm)
            .on_click(|shell: &mut Self, _, cx| {
                shell.refresh_health();
                cx.notify();
            });
        let refresh = self
            .tipped(refresh, "health-refresh", "Read again")
            .render(cx);
        let sections = SegmentedControl::new("health-sections", view.current)
            .items(view.sections.iter().map(|section| section.title))
            .on_change(|shell: &mut Self, index, cx| {
                if let Some(view) = &mut shell.health {
                    view.current = index;
                    view.grid = DataGridState::new();
                    view.picked = None;
                    view.confirm = None;
                }
                shell.load_section(index);
                cx.notify();
            })
            .render(cx);
        let mut controls = div().gap(8.0).items_center().justify_end();
        if view.reading(&self.health_requests) {
            controls = controls.child(Spinner::new("health-reading").render(cx));
        }
        let mut body = div()
            .flex_col()
            .gap(10.0)
            .child(controls.child(auto).child(refresh))
            .child(scroll_x("health-tabs").w_full().child(sections))
            .child(self.health_body(cx, view));
        for (what, why) in view.server.missing() {
            body = body.child(
                text(format!("{what}: {why}"))
                    .text_size(11.5)
                    .text_color(theme.muted_foreground),
            );
        }
        dialog
            .title("Server health")
            .description(format!(
                "{} · {}",
                self.name(view.connection),
                view.server.name()
            ))
            .child(body)
            .render(cx)
    }

    fn health_body(&self, cx: &mut RenderCx<'_, Self>, view: &Health) -> Element<Self> {
        let theme = cx.theme().clone();
        let muted = |label: String| text(label).text_color(theme.muted_foreground);
        let Some(section) = view.sections.get(view.current) else {
            return div().child(muted("Nothing to show for this database.".to_owned()));
        };
        let (cards, table, took) = match view.loaded.get(section.id) {
            None | Some(Loaded::Loading) => {
                return div()
                    .h(120.0)
                    .items_center()
                    .justify_center()
                    .child(muted("Reading…".to_owned()));
            }
            Some(Loaded::Failed(message)) => {
                return div()
                    .w_full()
                    .child(Callout::<Self>::new(CalloutKind::Error, message.clone()).render(cx));
            }
            Some(Loaded::Ready { cards, table, took }) => (cards, table, took),
        };
        if section.id == "overview" {
            let mut shown = div().flex_wrap().gap(8.0);
            for (index, card) in cards.iter().enumerate() {
                let color = match card.level {
                    Level::Info => theme.foreground,
                    Level::Good => theme.success,
                    Level::Warn => theme.warning,
                    Level::Bad => theme.destructive,
                };
                shown = shown.child(
                    div()
                        .flex_col()
                        .gap(5.0)
                        .w(200.0)
                        .p(12.0)
                        .rounded(theme.radius_lg)
                        .border(1.0, theme.border)
                        .bg(theme.card)
                        .child(
                            div()
                                .gap(6.0)
                                .items_center()
                                .children((!matches!(card.level, Level::Info)).then(|| {
                                    super::chrome::lamp(("health-lamp", index), color, false)
                                }))
                                .child(muted(card.label.to_owned()).text_size(12.0)),
                        )
                        .child(
                            text(card.value.clone())
                                .text_size(20.0)
                                .font_weight(600)
                                .text_color(color),
                        )
                        .child(muted(card.hint.to_owned()).text_size(11.0))
                        .rise(("health-card", index), index),
                );
            }
            return div()
                .flex_col()
                .gap(8.0)
                .child(shown)
                .child(muted(format!("Read in {} ms", took.as_millis())));
        }
        if table.rows.is_empty() {
            return div().py(16.0).child(muted(
                "Nothing to show: the server reports no rows.".to_owned(),
            ));
        }
        let columns = table
            .columns
            .iter()
            .enumerate()
            .map(|(index, name)| {
                let sample = table
                    .rows
                    .iter()
                    .take(SAMPLE)
                    .filter_map(|row| row.get(index).map(String::as_str));
                GridColumn::new(name.clone())
                    .width(default_width(name, sample))
                    .sortable(false)
            })
            .collect();
        let grid = DataGrid::new(
            "health-grid",
            &view.grid,
            Self::health_grid,
            columns,
            table.rows.len(),
            |row, column| {
                CellContent::text(
                    table
                        .rows
                        .get(row)
                        .and_then(|cells| cells.get(column))
                        .cloned()
                        .unwrap_or_default(),
                )
            },
        )
        .cell_text(|shell: &Self, (row, column)| {
            let (table, _) = shell.health.as_ref()?.table()?;
            table.rows.get(row)?.get(column).cloned()
        })
        .default_copy(false)
        .on_select(|shell: &mut Self, _, cx| {
            if let Some(view) = &mut shell.health {
                view.pick();
            }
            cx.notify();
        })
        .render(cx);
        div()
            .flex_col()
            .gap(8.0)
            .child(div().w_full().h(320.0).child(grid))
            .children(self.stop_bar(cx, view))
    }

    /// What can be done to the session picked.
    fn stop_bar(&self, cx: &mut RenderCx<'_, Self>, view: &Health) -> Option<Element<Self>> {
        let id = view.picked.as_ref()?;
        let warning = cx.theme().warning;
        let bar = div().gap(8.0).items_center();
        if let Some(stop) = &view.confirm {
            let what = if stop.whole {
                "End the session of"
            } else {
                "Cancel the query of"
            };
            let chosen = stop.clone();
            let yes = Button::new("health-stop-yes", "Yes")
                .variant(Variant::Destructive)
                .size(ComponentSize::Sm)
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.stop_session(&chosen);
                    cx.notify();
                })
                .render(cx);
            let keep = Button::new("health-stop-no", "Keep")
                .variant(Variant::Outline)
                .size(ComponentSize::Sm)
                .on_click(|shell: &mut Self, _, cx| {
                    if let Some(view) = &mut shell.health {
                        view.confirm = None;
                    }
                    cx.notify();
                })
                .render(cx);
            return Some(
                bar.child(text(format!("{what} {}?", stop.id)).text_color(warning))
                    .child(yes)
                    .child(keep),
            );
        }
        let ask = |key: &'static str, label: &'static str, variant, whole: bool| {
            let stop = Stop {
                id: id.clone(),
                whole,
            };
            Button::new(key, label)
                .variant(variant)
                .size(ComponentSize::Sm)
                .on_click(move |shell: &mut Self, _, cx| {
                    if let Some(view) = &mut shell.health {
                        view.confirm = Some(stop.clone());
                    }
                    cx.notify();
                })
        };
        let mongo = view.server == Server::Mongo;
        let mut buttons = Vec::new();
        if view.server.cancels_query() && !mongo && view.server.stop(id, false).is_some() {
            buttons.push(ask("health-cancel", "Cancel query", Variant::Outline, false).render(cx));
        }
        if view.server.stop(id, true).is_some() {
            let label = if mongo {
                "Kill operation"
            } else {
                "Terminate session"
            };
            buttons.push(ask("health-end", label, Variant::Destructive, !mongo).render(cx));
        }
        Some(bar.child(text(format!("Session {id}"))).children(buttons))
    }
}
