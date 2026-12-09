//! The higanbana-gpui interface (feature `gpui`), replacing the egui one
//! screen by screen. This first step has the window, the theme, the
//! connection tree, SQL editors in tabs and a results grid.

mod connection;
mod grid;
mod icons;
mod theme;
mod tasks;
mod tree;
mod vault;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use higanbana_gpui::code::{CodeEditorState, Language as Lexer};
use higanbana_gpui::components::{
    Button, CodeEditor, DocTab, DocTabsState, DocumentTabs, Component, ComponentSize, ContextMenu, DataGridState, IconButton, MenuItem,
    MenuState, NodeId, Panel, PanelSize, Selection, Splitter, SplitterState, Toast, Toaster,
    Toasts, TreeState, TreeView, Variant,
};
use higanbana_gpui::prelude::*;
use higanbana_gpui::{Decorations, size};
use violet_app::{CachePolicy, Event, ExecOptions, RequestId};
use violet_core::{ConnectionId, DbObject, ObjectKind};
use violet_storage::AppDirs;

use crate::settings::Settings;
use crate::ui::Services;
use crate::{Startup, Wake, read_settings, start};

use connection::{ConnectionDialog, PasswordPrompt};
use grid::ResultGrid;
use tasks::{TaskRun, TaskUi};
use tree::{NodeKey, TreeModel};
use vault::VaultDialog;

/// Opens the window and runs until it closes.
pub fn run(
    dirs: AppDirs,
    launch: fastframe_update::Launch,
) -> Result<(), Box<dyn std::error::Error>> {
    let settings = read_settings(&dirs);
    let theme = theme::for_choice(settings.theme);
    let mut app = App::new().theme(theme).icons(icons::set());
    let mailbox = app.mailbox::<Shell>();
    // Worker threads only say that something is new; the view drains the
    // backend's events itself.
    let wake: Wake = Arc::new(move || {
        mailbox.send(|shell: &mut Shell, cx| shell.drain(cx));
    });
    let saved = settings.clone();
    let Startup {
        services, errors, ..
    } = start(dirs, launch, settings, wake).map_err(|error| error.to_string())?;

    let mut shell = Shell::new(services, saved);
    for (title, detail) in errors {
        shell.toasts.push(error_toast(title, detail));
    }
    let options = WindowOptions {
        title: "Violet".into(),
        size: size(1360.0, 860.0),
        min_size: Some(size(880.0, 560.0)),
        resizable: true,
        decorations: Decorations::Native,
        ..WindowOptions::default()
    };
    app.run(options, shell)?;
    Ok(())
}

fn error_toast(title: impl Into<String>, detail: impl Into<String>) -> Toast {
    Toast::new(title.into())
        .description(detail.into())
        .variant(Variant::Destructive)
        .duration(Duration::from_secs(8))
}

/// How far a connection got.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Link {
    Offline,
    Connecting,
    Online { database: String },
    Failed(String),
}

/// A schema in the tree, with its objects once listed.
#[derive(Debug, Default)]
struct SchemaNode {
    objects: Option<Vec<DbObject>>,
}

/// One connection in the tree.
#[derive(Debug)]
struct ConnectionNode {
    link: Link,
    schemas: Option<Vec<String>>,
    schema_nodes: HashMap<String, SchemaNode>,
}

impl Default for ConnectionNode {
    fn default() -> Self {
        Self {
            link: Link::Offline,
            schemas: None,
            schema_nodes: HashMap::new(),
        }
    }
}

/// What a tab's last run left.
enum Outcome {
    Rows(ResultGrid),
    Done(String),
    Failed(String),
}

/// An editor tab.
struct Tab {
    id: u64,
    title: String,
    connection: Option<ConnectionId>,
    editor: CodeEditorState,
    running: Option<RequestId>,
    outcome: Option<Outcome>,
}

impl Tab {
    fn new(id: u64, title: String, connection: Option<ConnectionId>, sql: &str) -> Self {
        Self {
            id,
            title,
            connection,
            editor: CodeEditorState::with_text(sql)
                .language(Lexer::sql())
                .placeholder("-- Write SQL, then Ctrl+Enter (⌘↩) to run"),
            running: None,
            outcome: None,
        }
    }
}

/// The root view.
pub struct Shell {
    services: Services,
    nodes: HashMap<ConnectionId, ConnectionNode>,
    /// The connection new tabs run on.
    selected: Option<ConnectionId>,
    tabs: Vec<Tab>,
    active: usize,
    /// The strip's order and active tab; `tabs` and `active` follow it.
    doc_tabs: DocTabsState,
    next_tab: u64,
    /// Runs by request, to find their tab.
    requests: HashMap<RequestId, u64>,
    /// Tabs waiting for their connection to open before they run.
    queued: HashSet<u64>,
    toasts: Toasts,
    settings: Settings,
    /// Sidebar | main area.
    split_main: SplitterState,
    /// Editor | results, inside the main area.
    split_editor: SplitterState,
    /// A splitter moved since the settings were last written.
    layout_dirty: bool,
    /// The sidebar's tree: its data, bumped on each rebuild, and its state.
    tree: TreeModel,
    tree_generation: u64,
    tree_state: TreeState,
    /// The sidebar's context menu and the node it was opened on.
    menu: MenuState,
    menu_node: Option<NodeId>,
    /// The results grid's context menu: the tab and selection it opened on.
    grid_menu: MenuState,
    grid_menu_for: Option<(u64, Selection)>,
    /// Stands in for a grid's state when its tab has none.
    spare_grid: DataGridState,
    /// The connection form, always there; `open` says whether it shows.
    connection: ConnectionDialog,
    /// A connection waiting for the user to confirm its deletion.
    confirm_delete: Option<ConnectionId>,
    /// Asks for the password of a connection that was refused.
    password_prompt: Option<PasswordPrompt>,
    /// The master password dialog, always there.
    vault: VaultDialog,
    /// The backup or restore being set up, and its inputs.
    task_dialog: Option<crate::ui::tasks::TaskDialog>,
    task_ui: TaskUi,
    /// What each driver offers, and the drivers being asked.
    offers: HashMap<violet_core::DriverId, Result<violet_app::Offer, String>>,
    offers_loading: HashSet<violet_core::DriverId>,
    /// Tasks running or done, newest first, and the one whose log shows.
    runs: Vec<TaskRun>,
    task_log: Option<violet_app::TaskId>,
}

impl Shell {
    fn new(services: Services, settings: Settings) -> Self {
        let selected = services.profiles.all().first().map(|profile| profile.id);
        let mut shell = Self {
            services,
            nodes: HashMap::new(),
            selected,
            tabs: Vec::new(),
            active: 0,
            doc_tabs: DocTabsState::new(),
            next_tab: 1,
            requests: HashMap::new(),
            queued: HashSet::new(),
            toasts: Toasts::new().max_visible(4),
            settings,
            split_main: SplitterState::default(),
            split_editor: SplitterState::default(),
            layout_dirty: false,
            tree: TreeModel::default(),
            tree_generation: 0,
            tree_state: TreeState::new(),
            menu: MenuState::default(),
            menu_node: None,
            grid_menu: MenuState::default(),
            grid_menu_for: None,
            spare_grid: DataGridState::new(),
            connection: ConnectionDialog::default(),
            confirm_delete: None,
            password_prompt: None,
            vault: VaultDialog::default(),
            task_dialog: None,
            task_ui: TaskUi::default(),
            offers: HashMap::new(),
            offers_loading: HashSet::new(),
            runs: Vec::new(),
            task_log: None,
        };
        shell.rebuild_tree();
        if shell
            .services
            .vault
            .as_ref()
            .is_some_and(|vault| vault.is_locked())
        {
            shell.vault = VaultDialog::unlocking();
        }
        shell.open_tab(selected, "");
        shell
    }

    fn name(&self, id: ConnectionId) -> String {
        self.services
            .profiles
            .get(id)
            .map_or_else(|| "Connection".to_owned(), |p| p.display_name())
    }

    fn node(&mut self, id: ConnectionId) -> &mut ConnectionNode {
        self.nodes.entry(id).or_default()
    }

    fn link(&self, id: ConnectionId) -> Link {
        self.nodes
            .get(&id)
            .map_or(Link::Offline, |node| node.link.clone())
    }

    // ---- backend ------------------------------------------------------

    fn drain(&mut self, cx: &mut EventCx) {
        let events = self.services.backend.drain();
        if events.is_empty() {
            return;
        }
        for event in events {
            self.handle(event);
        }
        self.rebuild_tree();
        cx.notify();
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Connected { id, server } => {
                let name = self.name(id);
                self.toasts.push_success(format!("Connected to {name}"));
                self.node(id).link = Link::Online {
                    database: server.database,
                };
                self.rebuild_tree();
                self.expand(self.tree.connection_node(id));
                self.services.backend.load_schemas(id);
                let ready: Vec<u64> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.connection == Some(id) && self.queued.contains(&tab.id))
                    .map(|tab| tab.id)
                    .collect();
                for tab in ready {
                    self.queued.remove(&tab);
                    self.run_tab(tab);
                }
            }
            Event::ConnectFailed { id, error } => {
                let name = self.name(id);
                self.node(id).link = Link::Failed(error.to_string());
                self.rebuild_tree();
                self.expand(self.tree.connection_node(id));
                let waiting: Vec<u64> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.connection == Some(id))
                    .map(|tab| tab.id)
                    .collect();
                self.queued.retain(|tab| !waiting.contains(tab));
                // A password the profile does not keep, or one bound to
                // another server, is asked for rather than reported.
                let ask = match self.services.profiles.get(id) {
                    Some(profile) if error.kind == violet_core::ErrorKind::Authentication => {
                        if !profile.save_password {
                            Some(None)
                        } else if matches!(
                            self.services
                                .profiles
                                .secrets()
                                .get(profile.id, &profile.secret_target()),
                            Ok(violet_core::ports::SavedSecret::Elsewhere(_))
                        ) {
                            Some(Some(error.message.clone()))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                match ask {
                    Some(reason) => {
                        self.ask_password(id, reason);
                    }
                    None => {
                        self.toasts.push(error_toast(
                            format!("Could not connect to {name}"),
                            error.to_string(),
                        ));
                    }
                }
            }
            Event::TestFinished { request, result } => {
                self.test_finished(request, result.map_err(|error| error.to_string()));
            }
            Event::Disconnected { id } => {
                *self.node(id) = ConnectionNode::default();
                self.rebuild_tree();
                if let Some(node) = self.tree.connection_node(id) {
                    self.tree_state.collapse(node);
                }
            }
            Event::Schemas { id, result } => match result {
                Ok(schemas) => {
                    let node = self.node(id);
                    // Open `public` the first time, as the egui tree does.
                    let first = node.schemas.is_none() && schemas.iter().any(|s| s == "public");
                    self.node(id).schemas = Some(schemas);
                    if first {
                        self.rebuild_tree();
                        self.expand(self.tree.schema_node(id, "public"));
                        self.services.backend.load_objects(id, "public".to_owned());
                    }
                }
                Err(error) => {
                    self.toasts.push(error_toast(
                        "Schemas could not be listed",
                        error.to_string(),
                    ));
                }
            },
            Event::Objects { id, schema, result } => match result {
                Ok(objects) => {
                    self.node(id)
                        .schema_nodes
                        .entry(schema)
                        .or_default()
                        .objects = Some(objects);
                }
                Err(error) => {
                    self.toasts.push(error_toast(
                        format!("Objects of {schema} could not be listed"),
                        error.to_string(),
                    ));
                }
            },
            Event::QueryFinished { request, result } => {
                let Some(tab_id) = self.requests.remove(&request) else {
                    return;
                };
                let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                    return;
                };
                tab.running = None;
                tab.outcome = Some(match result {
                    Ok(output) => {
                        let elapsed = output.elapsed;
                        match output.sets.into_iter().rev().find(|set| set.has_rows()) {
                            Some(set) => Outcome::Rows(ResultGrid::new(set, elapsed)),
                            None => Outcome::Done(format!("Done in {} ms", elapsed.as_millis())),
                        }
                    }
                    Err(error) => Outcome::Failed(error.to_string()),
                });
            }
            // The tasks' events, then those of screens not ported yet.
            other => {
                self.task_event(other);
            }
        }
    }

    // ---- actions ------------------------------------------------------

    fn connect(&mut self, id: ConnectionId) {
        if matches!(self.link(id), Link::Connecting | Link::Online { .. }) {
            return;
        }
        self.connect_with(id, None);
    }

    /// Connects `id`, with a password typed for this one time when given.
    fn connect_with(&mut self, id: ConnectionId, password: Option<violet_core::Secret>) {
        let Some(profile) = self.services.profiles.get(id).cloned() else {
            return;
        };
        self.node(id).link = Link::Connecting;
        self.rebuild_tree();
        self.services.backend.connect_to(id, profile, password);
    }

    /// Rebuilds the sidebar's tree data after the connections, schemas or
    /// objects changed.
    fn rebuild_tree(&mut self) {
        self.tree_generation += 1;
        let connections: Vec<_> = self
            .services
            .profiles
            .all()
            .iter()
            .map(|profile| (profile.id, profile.display_name()))
            .collect();
        self.tree = TreeModel::build(&connections, &self.nodes, self.tree_generation);
    }

    fn expand(&mut self, node: Option<NodeId>) {
        if let Some(node) = node {
            self.tree_state.expand(node);
        }
    }

    /// Reloads a connection's schemas and the objects of those listed.
    fn refresh_connection(&mut self, id: ConnectionId) {
        self.services.backend.load_schemas(id);
        let listed: Vec<String> = self
            .nodes
            .get(&id)
            .map(|node| {
                node.schema_nodes
                    .iter()
                    .filter(|(_, schema)| schema.objects.is_some())
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default();
        for schema in listed {
            self.services.backend.load_objects(id, schema);
        }
    }

    /// A node was opened or closed in the tree.
    fn tree_toggled(&mut self, node: NodeId, open: bool) {
        if !open {
            return;
        }
        match self.tree.key(node).cloned() {
            Some(NodeKey::Connection(id)) => self.connect(id),
            Some(NodeKey::Schema(id, schema)) => {
                let listed = self
                    .nodes
                    .get(&id)
                    .and_then(|n| n.schema_nodes.get(&schema))
                    .is_some_and(|s| s.objects.is_some());
                if !listed {
                    self.services.backend.load_objects(id, schema);
                }
            }
            _ => {}
        }
    }

    /// Enter or a double click on a node.
    fn tree_activated(&mut self, node: NodeId) {
        match self.tree.key(node).cloned() {
            Some(NodeKey::Connection(id)) => {
                self.selected = Some(id);
                if matches!(self.link(id), Link::Online { .. }) {
                    self.open_tab(Some(id), "");
                }
            }
            Some(NodeKey::Object(id, object)) if browsable(&object) => self.browse(id, &object),
            _ => {}
        }
    }

    fn open_tab(&mut self, connection: Option<ConnectionId>, sql: &str) -> u64 {
        let id = self.next_tab;
        self.next_tab += 1;
        let title = match connection {
            Some(connection) => format!("{} · {id}", self.name(connection)),
            None => format!("Query {id}"),
        };
        self.tabs.push(Tab::new(id, title, connection, sql));
        self.doc_tabs.open(id);
        self.resync_tabs();
        id
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        if let Some(request) = tab.running {
            self.services.backend.cancel(request);
            self.requests.remove(&request);
        }
        self.queued.remove(&tab.id);
        self.doc_tabs.close(tab.id);
        if self.tabs.is_empty() {
            self.open_tab(self.selected, "");
        }
        self.resync_tabs();
    }

    fn close_tab_id(&mut self, id: u64) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.id == id) {
            self.close_tab(index);
        }
    }

    /// Puts `tabs` in the strip's order and `active` on its active tab: the
    /// strip reorders and selects by itself.
    fn resync_tabs(&mut self) {
        let order = &self.doc_tabs.order;
        self.tabs
            .sort_by_key(|tab| order.iter().position(|id| *id == tab.id).unwrap_or(usize::MAX));
        self.active = self
            .doc_tabs
            .active
            .and_then(|id| self.tabs.iter().position(|tab| tab.id == id))
            .unwrap_or(0)
            .min(self.tabs.len().saturating_sub(1));
    }

    /// Opens a relation's rows in a new tab.
    fn browse(&mut self, id: ConnectionId, object: &DbObject) {
        let sql = self
            .services
            .backend
            .browse_sql(
                id,
                &object.schema,
                &object.name,
                None,
                None,
                object.subtype.as_deref(),
            )
            .unwrap_or_else(|| {
                format!(
                    "SELECT * FROM {}.{}",
                    quote_ident(&object.schema),
                    quote_ident(&object.name)
                )
            });
        let tab = self.open_tab(Some(id), &sql);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab) {
            tab.title.clone_from(&object.name);
        }
        self.run_tab(tab);
    }

    /// Runs the selection, or the whole editor, of tab `tab_id`.
    fn run_tab(&mut self, tab_id: u64) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        let Some(connection) = tab.connection.or(self.selected) else {
            self.toasts.push(error_toast(
                "No connection",
                "Pick a connection in the sidebar first.",
            ));
            return;
        };
        let sql = if tab.editor.has_selection() {
            tab.editor.selected_text().to_owned()
        } else {
            tab.editor.text().to_owned()
        };
        if sql.trim().is_empty() {
            return;
        }
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.connection = Some(connection);
        }
        if !matches!(self.link(connection), Link::Online { .. }) {
            self.queued.insert(tab_id);
            self.connect(connection);
            return;
        }
        let options = ExecOptions {
            cache: CachePolicy::Refresh,
            page: None,
        };
        let request = self.services.backend.execute(connection, sql, options);
        self.requests.insert(request, tab_id);
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.running = Some(request);
            tab.outcome = None;
        }
    }

    fn run_active(&mut self) {
        if let Some(id) = self.tabs.get(self.active).map(|tab| tab.id) {
            self.run_tab(id);
        }
    }

    // ---- view ---------------------------------------------------------

    fn sidebar(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let theme = cx.theme().clone();
        let model = &self.tree;
        let tree = TreeView::new(
            "sidebar-tree",
            &self.tree_state,
            |shell: &mut Self| &mut shell.tree_state,
            &model.roots,
            |id| model.children(id),
            |id| model.name(id).into(),
        )
        .generation(model.generation)
        .icon(|id| model.icon(id))
        .status(|id| model.status(id))
        .empty(
            text("No saved connections yet.")
                .text_color(theme.muted_foreground)
                .italic(),
        )
        .on_toggle(|shell: &mut Self, node, open, _| shell.tree_toggled(node, open))
        .on_activate(|shell: &mut Self, node, _| shell.tree_activated(node))
        .on_retry(|shell: &mut Self, node, _| {
            if let Some(NodeKey::Connection(id)) = shell.tree.key(node).cloned() {
                shell.connect(id);
            }
        })
        .on_select(|shell: &mut Self, selected, _| {
            if let Some(key) = selected.first().and_then(|node| shell.tree.key(*node)) {
                shell.selected = Some(key.connection());
            }
        })
        .on_context_menu(|shell: &mut Self, node, point, _| {
            shell.menu_node = Some(node);
            shell.menu.open_at(point);
        })
        .render(cx);
        let menu = ContextMenu::new("sidebar-menu", &self.menu, |shell: &mut Self| {
            &mut shell.menu
        })
        .items(self.menu_items())
        .render(cx);

        div()
            .size_full()
            .flex_col()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .child(
                div()
                    .h(40.0)
                    .px(12.0)
                    .items_center()
                    .justify_between()
                    .child(text("Connections").font_bold().text_color(theme.foreground))
                    .child(
                        div()
                            .gap(2.0)
                            .items_center()
                            .children(self.services.vault.as_ref().map(|_| {
                                IconButton::new("master-password", "lock")
                                    .size(ComponentSize::Sm)
                                    .on_click(|shell: &mut Self, _, cx| {
                                        shell.open_vault();
                                        cx.notify();
                                    })
                                    .render(cx)
                            }))
                            .child(
                                IconButton::new("new-connection", "plus")
                                    .size(ComponentSize::Sm)
                                    .on_click(|shell: &mut Self, _, cx| {
                                        shell.new_connection();
                                        cx.notify();
                                    })
                                    .render(cx),
                            ),
                    ),
            )
            .child(div().flex_1().min_h(0.0).px(6.0).pb(8.0).child(tree))
            .children(self.task_panel(cx))
            .child(menu)
    }

    /// The context menu of the node it was opened on: the actions the egui
    /// sidebar has that this shell can run.
    fn menu_items(&self) -> Vec<MenuItem<Self>> {
        let Some(key) = self.menu_node.and_then(|node| self.tree.key(node)).cloned() else {
            return Vec::new();
        };
        let id = key.connection();
        let online = matches!(self.link(id), Link::Online { .. });
        let editor = self
            .services
            .backend
            .language(id)
            .map_or("SQL editor", crate::lang::editor_name);
        let new_editor = |sql: String| {
            MenuItem::action(format!("New {editor}"), move |shell: &mut Self, _| {
                shell.selected = Some(id);
                shell.open_tab(Some(id), &sql);
            })
            .icon("terminal")
        };
        let copy = |label: &'static str, value: String| {
            MenuItem::action(label, move |_: &mut Self, cx| cx.clipboard_set_text(&value))
                .icon("copy")
        };
        let redis = self.services.backend.language(id) == Some(violet_core::Language::Redis);
        // Backup and restore, on all of the connection or on `objects`; a
        // Redis restore runs on the server's side, not over a connection.
        let archive = move |backup: &'static str, objects: Vec<violet_core::ObjectRef>| {
            let mut items = vec![
                MenuItem::separator(),
                MenuItem::action(backup, {
                    let objects = objects.clone();
                    move |shell: &mut Self, _| {
                        shell.open_task(id, violet_core::TaskKind::Backup, objects.clone());
                    }
                })
                .icon("archive"),
            ];
            if !redis {
                items.push(
                    MenuItem::action("Restore…", move |shell: &mut Self, _| {
                        shell.open_task(id, violet_core::TaskKind::Restore, Vec::new());
                    })
                    .icon("archive-restore"),
                );
            }
            items
        };
        let manage = || {
            vec![
                MenuItem::separator(),
                MenuItem::action("Edit connection", move |shell: &mut Self, _| {
                    shell.edit_connection(id);
                })
                .icon("pencil"),
                MenuItem::action("Duplicate", move |shell: &mut Self, _| {
                    shell.duplicate_connection(id);
                })
                .icon("copy"),
                MenuItem::action("Delete", move |shell: &mut Self, _| {
                    shell.confirm_delete = Some(id);
                })
                .icon("trash-2"),
            ]
        };
        match key {
            NodeKey::Connection(_) if online => {
                let mut items = vec![
                    new_editor(String::new()),
                    MenuItem::action("Refresh", move |shell: &mut Self, _| {
                        shell.refresh_connection(id);
                    })
                    .icon("refresh-cw"),
                    MenuItem::action("Disconnect", move |shell: &mut Self, _| {
                        shell.services.backend.disconnect(id);
                    })
                    .icon("power"),
                    MenuItem::separator(),
                    copy("Copy name", self.name(id)),
                ];
                items.extend(archive("Backup…", Vec::new()));
                items.extend(manage());
                items
            }
            NodeKey::Connection(_) => {
                let mut items = vec![
                    MenuItem::action("Connect", move |shell: &mut Self, _| {
                        shell.connect(id);
                        let node = shell.tree.connection_node(id);
                        shell.expand(node);
                    })
                    .icon("plug"),
                    MenuItem::separator(),
                    copy("Copy name", self.name(id)),
                ];
                items.extend(manage());
                items
            }
            NodeKey::Schema(_, schema) => {
                let target = violet_core::ObjectRef {
                    schema: schema.clone(),
                    name: None,
                };
                let mut items = vec![
                new_editor(String::new()),
                MenuItem::action("Refresh", {
                    let schema = schema.clone();
                    move |shell: &mut Self, _| {
                        shell.services.backend.load_objects(id, schema.clone())
                    }
                })
                .icon("refresh-cw"),
                MenuItem::separator(),
                copy("Copy name", schema),
            ];
                items.extend(archive("Backup schema…", vec![target]));
                items
            }
            NodeKey::Object(_, object) => {
                let mut items = Vec::new();
                if object.kind.is_relation() {
                    let target = object.clone();
                    items.push(
                        MenuItem::action("View data", move |shell: &mut Self, _| {
                            shell.browse(id, &target);
                        })
                        .icon("rows"),
                    );
                    items.push(new_editor(format!(
                        "SELECT *\nFROM {}.{}\nLIMIT 100;\n",
                        quote_ident(&object.schema),
                        quote_ident(&object.name)
                    )));
                }
                items.push(copy("Copy name", object.name.clone()));
                items.push(copy(
                    "Copy qualified name",
                    format!(
                        "{}.{}",
                        quote_ident(&object.schema),
                        quote_ident(&object.name)
                    ),
                ));
                if object.kind.is_relation() {
                    items.extend(archive(
                        "Backup table…",
                        vec![violet_core::ObjectRef {
                            schema: object.schema.clone(),
                            name: Some(object.name.clone()),
                        }],
                    ));
                }
                items
            }
        }
    }

    fn tab_strip(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let theme = cx.theme().clone();
        let tabs = DocumentTabs::new("doc-tabs", &self.doc_tabs, |shell: &mut Self| {
            &mut shell.doc_tabs
        })
        .tabs(self.tabs.iter().map(|tab| {
            DocTab::new(tab.id, tab.title.clone())
                .icon("file-code")
                .loading(tab.running.is_some() || self.queued.contains(&tab.id))
        }))
        .on_select(|shell: &mut Self, _, _| shell.resync_tabs())
        .on_close(|shell: &mut Self, id, _| {
            shell.close_tab_id(id);
            true
        })
        .on_reorder(|shell: &mut Self, _, _, _| shell.resync_tabs())
        .on_rename(|shell: &mut Self, id, name, _| {
            let name = name.trim();
            if let Some(tab) = shell.tabs.iter_mut().find(|tab| tab.id == id)
                && !name.is_empty()
            {
                tab.title = name.to_owned();
            }
        })
        .render(cx);
        div()
            .h(44.0)
            .px(8.0)
            .gap(4.0)
            .items_center()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .text_color(theme.muted_foreground)
            .child(div().flex_1().min_w(0.0).child(tabs))
            .child(
                div()
                    .id("new-tab")
                    .size(28.0)
                    .rounded(6.0)
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover({
                        let c = theme.list_hover;
                        move |s| s.bg(c)
                    })
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.open_tab(shell.selected, "");
                        cx.notify();
                    })
                    .child(icon("plus")),
            )
    }

    fn toolbar(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Element<Self> {
        let theme = cx.theme().clone();
        let connection = tab
            .connection
            .or(self.selected)
            .map_or_else(|| "No connection".to_owned(), |id| self.name(id));
        let running = tab.running.is_some() || self.queued.contains(&tab.id);
        let run = Button::new("run", if running { "Running…" } else { "Run" })
            .icon(icon("play"))
            .disabled(running)
            .on_click(|shell: &mut Self, _, cx| {
                shell.run_active();
                cx.notify();
            })
            .render(cx);
        div()
            .h(44.0)
            .px(12.0)
            .gap(10.0)
            .items_center()
            .flex_shrink_0()
            .child(run)
            .child(
                div()
                    .gap(6.0)
                    .items_center()
                    .text_color(theme.muted_foreground)
                    .child(icon("database").size(14.0))
                    .child(text(connection)),
            )
    }

    fn results(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Element<Self> {
        let theme = &cx.theme().clone();
        let body: Element<Self> = match &tab.outcome {
            _ if tab.running.is_some() => message("Running…", theme.muted_foreground),
            None => message("Run a query to see its rows here.", theme.muted_foreground),
            Some(Outcome::Done(text)) => message(text, theme.success),
            Some(Outcome::Failed(error)) => message(error, theme.destructive),
            Some(Outcome::Rows(grid)) => grid.render(cx, tab.id),
        };
        let menu = ContextMenu::new("grid-menu", &self.grid_menu, |shell: &mut Self| {
            &mut shell.grid_menu
        })
        .items(self.grid_menu_items())
        .render(cx);
        div()
            .size_full()
            .flex_col()
            .border(1.0, theme.border)
            .bg(theme.background)
            .child(body)
            .child(menu)
    }
}

impl View for Shell {
    fn render(&mut self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        self.sync_task();
        self.resync_tabs();
        let theme = cx.theme().clone();
        let active = self.active.min(self.tabs.len().saturating_sub(1));
        let syntax = theme::syntax(&theme);

        let editor_area = match self.tabs.get(active) {
            Some(tab) => {
                let editor = CodeEditor::new(
                    ("editor", tab.id as usize),
                    &tab.editor,
                    move |shell: &mut Self| shell.editor_at(active),
                )
                .syntax(syntax)
                .font_size(13.0)
                .gutter(true)
                .on_key(|shell: &mut Self, ev, cx| {
                    if ev.key == Key::Enter && ev.mods.ctrl {
                        shell.run_active();
                        cx.notify();
                        return true;
                    }
                    false
                })
                .render(cx);
                let toolbar = self.toolbar(cx, tab);
                let results = self.results(cx, tab);
                let share = f64::from(self.settings.results_share).clamp(0.1, 0.9) as f32;
                let split =
                    Splitter::vertical("split-editor", &self.split_editor, |shell: &mut Self| {
                        &mut shell.split_editor
                    })
                    .panel(
                        Panel::new(div().size_full().flex_col().child(editor))
                            .size(PanelSize::Fraction(1.0 - share))
                            .min(120.0),
                    )
                    .panel(
                        Panel::new(results)
                            .size(PanelSize::Fraction(share))
                            .min(96.0)
                            .collapsible(),
                    )
                    .on_resize(|shell: &mut Self, sizes, _| {
                        let total: f32 = sizes.iter().sum();
                        if sizes.len() == 2 && total > 0.0 && sizes[1] > 1.0 {
                            shell.settings.results_share = sizes[1] / total;
                            shell.layout_dirty = true;
                        }
                    })
                    .render(cx);
                div()
                    .flex_1()
                    .flex_col()
                    .min_w(0.0)
                    .min_h(0.0)
                    .child(toolbar)
                    .child(div().flex_1().min_h(0.0).child(split))
            }
            None => div().flex_1(),
        };

        self.save_layout();
        let sidebar = self.sidebar(cx);
        let main = div()
            .size_full()
            .flex_col()
            .min_w(0.0)
            .child(self.tab_strip(cx))
            .child(editor_area);
        let split = Splitter::horizontal("split-main", &self.split_main, |shell: &mut Self| {
            &mut shell.split_main
        })
        .panel(
            Panel::new(sidebar)
                .size(PanelSize::Px(
                    self.settings.sidebar_width.clamp(160.0, 520.0),
                ))
                .min(160.0)
                .max(520.0)
                .collapsible(),
        )
        .panel(Panel::new(main).flex().min(360.0))
        .on_resize(|shell: &mut Self, sizes, _| {
            if let Some(&width) = sizes.first().filter(|width| **width >= 160.0) {
                shell.settings.sidebar_width = width;
                shell.layout_dirty = true;
            }
        })
        .render(cx);
        let mut dialogs = self.connection_dialogs(cx);
        dialogs.push(self.vault_dialog(cx));
        dialogs.extend(self.task_dialogs(cx));
        let toaster =
            Toaster::new("toasts", &self.toasts, |shell: &mut Self| &mut shell.toasts).render(cx);
        div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(13.0)
            .child(split)
            .children(dialogs)
            .child(toaster)
    }
}

impl Shell {
    /// Writes the sizes the user dragged to once the drag ends, as the egui
    /// shell does; sizes that change with the window are not saved.
    fn save_layout(&mut self) {
        if !self.layout_dirty
            || self.split_main.dragging().is_some()
            || self.split_editor.dragging().is_some()
        {
            return;
        }
        self.layout_dirty = false;
        if let Err(error) = self.services.settings.write(&self.settings) {
            self.toasts
                .push(error_toast("Could not save settings", error.to_string()));
        }
    }

    fn result_grid(&self, tab: u64) -> Option<&ResultGrid> {
        match &self.tabs.iter().find(|t| t.id == tab)?.outcome {
            Some(Outcome::Rows(grid)) => Some(grid),
            _ => None,
        }
    }

    /// The state of the grid of tab `tab`, for `DataGrid`'s lens.
    fn grid_state(&mut self, tab: u64) -> &mut DataGridState {
        let found = self
            .tabs
            .iter()
            .position(|t| t.id == tab && matches!(t.outcome, Some(Outcome::Rows(_))));
        match found.map(|index| &mut self.tabs[index].outcome) {
            Some(Some(Outcome::Rows(grid))) => &mut grid.state,
            _ => &mut self.spare_grid,
        }
    }

    fn result_cell(&self, tab: u64, row: usize, column: usize) -> Option<String> {
        self.result_grid(tab)?.cell(row, column).map(str::to_owned)
    }

    fn sort_results(
        &mut self,
        tab: u64,
        sort: Option<(usize, higanbana_gpui::components::SortDir)>,
    ) {
        if let Some(Outcome::Rows(grid)) = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab)
            .and_then(|t| t.outcome.as_mut())
        {
            grid.sort(sort);
        }
    }

    fn copy_results(&mut self, tab: u64, selection: &Selection, headers: bool, cx: &mut EventCx) {
        let Some(grid) = self.result_grid(tab) else {
            return;
        };
        let item = grid.copy_item(selection, headers);
        cx.clipboard_write(&item);
        let cells = selection.len();
        self.toasts.push_success(format!(
            "Copied {cells} cell{}",
            if cells == 1 { "" } else { "s" }
        ));
    }

    fn open_grid_menu(&mut self, tab: u64, selection: &Selection, point: higanbana_gpui::Point) {
        self.grid_menu_for = Some((tab, selection.clone()));
        self.grid_menu.open_at(point);
    }

    fn grid_menu_items(&self) -> Vec<MenuItem<Self>> {
        let Some((tab, selection)) = self.grid_menu_for.clone() else {
            return Vec::new();
        };
        let other = selection.clone();
        vec![
            MenuItem::action("Copy", move |shell: &mut Self, cx| {
                shell.copy_results(tab, &selection, false, cx);
            })
            .icon("copy")
            .shortcut("cmd-c"),
            MenuItem::action("Copy with headers", move |shell: &mut Self, cx| {
                shell.copy_results(tab, &other, true, cx);
            })
            .icon("copy"),
        ]
    }

    /// The editor of tab `index`, or of the last one when tabs closed since.
    fn editor_at(&mut self, index: usize) -> &mut CodeEditorState {
        let index = index.min(self.tabs.len().saturating_sub(1));
        if self.tabs.is_empty() {
            self.open_tab(self.selected, "");
        }
        &mut self.tabs[index].editor
    }
}

/// Whether double clicking an object opens its rows.
fn browsable(object: &DbObject) -> bool {
    !matches!(object.kind, ObjectKind::Function | ObjectKind::Sequence)
}

fn message(label: &str, color: Color) -> Element<Shell> {
    div()
        .flex_1()
        .p(16.0)
        .text_color(color)
        .child(text(label.to_owned()))
}

/// Quotes an SQL identifier: wraps it in double quotes and doubles any embedded `"`.
fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}
