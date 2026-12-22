//! Answers the agent's MCP tool calls (`crate::mcp`) from what Violet
//! knows: its connections, the catalog the tree loads, and the open editor.
//! Catalog data not loaded yet is loaded as completion would; no tool reads
//! rows or runs a statement.

use std::fmt::Write as _;
use std::ops::Range;
use std::time::{Duration, Instant};

use serde_json::Value;
use violet_core::{ConnectionId, ConnectionProfile, Language};

use super::VioletApp;
use super::state::{ConnectionCatalog, Explorer, Link};
use crate::completion::{Catalog, Need};
use crate::mcp::Call;

/// How long a call waits for the catalog before answering with what is
/// loaded.
const WAIT: Duration = Duration::from_secs(20);

/// A call waiting for the catalog.
pub struct Pending {
    call: Call,
    since: Instant,
}

impl Pending {
    pub fn new(call: Call) -> Self {
        Self {
            call,
            since: Instant::now(),
        }
    }
}

/// A tool's answer: done, or waiting for these to load.
pub enum Answer {
    Done(Result<String, String>),
    Loading(ConnectionId, Vec<Need>, String),
}

/// The editor in front, as the agent and Ask AI see it.
pub struct EditorText<'a> {
    pub title: &'a str,
    /// Its file, or its title when it has none.
    pub name: String,
    pub connection: Option<ConnectionId>,
    pub sql: &'a str,
    pub selection: Range<usize>,
}

/// Answers the calls that can be answered. The rest wait for the catalog,
/// up to [`WAIT`]: returns them, and what to load for them.
pub fn answer_tools(
    bench: &impl Workbench,
    pending: Vec<Pending>,
) -> (Vec<Pending>, Vec<(ConnectionId, Vec<Need>)>) {
    let mut waiting = Vec::new();
    let mut loads = Vec::new();
    for pending in pending {
        let answer = match bench.tool(&pending.call.tool, &pending.call.arguments) {
            Answer::Done(answer) => answer,
            Answer::Loading(id, needs, partial) => {
                if pending.since.elapsed() < WAIT {
                    loads.push((id, needs));
                    waiting.push(pending);
                    continue;
                }
                Ok(format!(
                    "{partial}\n(Some of the catalog did not load in time; this is what \
                     Violet has.)"
                ))
            }
        };
        let _ = pending.call.reply.send(answer);
    }
    (waiting, loads)
}

impl Workbench for VioletApp {
    fn explorer(&self) -> &Explorer {
        &self.explorer
    }

    fn profiles(&self) -> &[ConnectionProfile] {
        self.profiles.all()
    }

    fn profile_name(&self, id: ConnectionId) -> String {
        self.profile_name(id)
    }

    fn driver_name(&self, id: ConnectionId) -> String {
        self.driver_name(id)
    }

    fn language(&self, id: ConnectionId) -> Language {
        self.language(id)
    }

    fn search_path(&self, id: ConnectionId) -> Vec<String> {
        self.search_path(id)
    }

    fn editor(&self) -> Option<EditorText<'_>> {
        let tab = self.workspace.active().filter(|tab| tab.data().is_none())?;
        Some(EditorText {
            title: &tab.title,
            name: tab
                .file
                .as_ref()
                .map_or_else(|| tab.title.clone(), |file| file.path.display().to_string()),
            connection: tab.connection,
            sql: &tab.sql,
            selection: tab.selection.clone(),
        })
    }
}

/// What an interface knows of its connections and editors, and what the
/// agent and Ask AI are told from it: names and types, never rows.
pub trait Workbench {
    fn explorer(&self) -> &Explorer;
    fn profiles(&self) -> &[ConnectionProfile];
    fn profile_name(&self, id: ConnectionId) -> String;
    /// The name of a connection's driver, such as `PostgreSQL`.
    fn driver_name(&self, id: ConnectionId) -> String;
    fn language(&self, id: ConnectionId) -> Language;
    /// Schemas whose objects need no qualifier on a connection.
    fn search_path(&self, id: ConnectionId) -> Vec<String>;
    /// The active SQL editor.
    fn editor(&self) -> Option<EditorText<'_>>;

    /// The schemas a model is told about, as loaded in the tree.
    fn schema_for_ai(&self, id: ConnectionId) -> crate::ai::Schema {
        let catalog = ConnectionCatalog {
            explorer: self.explorer(),
            id: Some(id),
        };
        let schemas =
            crate::ai::schemas_to_describe(self.search_path(id), Catalog::schemas(&catalog));
        crate::ai::describe(&catalog, &schemas, self.language(id) == Language::Sql)
    }

    /// The server's product and version, or its driver's name.
    fn product(&self, id: Option<ConnectionId>) -> String {
        match id.map(|id| (id, self.explorer().link(id))) {
            None => "a SQL database".to_owned(),
            Some((_, Link::Online(server))) => server.version.clone(),
            Some((id, _)) => self.driver_name(id),
        }
    }

    fn tool(&self, tool: &str, arguments: &Value) -> Answer {
        let argument = |name: &str| {
            arguments
                .get(name)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        };
        match tool {
            "list_connections" => Answer::Done(Ok(self.list_connections())),
            "get_editor" => Answer::Done(self.editor_for_agent()),
            "describe_schema" => match self.tool_connection(argument("connection")) {
                Ok(id) => self.describe_schema_tool(id, argument("schema")),
                Err(error) => Answer::Done(Err(error)),
            },
            "describe_table" => match (
                self.tool_connection(argument("connection")),
                argument("table"),
            ) {
                (Ok(id), Some(table)) => self.describe_table_tool(id, argument("schema"), table),
                (Err(error), _) => Answer::Done(Err(error)),
                (_, None) => Answer::Done(Err("table is missing".to_owned())),
            },
            _ => Answer::Done(Err(format!("no tool {tool}"))),
        }
    }

    fn active_connection(&self) -> Option<ConnectionId> {
        self.editor().and_then(|editor| editor.connection)
    }

    fn list_connections(&self) -> String {
        let explorer = self.explorer();
        let active = self
            .active_connection()
            .map(|id| explorer.opened.get(&id).map_or(id, |(parent, _)| *parent));
        let mut text = String::new();
        for profile in self.profiles() {
            let state = match self.explorer().link(profile.id) {
                Link::Online(server) => format!(
                    "connected: {}, database {}",
                    server.version, server.database
                ),
                Link::Connecting => "connecting".to_owned(),
                Link::Offline | Link::Failed(_) => "not connected".to_owned(),
            };
            let _ = write!(
                text,
                "- {} ({}; {state})",
                profile.name,
                self.driver_name(profile.id)
            );
            if active == Some(profile.id) {
                text.push_str(" [the active editor's]");
            }
            text.push('\n');
        }
        if text.is_empty() {
            text.push_str("The user has no saved connections.");
        }
        text
    }

    /// The connection named, else the active editor's; connected.
    fn tool_connection(&self, name: Option<&str>) -> Result<ConnectionId, String> {
        let id = match name {
            Some(name) => self
                .profiles()
                .iter()
                .find(|profile| profile.name.eq_ignore_ascii_case(name))
                .map(|profile| profile.id)
                .ok_or_else(|| {
                    format!("No connection is named \"{name}\"; see list_connections.")
                })?,
            None => self
                .active_connection()
                .ok_or("The active editor has no connection; name one from list_connections.")?,
        };
        if self.explorer().link(id).is_online() {
            Ok(id)
        } else {
            Err(format!(
                "\"{}\" is not connected. Ask the user to connect it in Violet; its schema \
                 is not known until then.",
                self.profile_name(id)
            ))
        }
    }

    fn describe_schema_tool(&self, id: ConnectionId, schema: Option<&str>) -> Answer {
        let catalog = ConnectionCatalog {
            explorer: self.explorer(),
            id: Some(id),
        };
        let all = catalog.schemas();
        let schemas = match schema {
            Some(schema) => match all.iter().find(|name| name.eq_ignore_ascii_case(schema)) {
                Some(name) => vec![name.clone()],
                None if all.is_empty() => vec![schema.to_owned()],
                None => {
                    return Answer::Done(Err(format!(
                        "No schema \"{schema}\". The connection has: {}",
                        all.join(", ")
                    )));
                }
            },
            None => crate::ai::schemas_to_describe(self.search_path(id), all),
        };
        let described = crate::ai::describe(&catalog, &schemas, self.language(id) == Language::Sql);
        let mut text = format!("{} ({})\n", self.profile_name(id), self.product(Some(id)));
        if !all.is_empty() {
            let _ = writeln!(text, "All schemas: {}", all.join(", "));
        }
        text.push_str(&described.text);
        if described.needs.is_empty() {
            Answer::Done(Ok(text))
        } else {
            Answer::Loading(id, described.needs, text)
        }
    }

    fn describe_table_tool(&self, id: ConnectionId, schema: Option<&str>, table: &str) -> Answer {
        let catalog = ConnectionCatalog {
            explorer: self.explorer(),
            id: Some(id),
        };
        let schemas = match schema {
            Some(schema) => vec![schema.to_owned()],
            None => crate::ai::schemas_to_describe(self.search_path(id), catalog.schemas()),
        };
        // The table, in the first schema that has it.
        let mut needs = Vec::new();
        let mut found = None;
        for name in &schemas {
            match catalog.objects(name) {
                Some(objects) => {
                    if let Some(object) = objects
                        .iter()
                        .find(|object| object.name.eq_ignore_ascii_case(table))
                    {
                        found = Some((name.clone(), object));
                        break;
                    }
                }
                None => needs.push(Need::Objects(name.clone())),
            }
        }
        let Some((schema, object)) = found else {
            if needs.is_empty() {
                return Answer::Done(Err(format!(
                    "No table or view \"{table}\" in {}.",
                    schemas.join(", ")
                )));
            }
            return Answer::Loading(id, needs, format!("\"{table}\" was not found yet."));
        };
        let columns = catalog.columns(&schema, &object.name);
        let keys = catalog.foreign_keys(&schema);
        let sql = self.language(id) == Language::Sql;
        let mut needs = Vec::new();
        if columns.is_none() {
            needs.push(Need::Columns(schema.clone(), object.name.clone()));
        }
        if sql && keys.is_none() {
            needs.push(Need::ForeignKeys(schema.clone()));
        }
        let mut text = format!("{:?} {schema}.{}", object.kind, object.name);
        if let Some(rows) = object.estimated_rows.filter(|rows| *rows >= 0) {
            let _ = write!(text, ", about {rows} rows");
        }
        if let Some(comment) = &object.comment {
            let _ = write!(text, " -- {comment}");
        }
        text.push('\n');
        for column in columns.unwrap_or_default() {
            let _ = write!(text, "  {} {}", column.name, column.data_type);
            if column.primary_key {
                text.push_str(" PRIMARY KEY");
            }
            if !column.nullable {
                text.push_str(" NOT NULL");
            }
            if let Some(default) = &column.default {
                let _ = write!(text, " DEFAULT {default}");
            }
            if let Some(comment) = &column.comment {
                let _ = write!(text, " -- {comment}");
            }
            text.push('\n');
        }
        for key in keys.unwrap_or_default() {
            let from = key.table.eq_ignore_ascii_case(&object.name);
            let to = key.ref_table.eq_ignore_ascii_case(&object.name)
                && key.ref_schema.eq_ignore_ascii_case(&schema);
            if from || to {
                let _ = writeln!(
                    text,
                    "  foreign key {}.{}({}) -> {}.{}({})",
                    key.schema,
                    key.table,
                    key.columns.join(", "),
                    key.ref_schema,
                    key.ref_table,
                    key.ref_columns.join(", ")
                );
            }
        }
        if needs.is_empty() {
            Answer::Done(Ok(text))
        } else {
            Answer::Loading(id, needs, text)
        }
    }

    /// The active editor for the agent: its text and selection, with
    /// passwords hidden, and its connection.
    fn editor_for_agent(&self) -> Result<String, String> {
        let tab = self.editor().ok_or("No SQL editor is open.")?;
        let language = tab.connection.map_or(Language::Sql, |id| self.language(id));
        let mut text = format!("Editor \"{}\"", tab.title);
        match tab.connection {
            Some(id) => {
                let _ = write!(text, " on the connection \"{}\"", self.profile_name(id));
                if let Link::Online(server) = self.explorer().link(id) {
                    let _ = write!(text, " ({}, database {})", server.version, server.database);
                }
            }
            None => text.push_str(" with no connection"),
        }
        let body = crate::lang::redact_secrets(language, tab.sql);
        let _ = write!(text, ":\n```\n{body}\n```\n");
        if let Some(selected) = tab
            .sql
            .get(tab.selection.clone())
            .filter(|selected| !selected.trim().is_empty())
        {
            let selected = crate::lang::redact_secrets(language, selected);
            let _ = write!(text, "Selected:\n```\n{selected}\n```\n");
        }
        Ok(text)
    }
}
