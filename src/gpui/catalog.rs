//! What the shell loads of each connection's catalog: schemas and objects
//! for the tree, columns and foreign keys for Ask AI and the agent. The
//! state is `ui::state::Explorer`.

use std::collections::hash_map::Entry;
use std::time::Instant;

use higanbana_gpui::prelude::*;
use violet_app::{CachePolicy, ExecOptions};
use violet_core::{ConnectionId, ConnectionProfile, DbObject, Language, QueryOutput};

use super::tree::NodeKey;
use super::{Shell, error_toast};
use crate::completion::{self, Need};
use crate::ui::mcp_flow::{EditorText, Workbench};
use crate::dialect::Family;
use crate::ui::state::{Explorer, Folder, Link, LoadKey, Loadable};
use crate::ui::{catalog_flow, script_flow};

impl Shell {
    pub(super) fn schemas_listed(
        &mut self,
        id: ConnectionId,
        result: violet_core::Result<Vec<String>>,
    ) {
        if let Err(error) = &result {
            self.toasts.push(error_toast(
                "Schemas could not be listed",
                error.to_string(),
            ));
        }
        // Open `public` the first time.
        let first = !matches!(self.explorer.schemas.get(&id), Some(Loadable::Ready(_)))
            && matches!(&result, Ok(schemas) if schemas.iter().any(|s| s == "public"));
        // MySQL shows the objects of a session's one database straight away.
        let inline = match &result {
            Ok(schemas) if self.family(id) == Family::MySql => match &schemas[..] {
                [database] => Some(database.clone()),
                _ => None,
            },
            _ => None,
        };
        self.explorer
            .schemas
            .insert(id, Loadable::from_result(result));
        if let Some(database) = inline
            && !self.explorer.objects.contains_key(&(id, database.clone()))
        {
            self.load_objects(id, database);
        }
        // A key-value store's session opens on its own database.
        if self.language(id) == Language::Redis
            && let Link::Online(server) = self.link(id)
        {
            let own = server.database.clone();
            self.rebuild_tree();
            let nodes = self.tree.schema_nodes(id);
            if !nodes.iter().any(|node| self.tree_state.is_expanded(*node)) {
                self.expand(self.tree.schema_node(id, &own));
            }
            return;
        }
        if first {
            self.rebuild_tree();
            self.expand(self.tree.schema_node(id, "public"));
            self.load_objects(id, "public".to_owned());
        }
    }

    pub(super) fn objects_listed(
        &mut self,
        id: ConnectionId,
        schema: String,
        result: violet_core::Result<Vec<DbObject>>,
    ) {
        let error = result.as_ref().err().map(ToString::to_string);
        let wait = self.explorer.objects_loaded(
            id,
            schema.clone(),
            result.map(Into::into),
            Instant::now(),
        );
        // Said once the retries are over.
        if let (None, Some(error)) = (wait, error) {
            self.toasts.push(error_toast(
                format!("Objects of {schema} could not be listed"),
                error,
            ));
        }
    }

    pub(super) fn load_objects(&mut self, id: ConnectionId, schema: String) {
        self.explorer.objects_loading(id, schema.clone());
        self.services.backend.load_objects(id, schema);
    }

    /// Lists a relation's columns, unless they are listed or on their way.
    pub(super) fn load_columns(&mut self, id: ConnectionId, schema: &str, relation: &str) {
        let key = (id, schema.to_owned(), relation.to_owned());
        if matches!(
            self.explorer.columns.get(&key),
            Some(Loadable::Loading | Loadable::Ready(_))
        ) {
            return;
        }
        self.explorer.columns.insert(key, Loadable::Loading);
        self.services
            .backend
            .load_columns(id, schema.to_owned(), relation.to_owned());
    }

    /// Lists the databases on `id`'s server, when the connection shows them
    /// all; those listed stay on show meanwhile.
    pub(super) fn load_databases(&mut self, id: ConnectionId) {
        let shows = self.services.profiles.get(id).is_some_and(|profile| {
            profile.show_all_databases
                && self
                    .services
                    .backend
                    .registry()
                    .get(&profile.driver)
                    .is_some_and(|driver| driver.info().capabilities.databases)
        });
        if !shows {
            self.explorer.databases.remove(&id);
            return;
        }
        let databases = self.explorer.databases.entry(id).or_default();
        if !matches!(databases, Loadable::Ready(_)) {
            *databases = Loadable::Loading;
        }
        self.services.backend.load_databases(id);
    }

    /// Opens `database` of connection `parent`: its own is the connection's
    /// session, any other gets a session of its own.
    pub(super) fn open_database(&mut self, parent: ConnectionId, database: &str) {
        let Some(id) = self.database_session(parent, database) else {
            return;
        };
        self.connect(id);
        self.expand(self.tree.database_node(parent, database));
    }

    pub(super) fn database_session(
        &mut self,
        parent: ConnectionId,
        database: &str,
    ) -> Option<ConnectionId> {
        script_flow::database_session(
            &self.services.profiles,
            &mut self.explorer,
            parent,
            database,
        )
    }

    /// Lists the triggers, roles or extensions of `id`'s database.
    pub(super) fn load_folder(&mut self, id: ConnectionId, folder: Folder) {
        let Some(sql) = catalog_flow::folder_sql(self.family(id), folder) else {
            return;
        };
        if !self.link(id).is_online() {
            return;
        }
        self.explorer.folders.insert((id, folder), Loadable::Loading);
        let options = ExecOptions {
            cache: CachePolicy::Refresh,
            page: None,
        };
        let request = self.services.backend.execute(id, sql.to_owned(), options);
        self.folder_requests.insert(request, (id, folder));
    }

    pub(super) fn folder_read(
        &mut self,
        (id, folder): (ConnectionId, Folder),
        result: violet_core::Result<QueryOutput>,
    ) {
        // Disconnected meanwhile: it is listed again on the next session.
        if self.link(id).is_online() {
            self.explorer
                .folders
                .insert((id, folder), catalog_flow::folder_loaded(folder, result));
        }
    }

    /// Loads what the open nodes of the tree show and nobody asked for yet:
    /// a refresh or a reconnection drops it while they stay open.
    pub(super) fn load_open_nodes(&mut self) {
        let open: Vec<NodeKey> = self
            .tree_state
            .expanded()
            .iter()
            .filter_map(|node| self.tree.key(*node))
            .filter(|key| key.connection().is_some_and(|id| self.link(id).is_online()))
            .cloned()
            .collect();
        for key in open {
            match key {
                NodeKey::Schema(id, schema) if self.language(id) == Language::Redis => {
                    if !self.explorer.keys.contains_key(&(id, schema.clone())) {
                        self.load_keys(id, &schema, false);
                    }
                }
                NodeKey::Schema(id, schema)
                    if !self.explorer.objects.contains_key(&(id, schema.clone())) =>
                {
                    self.load_objects(id, schema);
                }
                NodeKey::Folder(id, folder)
                    if !self.explorer.folders.contains_key(&(id, folder)) =>
                {
                    self.load_folder(id, folder);
                }
                NodeKey::Object(id, object)
                    if object.kind.is_relation()
                        && !self.explorer.columns.contains_key(&(
                            id,
                            object.schema.clone(),
                            object.name.clone(),
                        )) =>
                {
                    self.load_columns(id, &object.schema, &object.name);
                }
                _ => {}
            }
        }
    }

    /// Lists a schema's objects again, and the columns of the tables open in
    /// the tree, which stay on show meanwhile.
    pub(super) fn refresh_schema(&mut self, id: ConnectionId, schema: &str) {
        self.load_objects(id, schema.to_owned());
        let open: Vec<String> = self
            .tree_state
            .expanded()
            .iter()
            .filter_map(|node| match self.tree.key(*node) {
                Some(NodeKey::Object(owner, object))
                    if *owner == id && object.schema == schema && object.kind.is_relation() =>
                {
                    Some(object.name.clone())
                }
                _ => None,
            })
            .collect();
        for relation in open {
            self.services
                .backend
                .load_columns(id, schema.to_owned(), relation);
        }
        self.rebuild_tree();
    }

    /// What F5 reads again on the tree: the node picked, and no more.
    pub(super) fn refresh_node(&mut self) {
        let Some(key) = self.picked_node() else {
            return;
        };
        if !key.connection().is_some_and(|id| self.link(id).is_online()) {
            return;
        }
        match key {
            NodeKey::Connection(id)
            | NodeKey::Database(_, _, Some(id))
            | NodeKey::HiddenDatabases(id)
            | NodeKey::Folder(id, Folder::Schemas) => self.refresh_connection(id),
            NodeKey::Folder(id, folder)
            | NodeKey::Item(id, folder, _)
            | NodeKey::Nothing(id, folder) => {
                self.load_folder(id, folder);
                self.rebuild_tree();
            }
            NodeKey::Schema(id, schema)
            | NodeKey::Group(id, schema, _)
            | NodeKey::MatchKeys(id, schema)
            | NodeKey::NoKeys(id, schema)
            | NodeKey::MoreKeys(id, schema)
            | NodeKey::Column(id, schema, ..) => self.refresh_names(id, &schema),
            NodeKey::Object(id, object) => self.refresh_names(id, &object.schema),
            NodeKey::Database(..)
            | NodeKey::ConnectionFolder(_)
            | NodeKey::Scripts(..)
            | NodeKey::ScriptFolder(_)
            | NodeKey::Script(_) => {}
        }
    }

    /// Lists again what a schema holds: its objects, or its keys.
    fn refresh_names(&mut self, id: ConnectionId, schema: &str) {
        if self.language(id) == Language::Redis {
            self.load_keys(id, schema, false);
            self.rebuild_tree();
        } else {
            self.refresh_schema(id, schema);
        }
    }

    /// What F5 reads again outside the tree: the active tab's rows, and the
    /// tree under the database it is on.
    pub(super) fn refresh_here(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let (id, connection) = (tab.id, tab.connection);
        if tab.diagram.is_some() {
            self.reload_diagram(id);
            return;
        }
        let schema = tab.reading.view.as_ref().map(|view| view.schema.clone());
        if schema.is_some() || tab.reading.ran.is_some() {
            self.refresh_rows(id);
        }
        let Some(connection) = connection.filter(|id| self.link(*id).is_online()) else {
            return;
        };
        match schema {
            Some(schema) => self.refresh_names(connection, &schema),
            None => self.refresh_connection(connection),
        }
    }

    /// Reloads a connection's schemas and the objects of those listed, which
    /// stay on show meanwhile. Columns and foreign keys load again when
    /// something needs them.
    pub(super) fn refresh_connection(&mut self, id: ConnectionId) {
        self.explorer.columns.retain(|(owner, ..), _| *owner != id);
        self.explorer.indexes.retain(|(owner, ..), _| *owner != id);
        self.explorer.hint_rev += 1;
        self.explorer
            .foreign_keys
            .retain(|(owner, _), _| *owner != id);
        // Keys list again when the editor asks for them.
        self.explorer.keys.retain(|(owner, _), _| *owner != id);
        self.explorer
            .key_matches
            .retain(|(owner, ..), _| *owner != id);
        self.explorer.folders.retain(|(owner, _), _| *owner != id);
        self.load_databases(id);
        self.services.backend.load_schemas(id);
        let listed: Vec<String> = self
            .explorer
            .objects
            .keys()
            .filter(|(owner, _)| *owner == id)
            .map(|(_, schema)| schema.clone())
            .collect();
        for schema in listed {
            self.services.backend.load_objects(id, schema);
        }
    }

    /// Loads what `needs` lists, unless it is loaded or on its way.
    pub(super) fn load_needs(&mut self, id: ConnectionId, needs: Vec<Need>) {
        if !self.link(id).is_online() {
            return;
        }
        for need in needs {
            match need {
                Need::Objects(schema) => {
                    if !self.explorer.objects.contains_key(&(id, schema.clone())) {
                        self.load_objects(id, schema);
                    }
                }
                Need::Columns(schema, relation) => {
                    let key = (id, schema.clone(), relation.clone());
                    if let Entry::Vacant(entry) = self.explorer.columns.entry(key) {
                        entry.insert(Loadable::Loading);
                        self.services.backend.load_columns(id, schema, relation);
                    }
                }
                Need::ForeignKeys(schema) => {
                    let key = (id, schema.clone());
                    if let Entry::Vacant(entry) = self.explorer.foreign_keys.entry(key) {
                        entry.insert(Loadable::Loading);
                        self.services.backend.load_foreign_keys(id, schema);
                    }
                }
                Need::Keys(schema) => {
                    let keys = self.explorer.keys.entry((id, schema.clone())).or_default();
                    if !keys.listed && !keys.loading {
                        keys.loading = true;
                        let glob = keys.glob();
                        self.services.backend.load_entries(id, schema, glob, None);
                    }
                }
                Need::KeysMatching(schema, prefix) => {
                    let key = (id, schema.clone(), prefix.clone());
                    if let Entry::Vacant(entry) = self.explorer.key_matches.entry(key) {
                        entry.insert(Loadable::Loading);
                        let glob = completion::key_glob(&prefix);
                        self.services.backend.match_keys(
                            id,
                            schema,
                            prefix,
                            glob,
                            completion::KEY_LOOKUP,
                        );
                    }
                }
            }
        }
    }

    /// Has the loads that failed asked again once their wait is over.
    pub(super) fn schedule_retries(&mut self, cx: &mut EventCx) {
        if let Some(wait) = self.explorer.retries.next_due(Instant::now()) {
            cx.spawn_timer(wait, |shell: &mut Self, cx| shell.retry_loads(cx));
        }
    }

    fn retry_loads(&mut self, cx: &mut EventCx) {
        for key in self.explorer.retries.due(Instant::now()) {
            if !self.link(key.owner()).is_online() {
                self.explorer.abandon(key, "not connected");
                self.rebuild_tree();
                cx.notify();
                continue;
            }
            let backend = &self.services.backend;
            match key {
                LoadKey::Objects(id, schema) => backend.load_objects(id, schema),
                LoadKey::Columns(id, schema, relation) => {
                    backend.load_columns(id, schema, relation);
                }
                LoadKey::ForeignKeys(id, schema) => backend.load_foreign_keys(id, schema),
            }
        }
        self.schedule_retries(cx);
    }
}

impl Workbench for Shell {
    fn explorer(&self) -> &Explorer {
        &self.explorer
    }

    fn profiles(&self) -> &[ConnectionProfile] {
        self.services.profiles.all()
    }

    fn profile_name(&self, id: ConnectionId) -> String {
        self.name(id)
    }

    fn driver_name(&self, id: ConnectionId) -> String {
        self.profile(id)
            .and_then(|profile| self.services.backend.registry().get(&profile.driver))
            .map_or_else(
                || "a SQL database".to_owned(),
                |driver| driver.info().name.clone(),
            )
    }

    fn language(&self, id: ConnectionId) -> Language {
        self.language(id)
    }

    fn search_path(&self, id: ConnectionId) -> Vec<String> {
        self.explorer.search_path(id, self.family(id))
    }

    fn editor(&self) -> Option<EditorText<'_>> {
        let tab = self
            .tabs
            .get(self.active)
            .filter(|tab| tab.is_editor())?;
        Some(EditorText {
            title: &tab.title,
            name: tab.title.clone(),
            connection: tab.connection.or(self.selected),
            sql: tab.editor.text(),
            selection: tab.editor.selection(),
        })
    }
}
