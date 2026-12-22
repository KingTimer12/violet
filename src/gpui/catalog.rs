//! What the shell loads of each connection's catalog: schemas and objects
//! for the tree, columns and foreign keys for Ask AI and the agent. The
//! state is the egui one (`ui::state::Explorer`).

use std::collections::hash_map::Entry;
use std::time::Instant;

use higanbana_gpui::prelude::*;
use violet_core::{ConnectionId, ConnectionProfile, DbObject, Language};

use super::{Shell, error_toast};
use crate::completion::{self, Need};
use crate::ui::mcp_flow::{EditorText, Workbench};
use crate::ui::state::{Explorer, LoadKey, Loadable};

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
        // Open `public` the first time, as the egui tree does.
        let first = !matches!(self.explorer.schemas.get(&id), Some(Loadable::Ready(_)))
            && matches!(&result, Ok(schemas) if schemas.iter().any(|s| s == "public"));
        self.explorer
            .schemas
            .insert(id, Loadable::from_result(result));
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
        let tab = self.tabs.get(self.active)?;
        Some(EditorText {
            title: &tab.title,
            name: tab.title.clone(),
            connection: tab.connection.or(self.selected),
            sql: tab.editor.text(),
            selection: tab.editor.selection(),
        })
    }
}
