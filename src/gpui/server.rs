//! What the tree does on the server besides listing: opening the source of
//! an object, renaming and deleting, creating databases, and a table's
//! statistics. The statements are in `ui::definition_flow`,
//! `ui::rename_flow` and `ui::stats_flow`.

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, Component, ComponentSize, Dialog, DialogSize, Input, Variant,
};
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll;
use violet_app::RequestId;
use violet_core::{ConnectionId, Language, ObjectKind, QueryOutput, SqlDialect};

use super::keyspace::CHANGE;
use super::{Shell, error_toast};
use crate::dialect::Family;
use crate::health::bytes;
use crate::stats::TableStats;
use crate::ui::key_flow::KeyOp;
use crate::ui::state::{Link, Loadable};
use crate::ui::workspace::TableView;
use crate::ui::{definition_flow, rename_flow, stats_flow};

/// A definition being read.
pub struct Reading {
    connection: ConnectionId,
    title: String,
    /// Tried when the first query fails.
    fallback: Option<String>,
    suffix: &'static str,
}

/// What a name is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Relation {
        schema: String,
        name: String,
        kind: ObjectKind,
    },
    Schema(String),
    Database(String),
    NewDatabase,
}

/// The dialog that asks for a name, always in the shell.
#[derive(Default)]
pub struct NamePrompt {
    ask: Option<(ConnectionId, Target)>,
    pub(super) name: TextInputState,
    pub(super) error: Option<String>,
}

impl NamePrompt {
    pub const fn is_open(&self) -> bool {
        self.ask.is_some()
    }
}

/// Deleting a database: its name and a number must be typed out.
#[derive(Default)]
pub struct DropPrompt {
    pub(super) ask: Option<Dropping>,
    pub(super) typed: TextInputState,
}

pub struct Dropping {
    connection: ConnectionId,
    name: String,
    pub(super) phrase: String,
}

/// A change sent to the server, kept until it answers.
pub enum Change {
    /// Something of a schema: that of a relation, when it is one.
    Renamed {
        from: String,
        to: String,
        what: Renamed,
    },
    Created(String),
    Dropped(String),
}

/// What got another name.
pub enum Renamed {
    /// A relation of this schema.
    Relation(String),
    Schema,
    Database,
}

/// The statistics of a table, on show.
pub struct StatsView {
    connection: ConnectionId,
    schema: String,
    table: String,
    family: Family,
    request: Option<RequestId>,
    pub(super) stats: Loadable<TableStats>,
}

impl Shell {
    pub(super) fn dialect(&self, id: ConnectionId) -> SqlDialect {
        self.profile(id)
            .and_then(|profile| self.services.backend.registry().get(&profile.driver))
            .map_or(SqlDialect::ANSI, |driver| driver.info().dialect)
    }

    // ---- definitions --------------------------------------------------

    /// Reads the definition of `schema.name` and opens it in an editor.
    pub(super) fn open_definition(
        &mut self,
        id: ConnectionId,
        schema: &str,
        name: &str,
        kind: ObjectKind,
    ) {
        let sql =
            definition_flow::definition_sql(self.family(id), self.dialect(id), schema, name, kind);
        let title = definition_flow::definition_title(name);
        self.read_definition(id, title, sql);
    }

    /// Reads a trigger's definition and opens it in an editor.
    pub(super) fn open_trigger(&mut self, id: ConnectionId, schema: &str, table: &str, name: &str) {
        let sql =
            definition_flow::trigger_sql(self.family(id), self.dialect(id), schema, table, name)
                .map(|(sql, suffix)| (sql, None, suffix));
        self.read_definition(id, name.to_owned(), sql);
    }

    fn read_definition(
        &mut self,
        connection: ConnectionId,
        title: String,
        sql: Option<(String, Option<String>, &'static str)>,
    ) {
        let Some((sql, fallback, suffix)) = sql else {
            self.fail(
                "Could not read the definition",
                definition_flow::UNSAFE_NAME.to_owned(),
            );
            return;
        };
        if !self.link(connection).is_online() {
            self.when_connected(connection, move |shell| {
                shell.read_definition(connection, title, Some((sql, fallback, suffix)));
            });
            return;
        }
        // An editor already showing it comes forward instead.
        let open = self
            .tabs
            .iter()
            .find(|tab| {
                tab.connection == Some(connection)
                    && tab.title == title
                    && tab.file.is_none()
                    && tab.is_editor()
            })
            .map(|tab| tab.id);
        if let Some(tab) = open {
            self.doc_tabs.select(tab);
            self.resync_tabs();
            return;
        }
        let request = self
            .services
            .backend
            .execute(connection, sql, definition_flow::READ);
        self.definitions.insert(
            request,
            Reading {
                connection,
                title,
                fallback,
                suffix,
            },
        );
    }

    pub(super) fn definition_read(
        &mut self,
        mut reading: Reading,
        result: violet_core::Result<QueryOutput>,
    ) {
        match result {
            Ok(output) => match definition_flow::definition_text(&output) {
                Some(text) => {
                    let sql = format!("{}{}", text.trim_end(), reading.suffix);
                    let tab = self.open_tab(Some(reading.connection), &sql);
                    if let Some(tab) = self.tab_mut(tab) {
                        tab.title = reading.title;
                    }
                }
                None => self.fail(
                    "No definition to show",
                    definition_flow::no_definition(&reading.title),
                ),
            },
            Err(error) => match reading.fallback.take() {
                Some(sql) => {
                    let request = self.services.backend.execute(
                        reading.connection,
                        sql,
                        definition_flow::READ,
                    );
                    self.definitions.insert(request, reading);
                }
                None => self.fail("Could not read the definition", error.message),
            },
        }
    }

    // ---- names --------------------------------------------------------

    /// Whether `name` is the database the connection itself is on.
    fn own_database(&self, id: ConnectionId, name: &str) -> bool {
        matches!(self.link(id), Link::Online(server) if server.database == name)
    }

    /// Asks for the name `target` needs, when this server can do it.
    pub(super) fn ask_name(&mut self, id: ConnectionId, target: Target) {
        let family = self.family(id);
        let refusal = match &target {
            Target::Schema(_) if family != Family::Postgres => {
                Some("Violet renames schemas on PostgreSQL only")
            }
            Target::Database(_) if family != Family::Postgres => {
                Some("Violet renames databases on PostgreSQL only")
            }
            Target::NewDatabase if !matches!(family, Family::Postgres | Family::MySql) => {
                Some("Violet creates databases on PostgreSQL and MySQL only")
            }
            Target::Relation { schema, name, kind }
                if rename_flow::relation_rename_sql(family, *kind, schema, name, name)
                    .is_none() =>
            {
                Some("Violet cannot rename this object on this database")
            }
            _ => None,
        };
        if let Some(refusal) = refusal {
            self.info(refusal);
            return;
        }
        let name = match &target {
            Target::Relation { name, .. } | Target::Schema(name) => name.clone(),
            Target::Database(name) => {
                if self.own_database(id, name) {
                    self.fail(
                        "Cannot rename the database Violet is connected to",
                        "Point the connection at another database, then rename this one."
                            .to_owned(),
                    );
                    return;
                }
                name.clone()
            }
            Target::NewDatabase => String::new(),
        };
        let mut state = TextInputState::with_text(name);
        state.select_all();
        self.name_prompt = NamePrompt {
            ask: Some((id, target)),
            name: state,
            error: None,
        };
    }

    pub(super) fn submit_name(&mut self) {
        let Some((id, target)) = self.name_prompt.ask.clone() else {
            return;
        };
        let to = self.name_prompt.name.text().trim().to_owned();
        if to.is_empty() {
            self.name_prompt.error = Some("Type a name.".to_owned());
            return;
        }
        let family = self.family(id);
        let renamed = |from: &String, what: Renamed| Change::Renamed {
            from: from.clone(),
            to: to.clone(),
            what,
        };
        let (sql, change) = match &target {
            Target::Relation { name, .. } | Target::Schema(name) | Target::Database(name)
                if *name == to =>
            {
                self.name_prompt = NamePrompt::default();
                return;
            }
            Target::Relation { schema, name, kind } => (
                rename_flow::relation_rename_sql(family, *kind, schema, name, &to),
                renamed(name, Renamed::Relation(schema.clone())),
            ),
            Target::Schema(name) => (
                Some(rename_flow::rename_schema_sql(name, &to)),
                renamed(name, Renamed::Schema),
            ),
            Target::Database(name) => (
                Some(rename_flow::rename_database_sql(name, &to)),
                renamed(name, Renamed::Database),
            ),
            Target::NewDatabase => (
                Some(rename_flow::create_database_sql(family, &to)),
                Change::Created(to.clone()),
            ),
        };
        let Some(sql) = sql else {
            return;
        };
        if !self.link(id).is_online() {
            self.name_prompt.error = Some("Connect first.".to_owned());
            return;
        }
        if let Target::Database(name) = &target {
            self.leave_database(id, name);
        }
        let request = self.services.backend.execute_in(id, None, sql, CHANGE);
        self.changes.insert(request, (id, change));
        self.name_prompt = NamePrompt::default();
    }

    /// Closes the session on `name`: PostgreSQL refuses to rename or drop a
    /// database while one is open, Violet's too.
    fn leave_database(&mut self, id: ConnectionId, name: &str) {
        if let Some(session) = self.explorer.opened(id, name) {
            self.disconnect(session);
        }
    }

    pub(super) fn ask_drop_database(&mut self, connection: ConnectionId, name: &str) {
        if !matches!(self.family(connection), Family::Postgres | Family::MySql) {
            self.info("Violet deletes databases on PostgreSQL and MySQL only");
            return;
        }
        if self.own_database(connection, name) {
            self.fail(
                "Cannot delete the database Violet is connected to",
                "Point the connection at another database, then delete this one.".to_owned(),
            );
            return;
        }
        self.drop_prompt = DropPrompt {
            ask: Some(Dropping {
                connection,
                name: name.to_owned(),
                phrase: rename_flow::drop_phrase(name),
            }),
            typed: TextInputState::default(),
        };
    }

    /// Deletes the database once its phrase was typed exactly.
    pub(super) fn drop_database(&mut self) {
        let typed = self.drop_prompt.typed.text();
        let Some(ask) = self.drop_prompt.ask.take_if(|ask| ask.phrase == typed) else {
            return;
        };
        if !self.link(ask.connection).is_online() {
            self.fail("Not connected", "Connect first.".to_owned());
            return;
        }
        self.leave_database(ask.connection, &ask.name);
        let sql = rename_flow::drop_database_sql(self.family(ask.connection), &ask.name);
        let request = self
            .services
            .backend
            .execute_in(ask.connection, None, sql, CHANGE);
        self.changes
            .insert(request, (ask.connection, Change::Dropped(ask.name)));
    }

    pub(super) fn change_done(
        &mut self,
        (id, change): (ConnectionId, Change),
        result: &violet_core::Result<QueryOutput>,
    ) {
        if let Err(error) = result {
            let title = match &change {
                Change::Created(name) => format!("Could not create {name}"),
                Change::Dropped(name) => format!("Could not delete {name}"),
                Change::Renamed { from, .. } => format!("Could not rename {from}"),
            };
            self.toasts.push(error_toast(title, error.message.clone()));
            return;
        }
        if let Change::Renamed { from, to, what } = &change {
            self.renamed(id, from, to, what);
        }
        self.toasts.push_success(match change {
            Change::Created(name) => format!("Created {name}"),
            Change::Dropped(name) => format!("Deleted {name}"),
            Change::Renamed { from, to, .. } => format!("Renamed {from} to {to}"),
        });
        // Its columns and keys are known by the old name.
        if self.link(id).is_online() {
            self.refresh_connection(id);
        }
    }

    /// Data tabs open on what was renamed read it by its new name.
    fn renamed(&mut self, id: ConnectionId, from: &str, to: &str, what: &Renamed) {
        let mut stale = Vec::new();
        for tab in self
            .tabs
            .iter_mut()
            .filter(|tab| tab.connection == Some(id))
        {
            let Some(view) = &mut tab.reading.view else {
                continue;
            };
            match what {
                Renamed::Schema if view.schema == from => to.clone_into(&mut view.schema),
                Renamed::Relation(schema) if view.schema == *schema && view.relation == from => {
                    to.clone_into(&mut view.relation);
                    if tab.title == from {
                        to.clone_into(&mut tab.title);
                    }
                }
                _ => continue,
            }
            // Its diagram knows it by the old name.
            if tab.diagram.take().is_some() && tab.drawing {
                stale.push(tab.id);
            }
        }
        for tab in stale {
            self.show_table(tab, TableView::Diagram);
            self.reload_diagram(tab);
        }
    }

    // ---- the tree's keys ----------------------------------------------

    /// F2 on the node picked in the tree. Returns whether it has a name to
    /// change.
    pub(super) fn rename_node(&mut self) -> bool {
        use super::tree::NodeKey;
        let Some(key) = self.picked_node() else {
            return false;
        };
        match key {
            NodeKey::ConnectionFolder(folder) => self.ask_rename_folder(&folder),
            NodeKey::Database(parent, name, _) => self.ask_name(parent, Target::Database(name)),
            NodeKey::Schema(id, schema) if self.language(id) != Language::Redis => {
                self.ask_name(id, Target::Schema(schema));
            }
            NodeKey::Object(id, object) if object.kind == ObjectKind::Key => {
                self.ask_key(id, &object, KeyOp::Rename);
            }
            NodeKey::Object(id, object) => self.ask_name(
                id,
                Target::Relation {
                    schema: object.schema,
                    name: object.name,
                    kind: object.kind,
                },
            ),
            NodeKey::Connection(id) => self.edit_connection(id),
            _ => return false,
        }
        true
    }

    /// Delete on the node picked in the tree; each asks first.
    pub(super) fn delete_node(&mut self) -> bool {
        use super::tree::NodeKey;
        let Some(key) = self.picked_node() else {
            return false;
        };
        match key {
            NodeKey::Connection(id) => self.confirm_delete = Some(id),
            NodeKey::Database(parent, name, _) => self.ask_drop_database(parent, &name),
            NodeKey::Object(id, object) if object.kind == ObjectKind::Key => {
                self.ask_key(id, &object, KeyOp::Delete);
            }
            _ => return false,
        }
        true
    }

    pub(super) fn picked_node(&self) -> Option<super::tree::NodeKey> {
        let mut picked = self.tree_state.selected.iter();
        let node = picked.next()?;
        // Several at once have no one name.
        if picked.next().is_some() {
            return None;
        }
        self.tree.key(*node).cloned()
    }

    // ---- statistics ---------------------------------------------------

    pub(super) fn open_table_stats(&mut self, connection: ConnectionId, schema: &str, table: &str) {
        let family = self.family(connection);
        let Some(sql) = family.table_stats_query(schema, table) else {
            self.info(
                "Violet does not know this database's catalog, so it has no table statistics",
            );
            return;
        };
        let request = self
            .services
            .backend
            .execute(connection, sql, super::run::REREAD);
        self.table_stats = Some(StatsView {
            connection,
            schema: schema.to_owned(),
            table: table.to_owned(),
            family,
            request: Some(request),
            stats: Loadable::Loading,
        });
    }

    /// Whether `request` is the dialog's, and takes its answer if so.
    pub(super) fn table_stats_read(
        &mut self,
        request: RequestId,
        result: &violet_core::Result<QueryOutput>,
    ) -> bool {
        let Some(view) = self
            .table_stats
            .as_mut()
            .filter(|view| view.request == Some(request))
        else {
            return false;
        };
        view.request = None;
        view.stats = stats_flow::read(result);
        true
    }

    // ---- dialogs ------------------------------------------------------

    pub(super) fn server_dialogs(&self, cx: &mut RenderCx<'_, Self>) -> Vec<Element<Self>> {
        vec![
            self.name_dialog(cx),
            self.drop_dialog(cx),
            self.stats_dialog(cx),
        ]
    }

    fn name_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let prompt = &self.name_prompt;
        let dialog = Dialog::new("name-prompt", prompt.is_open())
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.name_prompt = NamePrompt::default();
                }
                cx.notify();
            });
        let (title, hint, verb) = match &prompt.ask {
            None => return dialog.render(cx),
            Some((_, Target::Relation { .. })) => (
                "Rename",
                "Renamed on the server. Queries and views that use the old name stop working.",
                "Rename",
            ),
            Some((_, Target::Schema(_))) => (
                "Rename schema",
                "Renamed on the server. Queries that name the old schema stop working.",
                "Rename",
            ),
            Some((_, Target::Database(_))) => (
                "Rename database",
                "Its open sessions are closed first. PostgreSQL refuses while others use it.",
                "Rename",
            ),
            Some((_, Target::NewDatabase)) => (
                "New database",
                "Created on the server with its default settings.",
                "Create",
            ),
        };
        let mut body = div().flex_col().gap(12.0).child(
            Input::new("name-text", &prompt.name, |shell: &mut Self| {
                &mut shell.name_prompt.name
            })
            .placeholder("Name")
            .invalid(prompt.error.is_some())
            .on_submit(|shell: &mut Self, _, cx| {
                shell.submit_name();
                cx.notify();
            })
            .render(cx),
        );
        if let Some(error) = &prompt.error {
            body = body.child(Callout::<Self>::new(CalloutKind::Error, error.clone()).render(cx));
        }
        dialog
            .initial_focus("name-text")
            .title(title)
            .description(hint)
            .child(body)
            .cancel(
                Button::new("name-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.name_prompt = NamePrompt::default();
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("name-submit", verb).on_click(|shell: &mut Self, _, cx| {
                    shell.submit_name();
                    cx.notify();
                }),
            )
            .render(cx)
    }

    fn drop_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let prompt = &self.drop_prompt;
        let dialog = Dialog::new("drop-database", prompt.ask.is_some())
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.drop_prompt = DropPrompt::default();
                }
                cx.notify();
            });
        let Some(ask) = &prompt.ask else {
            return dialog.render(cx);
        };
        let phrase = ask.phrase.clone();
        let body = div()
            .flex_col()
            .gap(12.0)
            .child(text("Type this to confirm:").text_color(cx.theme().muted_foreground))
            .child(
                div()
                    .gap(8.0)
                    .items_center()
                    .child(text(ask.phrase.clone()).font_family(higanbana_gpui::element::CODE_FONT))
                    .child(
                        Button::new("drop-copy", "Copy")
                            .variant(Variant::Ghost)
                            .size(ComponentSize::Sm)
                            .icon(icon("copy"))
                            .on_click(move |shell: &mut Self, _, cx| {
                                shell.copy_text(&phrase, cx);
                                cx.notify();
                            })
                            .render(cx),
                    ),
            )
            .child(
                Input::new("drop-text", &prompt.typed, |shell: &mut Self| {
                    &mut shell.drop_prompt.typed
                })
                .placeholder(ask.phrase.clone())
                .on_change(|_: &mut Self, _, cx| cx.notify())
                .on_submit(|shell: &mut Self, _, cx| {
                    shell.drop_database();
                    cx.notify();
                })
                .render(cx),
            );
        dialog
            .initial_focus("drop-text")
            .title(format!("Delete database {}", ask.name))
            .description(
                "Every table and row in it is gone for good. Its open sessions are closed first.",
            )
            .child(body)
            .cancel(
                Button::new("drop-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.drop_prompt = DropPrompt::default();
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("drop-submit", "Delete")
                    .variant(Variant::Destructive)
                    .disabled(prompt.typed.text() != ask.phrase)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.drop_database();
                        cx.notify();
                    }),
            )
            .render(cx)
    }

    fn stats_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("table-stats", self.table_stats.is_some())
            .size(DialogSize::Lg)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.table_stats = None;
                }
                cx.notify();
            });
        let Some(view) = &self.table_stats else {
            return dialog.render(cx);
        };
        let theme = cx.theme().clone();
        let mut body = div().flex_col().gap(8.0);
        match &view.stats {
            Loadable::Idle | Loadable::Loading => {
                body = body.child(text("Reading…").text_color(theme.muted_foreground));
            }
            Loadable::Failed(message) => {
                body = body.child(text(message.clone()).text_color(theme.destructive));
            }
            Loadable::Ready(stats) => {
                for (name, value) in stats_flow::facts(stats) {
                    body = body.child(
                        div()
                            .gap(6.0)
                            .child(text(format!("{name}:")).text_color(theme.muted_foreground))
                            .child(text(value)),
                    );
                }
                body = body.child(indexes(stats, &theme));
            }
        }
        for gap in view.family.stats_gaps() {
            body = body.child(
                text(*gap)
                    .text_size(11.5)
                    .text_color(super::theme::dim(&theme)),
            );
        }
        let again = Button::new("stats-again", "Read again")
            .variant(Variant::Secondary)
            .icon(icon("refresh-cw"))
            .on_click(|shell: &mut Self, _, cx| {
                if let Some(view) = shell.table_stats.take() {
                    shell.open_table_stats(view.connection, &view.schema, &view.table);
                }
                cx.notify();
            });
        dialog
            .title(view.table.clone())
            .description(view.schema.clone())
            .child(scroll("stats-body").max_h(420.0).child(body))
            .secondary(again)
            .primary(
                Button::new("stats-close", "Close").on_click(|shell: &mut Self, _, cx| {
                    shell.table_stats = None;
                    cx.notify();
                }),
            )
            .render(cx)
    }
}

/// A table's indexes, the ones nobody reads marked.
fn indexes(stats: &TableStats, theme: &higanbana_gpui::Theme) -> Element<Shell> {
    if stats.indexes.is_empty() {
        return text("No indexes.").text_color(super::theme::dim(theme));
    }
    let mut list = div()
        .flex_col()
        .gap(6.0)
        .pt(4.0)
        .child(text("Indexes").font_weight(600));
    let idle = stats.unused().len();
    if idle > 0 {
        list = list
            .child(
                text(format!("{idle} of {} never read", stats.indexes.len()))
                    .text_color(theme.warning),
            )
            .child(
                text(stats_flow::UNUSED)
                    .text_size(11.5)
                    .text_color(super::theme::dim(theme)),
            );
    }
    for index in &stats.indexes {
        let unused = index.scans == Some(0.0);
        let mut row = div().gap(8.0).items_center().child(
            text(index.name.clone())
                .font_family(higanbana_gpui::element::CODE_FONT)
                .text_color(if unused {
                    theme.warning
                } else {
                    theme.foreground
                }),
        );
        if let Some(scans) = index.scans {
            row = row.child(text(format!("{scans:.0} scans")).text_color(theme.muted_foreground));
        }
        if let Some(size) = index.bytes {
            row = row.child(text(bytes(size)).text_color(super::theme::dim(theme)));
        }
        list = list.child(row);
    }
    list
}
