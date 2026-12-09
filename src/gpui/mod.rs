//! The higanbana-gpui interface (feature `gpui`), replacing the egui one
//! screen by screen. This first step has the window, the theme, the
//! connection tree, SQL editors in tabs and a results grid.

mod grid;
mod icons;
mod theme;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use higanbana_gpui::code::{CodeEditorState, Language as Lexer};
use higanbana_gpui::components::{
    Button, CodeEditor, Component, Panel, PanelSize, Splitter, SplitterState, Toast, Toaster,
    Toasts, Variant,
};
use higanbana_gpui::prelude::*;
use higanbana_gpui::{Decorations, size};
use violet_app::{CachePolicy, Event, ExecOptions, RequestId};
use violet_core::{ConnectionId, DbObject, ObjectKind};
use violet_storage::AppDirs;

use crate::ui::Services;
use crate::settings::Settings;
use crate::{Startup, Wake, read_settings, start};

use grid::ResultGrid;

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
        services,
        errors,
        ..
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
    expanded: bool,
    objects: Option<Vec<DbObject>>,
}

/// One connection in the tree.
#[derive(Debug)]
struct ConnectionNode {
    link: Link,
    expanded: bool,
    schemas: Option<Vec<String>>,
    schema_nodes: HashMap<String, SchemaNode>,
}

impl Default for ConnectionNode {
    fn default() -> Self {
        Self {
            link: Link::Offline,
            expanded: false,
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
            next_tab: 1,
            requests: HashMap::new(),
            queued: HashSet::new(),
            toasts: Toasts::new().max_visible(4),
            settings,
            split_main: SplitterState::default(),
            split_editor: SplitterState::default(),
            layout_dirty: false,
        };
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
        cx.notify();
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Connected { id, server } => {
                let name = self.name(id);
                self.toasts.push_success(format!("Connected to {name}"));
                let node = self.node(id);
                node.link = Link::Online {
                    database: server.database,
                };
                node.expanded = true;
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
                let waiting: Vec<u64> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.connection == Some(id))
                    .map(|tab| tab.id)
                    .collect();
                self.queued.retain(|tab| !waiting.contains(tab));
                self.toasts
                    .push(error_toast(format!("Could not connect to {name}"), error.to_string()));
            }
            Event::Disconnected { id } => {
                *self.node(id) = ConnectionNode::default();
            }
            Event::Schemas { id, result } => match result {
                Ok(schemas) => {
                    let node = self.node(id);
                    // Open `public` the first time, as the egui tree does.
                    if node.schemas.is_none() && schemas.iter().any(|s| s == "public") {
                        node.schema_nodes.entry("public".to_owned()).or_default().expanded = true;
                        self.services.backend.load_objects(id, "public".to_owned());
                    }
                    self.node(id).schemas = Some(schemas);
                }
                Err(error) => {
                    self.toasts
                        .push(error_toast("Schemas could not be listed", error.to_string()));
                }
            },
            Event::Objects { id, schema, result } => match result {
                Ok(objects) => {
                    self.node(id).schema_nodes.entry(schema).or_default().objects = Some(objects);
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
                            None => Outcome::Done(format!(
                                "Done in {} ms",
                                elapsed.as_millis()
                            )),
                        }
                    }
                    Err(error) => Outcome::Failed(error.to_string()),
                });
            }
            // The other events belong to screens not ported yet.
            _ => {}
        }
    }

    // ---- actions ------------------------------------------------------

    fn connect(&mut self, id: ConnectionId) {
        if matches!(self.link(id), Link::Connecting | Link::Online { .. }) {
            return;
        }
        let Some(profile) = self.services.profiles.get(id).cloned() else {
            return;
        };
        self.node(id).link = Link::Connecting;
        self.services.backend.connect_to(id, profile, None);
    }

    fn toggle_connection(&mut self, id: ConnectionId) {
        self.selected = Some(id);
        match self.link(id) {
            Link::Online { .. } => {
                let node = self.node(id);
                node.expanded = !node.expanded;
            }
            _ => self.connect(id),
        }
    }

    fn toggle_schema(&mut self, id: ConnectionId, schema: String) {
        let node = self.node(id).schema_nodes.entry(schema.clone()).or_default();
        node.expanded = !node.expanded;
        if node.expanded && node.objects.is_none() {
            self.services.backend.load_objects(id, schema);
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
        self.active = self.tabs.len() - 1;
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
        if self.tabs.is_empty() {
            self.open_tab(self.selected, "");
        }
        self.active = self.active.min(self.tabs.len() - 1);
    }

    /// Opens a relation's rows in a new tab.
    fn browse(&mut self, id: ConnectionId, object: &DbObject) {
        let sql = self
            .services
            .backend
            .browse_sql(id, &object.schema, &object.name, None, None, object.subtype.as_deref())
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

    fn sidebar(&self, theme: &Theme) -> Element<Self> {
        let mut rows: Vec<Element<Self>> = Vec::new();
        for profile in self.services.profiles.all() {
            let id = profile.id;
            let node = self.nodes.get(&id);
            let link = node.map_or(Link::Offline, |n| n.link.clone());
            let expanded = node.is_some_and(|n| n.expanded);
            let (dot, status) = match &link {
                Link::Offline => (theme.muted_foreground.alpha(0.5), String::new()),
                Link::Connecting => (theme.warning, "connecting…".to_owned()),
                Link::Online { database } => (theme.success, database.clone()),
                Link::Failed(_) => (theme.destructive, "failed".to_owned()),
            };
            let selected = self.selected == Some(id);
            rows.push(
                tree_row(theme, 0, selected)
                    .id(format!("conn-{id}"))
                    .child(icon(if expanded { "chevron-down" } else { "chevron-right" }).size(14.0))
                    .child(div().size(8.0).rounded_full().bg(dot).flex_shrink_0())
                    .child(text(profile.display_name()).whitespace_nowrap())
                    .child(
                        text(status)
                            .text_size(11.0)
                            .text_color(theme.muted_foreground)
                            .whitespace_nowrap(),
                    )
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.toggle_connection(id);
                        cx.notify();
                    })
                    .on_double_click(move |shell: &mut Self, _, cx| {
                        shell.selected = Some(id);
                        shell.open_tab(Some(id), "");
                        cx.notify();
                    }),
            );
            let Some(node) = node.filter(|n| n.expanded) else {
                continue;
            };
            let Some(schemas) = &node.schemas else {
                rows.push(hint(theme, 1, "Loading…"));
                continue;
            };
            for schema in schemas {
                let schema_node = node.schema_nodes.get(schema);
                let open = schema_node.is_some_and(|s| s.expanded);
                let name = schema.clone();
                rows.push(
                    tree_row(theme, 1, false)
                        .id(format!("schema-{id}-{schema}"))
                        .child(icon(if open { "chevron-down" } else { "chevron-right" }).size(14.0))
                        .child(icon("layers").size(14.0))
                        .child(text(schema.clone()).whitespace_nowrap())
                        .on_click(move |shell: &mut Self, _, cx| {
                            shell.toggle_schema(id, name.clone());
                            cx.notify();
                        }),
                );
                if !open {
                    continue;
                }
                match schema_node.and_then(|s| s.objects.as_ref()) {
                    None => rows.push(hint(theme, 2, "Loading…")),
                    Some(objects) if objects.is_empty() => rows.push(hint(theme, 2, "Empty")),
                    Some(objects) => {
                        for object in objects {
                            let kind = match object.kind {
                                ObjectKind::View | ObjectKind::MaterializedView => "eye",
                                ObjectKind::Function => "braces",
                                ObjectKind::Sequence => "hash",
                                ObjectKind::Key => "key",
                                ObjectKind::Table | ObjectKind::ForeignTable => "table",
                            };
                            let browsable = !matches!(
                                object.kind,
                                ObjectKind::Function | ObjectKind::Sequence
                            );
                            let target = object.clone();
                            rows.push(
                                tree_row(theme, 2, false)
                                    .id(format!("obj-{id}-{}-{}", object.schema, object.name))
                                    .child(icon(kind).size(14.0))
                                    .child(text(object.name.clone()).whitespace_nowrap())
                                    .when(browsable, |row| {
                                        row.on_double_click(move |shell: &mut Self, _, cx| {
                                            shell.browse(id, &target);
                                            cx.notify();
                                        })
                                    }),
                            );
                        }
                    }
                }
            }
        }
        if self.services.profiles.all().is_empty() {
            rows.push(hint(theme, 0, "No saved connections yet."));
        }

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
                    .child(text("Connections").font_bold().text_color(theme.foreground)),
            )
            .child(scroll("tree").flex_1().px(6.0).pb(8.0).gap(1.0).children(rows))
    }

    fn tab_strip(&self, theme: &Theme) -> Element<Self> {
        let tabs = self.tabs.iter().enumerate().map(|(index, tab)| {
            let active = index == self.active;
            div()
                .id(("tab", index))
                .h(32.0)
                .pl(12.0)
                .pr(6.0)
                .gap(6.0)
                .items_center()
                .rounded(6.0)
                .flex_shrink_0()
                .cursor_pointer()
                .when(active, |e| e.bg(theme.secondary).text_color(theme.foreground))
                .when(!active, |e| e.hover({ let c = theme.list_hover; move |s| s.bg(c) }))
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.active = index;
                    cx.notify();
                })
                .child(icon("file-code").size(14.0))
                .child(text(tab.title.clone()).whitespace_nowrap())
                .child(
                    div()
                        .id(("close", index))
                        .size(18.0)
                        .rounded(4.0)
                        .items_center()
                        .justify_center()
                        .hover({ let c = theme.accent; move |s| s.bg(c) })
                        .on_click(move |shell: &mut Self, _, cx| {
                            shell.close_tab(index);
                            cx.stop_propagation();
                            cx.notify();
                        })
                        .child(icon("x").size(12.0)),
                )
        });
        div()
            .h(44.0)
            .px(8.0)
            .gap(4.0)
            .items_center()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .text_color(theme.muted_foreground)
            .child(scroll_x("tabs").flex_1().gap(4.0).items_center().children(tabs))
            .child(
                div()
                    .id("new-tab")
                    .size(28.0)
                    .rounded(6.0)
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover({ let c = theme.list_hover; move |s| s.bg(c) })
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
        div()
            .size_full()
            .flex_col()
            .border(1.0, theme.border)
            .bg(theme.background)
            .child(body)
    }
}

impl View for Shell {
    fn render(&mut self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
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
                let split = Splitter::vertical("split-editor", &self.split_editor, |shell: &mut Self| {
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
        let sidebar = self.sidebar(&theme);
        let main = div()
            .size_full()
            .flex_col()
            .min_w(0.0)
            .child(self.tab_strip(&theme))
            .child(editor_area);
        let split = Splitter::horizontal("split-main", &self.split_main, |shell: &mut Self| {
            &mut shell.split_main
        })
        .panel(
            Panel::new(sidebar)
                .size(PanelSize::Px(self.settings.sidebar_width.clamp(160.0, 520.0)))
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
        let toaster = Toaster::new("toasts", &self.toasts, |shell: &mut Self| &mut shell.toasts)
            .render(cx);
        div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(13.0)
            .child(split)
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

    /// The editor of tab `index`, or of the last one when tabs closed since.
    fn editor_at(&mut self, index: usize) -> &mut CodeEditorState {
        let index = index.min(self.tabs.len().saturating_sub(1));
        if self.tabs.is_empty() {
            self.open_tab(self.selected, "");
        }
        &mut self.tabs[index].editor
    }
}

fn tree_row(theme: &Theme, depth: u8, selected: bool) -> Element<Shell> {
    div()
        .h(26.0)
        .pl(6.0 + f32::from(depth) * 16.0)
        .pr(8.0)
        .gap(6.0)
        .items_center()
        .rounded(6.0)
        .flex_shrink_0()
        .overflow_hidden()
        .cursor_pointer()
        .when(selected, |e| e.bg(theme.list_active).text_color(theme.foreground))
        .hover({ let c = theme.list_hover; move |s| s.bg(c) })
}

fn hint(theme: &Theme, depth: u8, label: &str) -> Element<Shell> {
    div()
        .h(24.0)
        .pl(28.0 + f32::from(depth) * 16.0)
        .items_center()
        .flex_shrink_0()
        .text_color(theme.muted_foreground.alpha(0.7))
        .italic()
        .child(text(label.to_owned()))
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
