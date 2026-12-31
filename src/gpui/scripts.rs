//! Saving editors as scripts, opening them again, and the folders they are
//! kept in. Where a script goes and what moves with it are
//! `ui::script_flow`'s.

use std::path::PathBuf;

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, Component, Dialog, DialogSize, DropdownMenu, Input, MenuItem,
    NodeId, TextArea, Variant,
};
use higanbana_gpui::prelude::*;
use violet_core::ConnectionId;
use violet_storage::{RevisionNote, scripts};

use super::tree::NodeKey;
use super::{Shell, Tab, error_toast, keys};
use crate::ui::revisions_flow::performance;
use crate::ui::script_flow::{self, script_title, target_name};
use crate::ui::shortcuts::Command;
use crate::ui::workspace::ScriptFile;

/// What the prompt asks for.
enum Ask {
    /// The name of a script saved for the first time, and where it goes.
    Name { tab: u64, target: String },
    /// A comment to keep with the version being saved.
    Comment { tab: u64 },
    /// A new folder inside `parent` of a database's scripts.
    Folder {
        connection: ConnectionId,
        database: String,
        parent: String,
    },
    /// A new folder of connections inside `parent`.
    ConnectionFolder { parent: String },
    /// Another name for a folder of connections.
    RenameFolder { from: String },
}

/// The dialog that asks for names and comments, always in the shell.
#[derive(Default)]
pub struct ScriptPrompt {
    ask: Option<Ask>,
    pub(super) name: TextInputState,
    pub(super) comment: RichTextState,
    pub(super) error: Option<String>,
}

impl ScriptPrompt {
    pub const fn is_open(&self) -> bool {
        self.ask.is_some()
    }
}

/// Tabs closing whose scripts have changes not saved to their files.
pub struct CloseConfirm {
    pub(super) tabs: Vec<u64>,
    /// Whether the window closes, rather than the tabs.
    pub(super) quit: bool,
}

/// What to do with the unsaved changes of what is closing.
#[derive(Clone, Copy)]
pub enum CloseAnswer {
    Save,
    Discard,
}

/// A menu item that closes tabs `ids`, asking once about unsaved scripts.
fn close_item(label: &'static str, ids: Vec<u64>) -> MenuItem<Shell> {
    let none = ids.is_empty();
    MenuItem::action(label, move |shell: &mut Shell, _| {
        shell.ask_close_all(&ids);
    })
    .disabled(none)
}

impl Tab {
    /// Whether the script has changes its file does not.
    pub(super) fn unsaved(&self) -> bool {
        self.file
            .as_ref()
            .is_some_and(|file| file.saved != self.editor.text())
    }
}

impl Shell {
    pub(super) fn fail(&mut self, title: &'static str, why: String) {
        self.toasts.push(error_toast(title, why));
    }

    pub(super) fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub(super) fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    /// The tab open on the script at `path`.
    pub(super) fn script_tab(&self, path: &std::path::Path) -> Option<u64> {
        self.tabs
            .iter()
            .find(|tab| tab.file.as_ref().is_some_and(|file| file.path == path))
            .map(|tab| tab.id)
    }

    // ---- closing ------------------------------------------------------

    /// Closes a tab, or asks first when its script has unsaved changes.
    /// Returns whether it closed.
    pub(super) fn ask_close(&mut self, id: u64) -> bool {
        if !self.tab(id).is_some_and(Tab::unsaved) {
            self.close_tab_id(id);
            return true;
        }
        // "Close others" asks for each tab in turn: one question for all.
        let confirm = self.close_confirm.get_or_insert(CloseConfirm {
            tabs: Vec::new(),
            quit: false,
        });
        if !confirm.tabs.contains(&id) {
            confirm.tabs.push(id);
        }
        false
    }

    /// Closes several tabs, or none of them until the user says what
    /// becomes of their unsaved changes. Returns whether they closed.
    pub(super) fn ask_close_all(&mut self, ids: &[u64]) -> bool {
        let unsaved = |id: &u64| self.tab(*id).is_some_and(Tab::unsaved);
        if ids.iter().any(unsaved) {
            self.close_confirm = Some(CloseConfirm {
                tabs: ids.to_vec(),
                quit: false,
            });
            return false;
        }
        for id in ids {
            self.close_tab_id(*id);
        }
        true
    }

    /// The window was asked to close: with unsaved scripts it stays, and
    /// asks about them.
    pub(super) fn closes_window(&mut self, cx: &mut EventCx) -> bool {
        let tabs: Vec<u64> = self
            .tabs
            .iter()
            .filter(|tab| tab.unsaved())
            .map(|tab| tab.id)
            .collect();
        if tabs.is_empty() && self.keeps_transactions() {
            cx.notify();
            return false;
        }
        if tabs.is_empty() {
            let closes = self.keep_session(false);
            cx.notify();
            return closes;
        }
        self.close_confirm = Some(CloseConfirm { tabs, quit: true });
        cx.notify();
        false
    }

    pub(super) fn answer_close(&mut self, answer: CloseAnswer, cx: &mut EventCx) {
        let Some(confirm) = self.close_confirm.take() else {
            return;
        };
        for id in &confirm.tabs {
            if matches!(answer, CloseAnswer::Save) && self.tab(*id).is_some_and(Tab::unsaved) {
                self.save_script(*id, "");
                // One that could not be saved stays open.
                if self.tab(*id).is_some_and(Tab::unsaved) {
                    continue;
                }
            }
            if !confirm.quit {
                self.close_tab_id(*id);
            }
        }
        // Discarded, the editors reopen next time as their files are.
        let discard = matches!(answer, CloseAnswer::Discard);
        if confirm.quit
            && (discard || !self.tabs.iter().any(Tab::unsaved))
            && !self.keeps_transactions()
            && self.keep_session(discard)
        {
            cx.quit();
        }
    }

    // ---- saving -------------------------------------------------------

    /// Lists the saved scripts again.
    pub(super) fn reload_scripts(&mut self) {
        match self.services.scripts.list() {
            Ok((list, folders)) => {
                self.scripts = list;
                self.script_folders = folders;
            }
            Err(error) => self.fail("The saved scripts could not be listed", error.to_string()),
        }
        self.rebuild_tree();
    }

    /// Saves a tab to its file, or asks what to call it. `comment` is kept
    /// with this version.
    pub(super) fn save_script(&mut self, id: u64, comment: &str) {
        let Some(tab) = self.tab(id) else {
            return;
        };
        let profiles = &self.services.profiles;
        let target = |session| script_flow::script_target(profiles, &self.explorer, session);
        if let Some(file) = &tab.file {
            let moved = script_flow::follow_target(
                &self.services.scripts,
                &file.path,
                tab.connection.and_then(target),
                |connection, database| target_name(profiles, connection, database),
            );
            match moved {
                Ok(path) => self.write_script(id, path, comment),
                Err(error) => self.fail("Could not move the script", error),
            }
            return;
        }
        // A tab with no connection runs on the one selected: it is saved
        // for that one too.
        let session = tab.connection.or(self.selected);
        match session.and_then(target) {
            Some((connection, database)) => {
                self.script_prompt = ScriptPrompt {
                    name: TextInputState::with_text(tab.title.clone()),
                    ask: Some(Ask::Name {
                        tab: id,
                        target: target_name(profiles, connection, &database),
                    }),
                    ..ScriptPrompt::default()
                };
                self.script_prompt.name.select_all();
            }
            None => self.save_script_as(id),
        }
    }

    fn ask_comment(&mut self, id: u64) {
        if self.tab(id).is_some_and(|tab| tab.file.is_some()) {
            self.script_prompt = ScriptPrompt {
                ask: Some(Ask::Comment { tab: id }),
                ..ScriptPrompt::default()
            };
        } else {
            self.save_script(id, "");
        }
    }

    fn ask_folder(&mut self, connection: ConnectionId, database: String, parent: String) {
        self.script_prompt = ScriptPrompt {
            ask: Some(Ask::Folder {
                connection,
                database,
                parent,
            }),
            ..ScriptPrompt::default()
        };
    }

    pub(super) fn ask_connection_folder(&mut self, parent: &str) {
        self.script_prompt = ScriptPrompt {
            ask: Some(Ask::ConnectionFolder {
                parent: parent.to_owned(),
            }),
            ..ScriptPrompt::default()
        };
    }

    pub(super) fn ask_rename_folder(&mut self, folder: &str) {
        let name = folder.rsplit('/').next().unwrap_or(folder);
        self.script_prompt = ScriptPrompt {
            name: TextInputState::with_text(name),
            ask: Some(Ask::RenameFolder {
                from: folder.to_owned(),
            }),
            ..ScriptPrompt::default()
        };
        self.script_prompt.name.select_all();
    }

    /// Does what the prompt asked about; it stays open, saying why, when it
    /// cannot.
    pub(super) fn submit_script_prompt(&mut self) {
        let Some(ask) = self.script_prompt.ask.take() else {
            return;
        };
        let name = self.script_prompt.name.text().trim().to_owned();
        let comment = self.script_prompt.comment.text().to_owned();
        let done = match &ask {
            Ask::Name { tab, .. } => self.save_named(*tab, &name, &comment),
            Ask::Comment { tab } => {
                self.save_script(*tab, &comment);
                Ok(())
            }
            Ask::Folder {
                connection,
                database,
                parent,
            } => self.create_script_folder(*connection, database, parent, &name),
            Ask::ConnectionFolder { parent } => self.create_connection_folder(parent, &name),
            Ask::RenameFolder { from } => self.rename_connection_folder(from, &name),
        };
        match done {
            Ok(()) => self.script_prompt = ScriptPrompt::default(),
            Err(error) => {
                self.script_prompt.error = Some(error);
                self.script_prompt.ask = Some(ask);
            }
        }
    }

    fn save_named(&mut self, id: u64, name: &str, comment: &str) -> Result<(), String> {
        let Some(session) = self.tab(id).map(|tab| tab.connection.or(self.selected)) else {
            return Ok(());
        };
        if name.is_empty() {
            return Err("Type a name.".into());
        }
        let target = session.and_then(|session| {
            script_flow::script_target(&self.services.profiles, &self.explorer, session)
        });
        let Some((connection, database)) = target else {
            return Err("The connection is gone. Use Save as instead.".into());
        };
        let extension = crate::lang::extension(self.language(connection));
        let path = self
            .services
            .scripts
            .path_for(connection, &database, name, extension);
        if path.exists() && self.script_tab(&path) != Some(id) {
            return Err("A script with this name is already saved here.".into());
        }
        if let Some(tab) = self.tab_mut(id) {
            tab.connection = session;
        }
        self.write_script(id, path, comment);
        Ok(())
    }

    fn create_script_folder(
        &mut self,
        connection: ConnectionId,
        database: &str,
        parent: &str,
        name: &str,
    ) -> Result<(), String> {
        if name.is_empty() {
            return Err("Type a name.".into());
        }
        if name.contains(['/', '\\']) {
            return Err("A folder name cannot hold / or \\.".into());
        }
        let folder = if parent.is_empty() {
            name.to_owned()
        } else {
            format!("{parent}/{name}")
        };
        let store = &self.services.scripts;
        if store.folder_path(connection, database, &folder).exists() {
            return Err("There is a folder with this name here.".into());
        }
        store
            .create_folder(connection, database, &folder)
            .map_err(|error| error.to_string())?;
        self.reload_scripts();
        self.expand(self.tree.scripts_node(connection, database, parent));
        Ok(())
    }

    pub(super) fn save_script_as(&mut self, id: u64) {
        let Some(tab) = self.tab(id) else {
            return;
        };
        let language = tab
            .connection
            .or(self.selected)
            .map_or(violet_core::Language::Sql, |id| self.language(id));
        let extension = crate::lang::extension(language);
        let mut picker = rfd::FileDialog::new()
            .set_title("Save script as")
            .add_filter("Scripts", &[extension])
            .set_file_name(format!("{}.{extension}", tab.title));
        let folder = match &tab.file {
            Some(file) => file.path.parent().map(std::path::Path::to_path_buf),
            None => self.last_script_folder(),
        };
        if let Some(folder) = folder {
            picker = picker.set_directory(folder);
        }
        let Some(mut path) = picker.save_file() else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension(extension);
        }
        self.write_script(id, path, "");
    }

    fn last_script_folder(&self) -> Option<PathBuf> {
        script_flow::last_folder(&self.settings.script_folder, &self.services.scripts)
    }

    /// Writes an editor's text to `path`, which becomes its file.
    pub(super) fn write_script(&mut self, id: u64, path: PathBuf, comment: &str) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        let text = tab.editor.text();
        let note = RevisionNote {
            comment: comment.trim().to_owned(),
            performance: performance(text, &tab.origin.1, tab.measured, tab.plan_runs.last()),
        };
        let title = match script_flow::write(&self.services.scripts, &path, text, &note) {
            Ok(title) => title,
            Err(error) => {
                self.toasts
                    .push(error_toast("Could not save the script", error.to_string()));
                return;
            }
        };
        tab.title.clone_from(&title);
        self.settings.script_folder = path
            .parent()
            .map(|folder| folder.to_string_lossy().into_owned())
            .unwrap_or_default();
        tab.file = Some(ScriptFile {
            saved: text.to_owned(),
            path,
        });
        self.save_settings();
        self.reload_scripts();
        self.toasts.push_success(format!("Saved {title}"));
    }

    /// Retitles a tab; a saved script's file is renamed with it.
    pub(super) fn rename_tab(&mut self, id: u64, name: &str) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return;
        };
        if name.is_empty() {
            return;
        }
        let Some(file) = &mut tab.file else {
            name.clone_into(&mut tab.title);
            return;
        };
        match script_flow::rename_file(&self.services.scripts, &file.path, name) {
            Ok(path) => {
                tab.title = script_title(&self.services.scripts, &path);
                file.path = path;
                self.reload_scripts();
            }
            Err(error) => self.fail("Could not rename the script", error),
        }
    }

    // ---- opening ------------------------------------------------------

    pub(super) fn open_script_file(&mut self) {
        let mut picker = rfd::FileDialog::new()
            .set_title("Open script")
            .add_filter("Scripts", scripts::EXTENSIONS);
        if let Some(folder) = self.last_script_folder() {
            picker = picker.set_directory(folder);
        }
        if let Some(path) = picker.pick_file() {
            self.open_script(path);
        }
    }

    /// Opens the script at `path`, or the editor already open on it. A
    /// script of the scripts folder opens on its database; any other file
    /// on the active editor's connection.
    pub(super) fn open_script(&mut self, path: PathBuf) {
        if let Some(id) = self.script_tab(&path) {
            self.doc_tabs.select(id);
            self.resync_tabs();
            return;
        }
        let sql = match scripts::read(&path) {
            Ok(sql) => sql,
            Err(error) => {
                self.toasts
                    .push(error_toast("Could not open the script", error.to_string()));
                return;
            }
        };
        let connection = match self.services.scripts.locate(&path) {
            Some(saved) => script_flow::database_session(
                &self.services.profiles,
                &mut self.explorer,
                saved.connection,
                &saved.database,
            ),
            None => self
                .tabs
                .get(self.active)
                .and_then(|tab| tab.connection)
                .or(self.selected),
        };
        let title = script_title(&self.services.scripts, &path);
        let id = self.open_tab(connection, &sql);
        if let Some(tab) = self.tab_mut(id) {
            tab.title = title;
            tab.file = Some(ScriptFile { path, saved: sql });
        }
    }

    // ---- the tree -----------------------------------------------------

    /// Asks the server again after a failure.
    pub(super) fn retry_connection(&mut self, id: ConnectionId) {
        if self.link(id).is_online() {
            self.refresh_connection(id);
        } else {
            self.connect(id);
        }
    }

    /// Scripts or folders dropped on another node of the tree: they move to
    /// its folder. A script never leaves its database.
    pub(super) fn drop_scripts(&mut self, dragged: &[NodeId], target: NodeId) {
        let (connection, database, folder) = match self.tree.key(target) {
            Some(NodeKey::Scripts(id, _)) => (*id, None, String::new()),
            Some(NodeKey::ScriptFolder(at)) => {
                (at.connection, Some(at.database.clone()), at.folder.clone())
            }
            Some(NodeKey::Script(at)) => {
                (at.connection, Some(at.database.clone()), at.folder.clone())
            }
            _ => return,
        };
        let here = |id: ConnectionId, name: &str| {
            id == connection && database.as_deref().is_none_or(|database| database == name)
        };
        let keys: Vec<NodeKey> = dragged
            .iter()
            .filter_map(|node| self.tree.key(*node).cloned())
            .collect();
        for key in keys {
            match key {
                NodeKey::Script(script)
                    if here(script.connection, &script.database) && script.folder != folder =>
                {
                    self.move_script(&script.path, &folder);
                }
                NodeKey::ScriptFolder(from) if here(from.connection, &from.database) => {
                    self.move_script_folder(&from, &folder);
                }
                _ => {}
            }
        }
    }

    /// Moves a script to another folder of its database; an editor open on
    /// it follows.
    pub(super) fn move_script(&mut self, path: &std::path::Path, folder: &str) {
        match script_flow::move_to_folder(&self.services.scripts, path, folder) {
            Ok(Some(to)) => {
                for file in self.tabs.iter_mut().filter_map(|tab| tab.file.as_mut()) {
                    if file.path == path {
                        file.path.clone_from(&to);
                    }
                }
                self.reload_scripts();
            }
            Ok(None) => {}
            Err(error) => self.fail("Could not move the script", error),
        }
    }

    /// Moves a script folder into `parent` of its database; editors open on
    /// scripts in it follow.
    fn move_script_folder(&mut self, from: &violet_storage::ScriptFolder, parent: &str) {
        let Some(to) = violet_app::moved_folder(&from.folder, parent) else {
            return;
        };
        let store = &self.services.scripts;
        if store
            .folder_path(from.connection, &from.database, &to)
            .exists()
        {
            self.info("There is a folder with this name there");
            return;
        }
        // The nodes in it are new ones to the tree: those that were open open
        // again.
        let within = format!("{}/", from.folder);
        let open: Vec<String> = self
            .script_folders
            .iter()
            .filter(|at| at.connection == from.connection && at.database == from.database)
            .map(|at| at.folder.clone())
            .filter(|folder| *folder == from.folder || folder.starts_with(&within))
            .filter(|folder| {
                self.tree
                    .scripts_node(from.connection, &from.database, folder)
                    .is_some_and(|node| self.tree_state.is_expanded(node))
            })
            .collect();
        match store.move_folder(from.connection, &from.database, &from.folder, &to) {
            Ok((from_dir, to_dir)) => {
                for file in self.tabs.iter_mut().filter_map(|tab| tab.file.as_mut()) {
                    if let Ok(rest) = file.path.strip_prefix(&from_dir) {
                        file.path = to_dir.join(rest);
                    }
                }
                self.reload_scripts();
                for folder in open {
                    let moved = format!("{to}{}", &folder[from.folder.len()..]);
                    self.expand(
                        self.tree
                            .scripts_node(from.connection, &from.database, &moved),
                    );
                }
            }
            Err(error) => self.fail("Could not move the folder", error.to_string()),
        }
    }

    /// The context menu of a node of the scripts.
    pub(super) fn script_items(&self, key: &NodeKey) -> Vec<MenuItem<Self>> {
        let new_folder = |connection: ConnectionId, database: &str, parent: &str| {
            let (database, parent) = (database.to_owned(), parent.to_owned());
            MenuItem::action("New folder…", move |shell: &mut Self, _| {
                shell.ask_folder(connection, database.clone(), parent.clone());
            })
            .icon("folder")
        };
        match key {
            NodeKey::Scripts(id, own) if !own.is_empty() => vec![new_folder(*id, own, "")],
            NodeKey::ScriptFolder(at) => {
                vec![new_folder(at.connection, &at.database, &at.folder)]
            }
            NodeKey::Script(script) => {
                let action = |label: &'static str, f: fn(&mut Self, &PathBuf, &mut EventCx)| {
                    let path = script.path.clone();
                    MenuItem::action(label, move |shell: &mut Self, cx| f(shell, &path, cx))
                };
                let mut folders = Vec::new();
                if !script.folder.is_empty() {
                    folders.push(
                        action("(top level)", |shell, path, _| shell.move_script(path, ""))
                            .icon("folder"),
                    );
                }
                for target in self.script_folders.iter().filter(|target| {
                    target.connection == script.connection
                        && target.database == script.database
                        && target.folder != script.folder
                }) {
                    let (path, folder) = (script.path.clone(), target.folder.clone());
                    folders.push(
                        MenuItem::action(folder.clone(), move |shell: &mut Self, _| {
                            shell.move_script(&path, &folder);
                        })
                        .icon("folder"),
                    );
                }
                folders.push(new_folder(
                    script.connection,
                    &script.database,
                    &script.folder,
                ));
                vec![
                    action("Open", |shell, path, _| shell.open_script(path.clone()))
                        .icon("file-code"),
                    MenuItem::submenu("Move to folder", folders).icon("folder"),
                    action("History…", |shell, path, _| {
                        shell.open_revisions(path.clone());
                    })
                    .icon("scroll-text"),
                    MenuItem::separator(),
                    action("Show in folder", |_, path, cx| cx.reveal_path(path))
                        .icon("folder-open"),
                    action("Copy path", |shell, path, cx| {
                        shell.copy_text(&path.display().to_string(), cx);
                    })
                    .icon("copy"),
                ]
            }
            _ => Vec::new(),
        }
    }

    // ---- view ---------------------------------------------------------

    /// The toolbar's menu for the script's file.
    pub(super) fn script_button(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Element<Self> {
        let theme = cx.theme().clone();
        let id = tab.id;
        let trigger = div()
            .h(32.0)
            .px(12.0)
            .gap(6.0)
            .items_center()
            .rounded(theme.radius)
            .border(1.0, theme.border)
            .child(icon("save").size(14.0))
            .child(text("Script"));
        let bound = |item: MenuItem<Self>, command: Command| match keys::keystroke(command) {
            Some(stroke) => item.keystroke(&stroke),
            None => item,
        };
        let history = self.history_of(tab);
        let mut items = vec![
            bound(
                MenuItem::action("Save", move |shell: &mut Self, _| {
                    shell.save_script(id, "");
                })
                .icon("save"),
                Command::Save,
            ),
            MenuItem::action("Save with comment…", move |shell: &mut Self, _| {
                shell.ask_comment(id);
            }),
            bound(
                MenuItem::action("Save as…", move |shell: &mut Self, _| {
                    shell.save_script_as(id);
                }),
                Command::SaveAs,
            ),
            MenuItem::separator(),
            bound(
                MenuItem::action("Open…", |shell: &mut Self, _| shell.open_script_file())
                    .icon("folder-open"),
                Command::Open,
            ),
        ];
        if let Some(path) = history {
            items.push(
                MenuItem::action("History…", move |shell: &mut Self, _| {
                    shell.open_revisions(path.clone());
                })
                .icon("scroll-text"),
            );
        }
        let menu = DropdownMenu::new(
            "script-menu",
            &self.script_menu,
            |shell: &mut Self| &mut shell.script_menu,
            trigger,
        )
        .items(items)
        .render(cx);
        let tip = match &tab.file {
            Some(file) => file.path.display().to_string(),
            None => "Not saved to a file yet".to_owned(),
        };
        self.tip(cx, "script-tip", tip, menu)
    }

    /// The menu of the empty part of the tab strip.
    pub(super) fn strip_items(&self) -> Vec<MenuItem<Self>> {
        let ids = |keep: fn(&Tab) -> bool| {
            let tabs = self.tabs.iter().filter(|tab| keep(tab));
            tabs.map(|tab| tab.id).collect()
        };
        vec![
            close_item("Close saved", ids(|tab| !tab.unsaved())),
            close_item("Close all", ids(|_| true)),
        ]
    }

    /// What a tab's own menu adds to closing: keeping its script.
    pub(super) fn tab_menu_items(&self, id: u64) -> Vec<MenuItem<Self>> {
        let Some(tab) = self.tab(id) else {
            return Vec::new();
        };
        let left = self
            .tabs
            .iter()
            .map(|tab| tab.id)
            .take_while(|tab| *tab != id)
            .collect();
        let mut closing = vec![close_item("Close to the left", left)];
        closing.extend(self.strip_items());
        let mut items = Vec::new();
        if tab.reading.ran.is_some() {
            let refresh =
                MenuItem::action("Refresh", move |shell: &mut Self, _| shell.refresh_rows(id))
                    .icon("refresh-cw");
            items.push(match keys::keystroke(Command::Refresh) {
                Some(stroke) => refresh.keystroke(&stroke),
                None => refresh,
            });
        }
        if !tab.is_editor() {
            items.extend(closing);
            return items;
        }
        items.extend([
            MenuItem::action("Save", move |shell: &mut Self, _| {
                shell.save_script(id, "");
            })
            .icon("save"),
            MenuItem::action("Save as…", move |shell: &mut Self, _| {
                shell.save_script_as(id);
            }),
        ]);
        items.extend(closing);
        if let Some(file) = &tab.file {
            let (path, shown) = (file.path.display().to_string(), file.path.clone());
            items.push(
                MenuItem::action("Copy path", move |shell: &mut Self, cx| {
                    shell.copy_text(&path, cx);
                })
                .icon("copy"),
            );
            items.push(
                MenuItem::action("Show in folder", move |_: &mut Self, cx| {
                    cx.reveal_path(&shown);
                })
                .icon("folder-open"),
            );
        }
        if let Some(path) = self.history_of(tab) {
            items.push(
                MenuItem::action("History…", move |shell: &mut Self, _| {
                    shell.open_revisions(path.clone());
                })
                .icon("scroll-text"),
            );
        }
        items
    }

    /// The script whose versions a tab can show.
    fn history_of(&self, tab: &Tab) -> Option<std::path::PathBuf> {
        tab.file
            .as_ref()
            .map(|file| file.path.clone())
            .filter(|path| self.services.scripts.locate(path).is_some())
    }

    pub(super) fn script_prompt_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let prompt = &self.script_prompt;
        let dialog = Dialog::new("script-prompt", prompt.is_open())
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.script_prompt = ScriptPrompt::default();
                }
                cx.notify();
            });
        let Some(ask) = &prompt.ask else {
            return dialog.render(cx);
        };
        let (title, hint, verb) = match ask {
            Ask::Name { target, .. } => ("Save script", format!("Saved for {target}."), "Save"),
            Ask::Comment { .. } => (
                "Save with comment",
                "The comment is kept with this version in the script\u{2019}s history.".to_owned(),
                "Save",
            ),
            Ask::Folder { parent, .. } => (
                "New folder",
                if parent.is_empty() {
                    "A folder for this connection\u{2019}s scripts.".to_owned()
                } else {
                    format!("Inside {parent}.")
                },
                "Create",
            ),
            Ask::ConnectionFolder { parent } => (
                "New folder",
                if parent.is_empty() {
                    "Folders group connections in the tree.".to_owned()
                } else {
                    format!("Inside {parent}.")
                },
                "Create",
            ),
            Ask::RenameFolder { .. } => (
                "Rename folder",
                "The connections and folders inside move with it.".to_owned(),
                "Rename",
            ),
        };
        let mut body = div().flex_col().gap(12.0);
        if !matches!(ask, Ask::Comment { .. }) {
            body = body.child(
                Input::new("script-name", &prompt.name, |shell: &mut Self| {
                    &mut shell.script_prompt.name
                })
                .placeholder("Name")
                .invalid(prompt.error.is_some())
                .on_submit(|shell: &mut Self, _, cx| {
                    shell.submit_script_prompt();
                    cx.notify();
                })
                .render(cx),
            );
        }
        if matches!(ask, Ask::Name { .. } | Ask::Comment { .. }) {
            body = body.child(
                TextArea::new("script-comment", &prompt.comment, |shell: &mut Self| {
                    &mut shell.script_prompt.comment
                })
                .placeholder("Comment (optional): what changed, why")
                .rows(3)
                .max_rows(8)
                .on_submit(|shell: &mut Self, _, cx| {
                    shell.submit_script_prompt();
                    cx.notify();
                })
                .render(cx),
            );
        }
        if let Some(error) = &prompt.error {
            body = body.child(Callout::<Self>::new(CalloutKind::Error, error.clone()).render(cx));
        }
        let first = match ask {
            Ask::Comment { .. } => "script-comment",
            _ => "script-name",
        };
        dialog
            .initial_focus(first)
            .title(title)
            .description(hint)
            .child(body)
            .cancel(
                Button::new("script-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.script_prompt = ScriptPrompt::default();
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("script-submit", verb).on_click(|shell: &mut Self, _, cx| {
                    shell.submit_script_prompt();
                    cx.notify();
                }),
            )
            .render(cx)
    }

    /// Asks whether to save the scripts being closed.
    pub(super) fn close_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("confirm-close", self.close_confirm.is_some())
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.close_confirm = None;
                }
                cx.notify();
            });
        let Some(confirm) = &self.close_confirm else {
            return dialog.render(cx);
        };
        let names: Vec<String> = confirm
            .tabs
            .iter()
            .filter_map(|id| self.tab(*id).filter(|tab| tab.unsaved()))
            .map(|tab| tab.title.clone())
            .collect();
        let (title, question) = script_flow::close_question(&names, confirm.quit);
        let answer = |id: &'static str, label: &'static str, answer: CloseAnswer| {
            Button::new(id, label).on_click(move |shell: &mut Self, _, cx| {
                shell.answer_close(answer, cx);
                cx.notify();
            })
        };
        let cancel = Button::new("close-cancel", "Cancel")
            .variant(Variant::Ghost)
            .on_click(|shell: &mut Self, _, cx| {
                shell.close_confirm = None;
                cx.notify();
            });
        let discard = answer("close-discard", "Don\u{2019}t save", CloseAnswer::Discard)
            .variant(Variant::Secondary);
        let save = answer("close-save", "Save", CloseAnswer::Save).icon(icon("save"));
        dialog
            .title(title)
            .description(question)
            .secondary(discard)
            .cancel(cancel)
            .primary(save)
            .render(cx)
    }
}
