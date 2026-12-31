//! The interface, on higanbana-gpui. [`Shell`] owns its state, draws it and
//! applies what the user does against the application layer; what does not
//! draw is in `ui`.

mod agent;
mod ai;
mod assist;
mod catalog;
mod chooser;
mod chrome;
mod connection;
mod data;
#[cfg(debug_assertions)]
mod devtools;
mod diagram;
mod edit;
mod export;
mod folders;
mod grid;
mod health;
mod history;
mod icons;
mod keys;
mod keyspace;
mod lexers;
mod light;
mod motion;
mod plan;
mod projects;
mod providers;
mod pulse;
mod reference;
mod results;
mod revisions;
mod run;
mod scripts;
mod server;
mod session;
mod tasks;
#[cfg(test)]
mod tests;
mod theme;
mod transactions;
mod tree;
mod vault;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use higanbana_gpui::code::CodeEditorState;
use higanbana_gpui::components::{
    Button, CodeEditor, Component, ComponentSize, ContextMenu, DataGridState, DocTab, DocTabsState,
    DocumentTabs, DropdownMenu, GridTarget, IconButton, Input, MenuItem, MenuState, NodeId,
    NodeStatus, Panel, PanelSize, Selection, Splitter, SplitterState, TabPlacement, Toast,
    ToastTone, Toaster, Toasts, TreeDrag, TreeState, TreeView, Variant, split_fractions,
};
use higanbana_gpui::gfx::WindowIcon;
use higanbana_gpui::prelude::*;
use higanbana_gpui::{Decorations, Enter, Responder, size};
use violet_app::{Event, RequestId};
use violet_core::{ConnectionId, DbObject, ObjectKind};
use violet_storage::{AppDirs, SavedScript, ScriptFolder};

use crate::settings::{Settings, ThemeChoice};
use crate::ui::Services;
use crate::ui::action::RunScope;
use crate::ui::hints_flow;
use crate::ui::plan_view::View as PlanView;
use crate::ui::shortcuts::{self, Command};
use crate::ui::state::{Explorer, Folder, Link, Loadable, TreeFilter};
use crate::{Startup, Wake, read_settings, start};

use connection::{ConnectionDialog, PasswordPrompt};
use grid::ResultGrid;
use motion::Moves;
use tasks::{TaskRun, TaskUi};
use tree::{NodeKey, TreeModel};
use vault::VaultDialog;

/// The interface's face (`assets/fonts/Inter-LICENSE.txt`).
const INTER: &[u8] = include_bytes!("../../assets/fonts/InterVariable.ttf");

/// Puts Inter on disk, where the library loads fonts from, and
/// returns its folder. Without it the system's face shows.
fn fonts_dir(dirs: &AppDirs) -> PathBuf {
    let folder = dirs.providers_dir().with_file_name("fonts");
    let file = folder.join("InterVariable.ttf");
    let kept = std::fs::metadata(&file).is_ok_and(|found| found.len() == INTER.len() as u64);
    if !kept
        && let Err(error) =
            std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, INTER))
    {
        log::warn!("font: {error}");
    }
    folder
}

/// Under this width a toolbar shows its menus as icons.
const NARROW_TOOLBAR: f32 = 900.0;

/// How long the mouse rests on a figure before its card shows.
const CARD_DELAY: Duration = Duration::from_millis(300);

/// Opens the window and runs until it closes.
pub fn run(
    dirs: AppDirs,
    launch: fastframe_update::Launch,
) -> Result<(), Box<dyn std::error::Error>> {
    // The graphics driver starts on another thread while the rest is set up.
    higanbana_gpui::gfx::preload_gpu();
    let settings = read_settings(&dirs);
    let theme = theme::for_choice(settings.theme);
    let starts_dark = match settings.theme {
        ThemeChoice::System => higanbana_gpui::gfx::system_dark(),
        ThemeChoice::Dark => true,
        ThemeChoice::Light => false,
    };
    shortcuts::apply(&settings.shortcuts);
    let mut app = App::new()
        .theme(theme)
        .fonts_dir(fonts_dir(&dirs))
        .icons(icons::set())
        .labels(higanbana_gpui::Labels::en());
    #[cfg(debug_assertions)]
    if devtools::still() {
        app = app.reduce_motion(true);
    }
    if settings.theme == ThemeChoice::System {
        app = app.system_theme(theme::light(), theme::dark());
    }
    for (command, stroke) in keys::bindings() {
        app = app.bind(&stroke, move |shell: &mut Shell, cx| {
            shell.command(command, cx);
        });
    }
    let mailbox = app.mailbox::<Shell>();
    // Worker threads only say that something is new; the view drains the
    // backend's events itself.
    let wake: Wake = Arc::new(move || {
        mailbox.send(|shell: &mut Shell, cx| shell.drain(cx));
    });
    let saved = settings.clone();
    let shell_wake = Arc::clone(&wake);
    let Startup {
        services, errors, ..
    } = start(dirs, launch, settings, wake).map_err(|error| error.to_string())?;

    let mut shell = Shell::new(services, saved, shell_wake);
    shell.load_providers();
    for (title, detail) in errors {
        shell.toasts.push(error_toast(title, detail));
    }
    let frame = Rc::clone(&shell.frame);
    app = app.on_window(move |handle| frame.opened(handle, starts_dark));
    let options = WindowOptions {
        title: "Violet".into(),
        size: size(1360.0, 860.0),
        min_size: Some(size(880.0, 560.0)),
        resizable: true,
        // The bar at the top is the title bar. macOS keeps its three buttons
        // over the start of it; elsewhere the bar draws them at its end.
        decorations: Decorations::CustomWithButtons,
        icon: window_icon(),
        app_id: Some("dev.violet.Violet".into()),
        ..WindowOptions::default()
    };
    app.run(options, shell)?;
    Ok(())
}

/// What the system still draws of the window, its border and its menu, dark
/// or light as the theme is.
#[derive(Default)]
struct Frame {
    window: Cell<Option<usize>>,
    dark: Cell<bool>,
}

impl Frame {
    /// The window `handle` opened, before its first frame.
    fn opened(&self, handle: usize, dark: bool) {
        self.window.set(Some(handle));
        self.dark.set(dark);
        violet_window::set_dark_title_bar(handle, dark);
        violet_window::round_corners(handle);
    }

    fn follow(&self, dark: bool) {
        if self.dark.replace(dark) != dark
            && let Some(handle) = self.window.get()
        {
            violet_window::set_dark_title_bar(handle, dark);
        }
    }
}

/// The side of the Dock icon a bare binary shows on macOS.
#[cfg(target_os = "macos")]
const DOCK_ICON: u32 = 128;

/// Whether this runs from `Violet.app`, whose icon the Dock already has.
#[cfg(target_os = "macos")]
fn bundled() -> bool {
    std::env::current_exe().is_ok_and(|exe| {
        exe.parent()
            .is_some_and(|folder| folder.ends_with("Contents/MacOS"))
    })
}

/// The icon of the title bar and the taskbar. macOS has only the Dock's, and
/// keeps a bitmap of twice its side for as long as the app runs: 10 MB for
/// the full image.
fn window_icon() -> Option<WindowIcon> {
    #[cfg(target_os = "macos")]
    if bundled() {
        return None;
    }
    let image = image::load_from_memory(include_bytes!("../../assets/app/violet.png")).ok()?;
    #[cfg(target_os = "macos")]
    let image = image.thumbnail(DOCK_ICON, DOCK_ICON);
    let image = image.into_rgba8();
    let (width, height) = image.dimensions();
    WindowIcon::from_rgba(width, height, image.into_raw()).ok()
}

fn error_toast(title: impl Into<String>, detail: impl Into<String>) -> Toast {
    Toast::new(title.into())
        .description(detail.into())
        .variant(Variant::Destructive)
        .duration(Duration::from_secs(8))
}

/// What a tab's last run left.
enum Outcome {
    Rows(Box<ResultGrid>),
    Done(String),
    Failed(violet_core::DbError),
}

/// An editor tab.
struct Tab {
    id: u64,
    title: String,
    connection: Option<ConnectionId>,
    editor: CodeEditorState,
    /// The language the editor colours; its connection's from the first
    /// frame on.
    language: violet_core::Language,
    running: Option<RequestId>,
    /// The run the user asked to stop, until it does.
    cancelling: Option<RequestId>,
    /// What the last run sent, and the text it came from: its byte offset in
    /// the editor and what it held.
    sent: String,
    origin: (usize, String),
    /// How long the last run took and the rows it read or changed, once it
    /// is done.
    measured: Option<(Duration, Option<u64>)>,
    /// The round trip as the run ended, when its rows came, and how long
    /// they took to show.
    rtt: Option<Duration>,
    /// Runs that ended: what each left comes into view once.
    runs: usize,
    received: Option<Instant>,
    render: Option<Duration>,
    /// The file the script is saved in, and its text there.
    file: Option<crate::ui::workspace::ScriptFile>,
    /// The result on show, and the run's others in their order: the one on
    /// show leaves its place empty.
    outcome: Option<Outcome>,
    results: Vec<Option<Outcome>>,
    active_result: usize,
    /// How the rows are read, and what the user changed in them.
    reading: data::Reading,
    /// What the tab's explain asks of the server.
    explain: crate::dialect::Explain,
    /// The plan the last run returned, when it was an explain.
    plan: Option<crate::plan::Plan>,
    plan_view: PlanView,
    /// The plans this tab's explains returned, oldest first, to compare.
    plan_runs: Vec<crate::ui::workspace::PlanRun>,
    /// The problems found in the text.
    diagnostics: crate::diagnostics::Tracker,
    /// Performance hints on the text.
    hints: crate::ui::hints_flow::Hints,
    /// The step of the flame graph under the mouse.
    flame_hover: Option<Vec<usize>>,
    /// The tab's diagram: of whole schemas, instead of an editor, or the
    /// other face of a table's rows, made the first time it shows.
    diagram: Option<Box<diagram::Diagram>>,
    /// A table's tab shows its diagram, not its rows.
    drawing: bool,
}

impl Tab {
    fn new(id: u64, title: String, connection: Option<ConnectionId>, sql: &str) -> Self {
        Self {
            id,
            title,
            connection,
            editor: lexers::apply(CodeEditorState::with_text(sql), violet_core::Language::Sql),
            language: violet_core::Language::Sql,
            running: None,
            cancelling: None,
            sent: String::new(),
            origin: (0, String::new()),
            measured: None,
            rtt: None,
            runs: 0,
            received: None,
            render: None,
            file: None,
            outcome: None,
            results: Vec::new(),
            active_result: 0,
            reading: data::Reading::default(),
            explain: crate::dialect::Explain::default(),
            plan: None,
            plan_view: PlanView::default(),
            plan_runs: Vec::new(),
            diagnostics: crate::diagnostics::Tracker::default(),
            hints: crate::ui::hints_flow::Hints::default(),
            flame_hover: None,
            diagram: None,
            drawing: false,
        }
    }

    /// Whether the tab is an editor, not a table's rows or a diagram.
    const fn is_editor(&self) -> bool {
        self.reading.view.is_none() && self.diagram.is_none()
    }

    /// Whether a diagram is what the tab shows now.
    const fn shows_diagram(&self) -> bool {
        self.diagram.is_some() && (self.drawing || self.reading.view.is_none())
    }
}

/// Sends back what an async file dialog picks. The dialog is made on the UI
/// thread, as macOS asks, and only waited for on another.
fn answer_picker(
    picked: impl Future<Output = Option<rfd::FileHandle>> + Send + 'static,
    reply: Responder<Option<PathBuf>>,
) {
    std::thread::spawn(move || {
        reply.send(pollster::block_on(picked).map(|file| file.path().to_owned()));
    });
}

/// What runs once a connection opens.
type AfterConnect = Box<dyn FnOnce(&mut Shell)>;

/// The root view.
pub struct Shell {
    services: Services,
    /// Wakes the window from another thread.
    wake: Wake,
    /// Connections and what is loaded of their catalogs.
    explorer: Explorer,
    /// The Ask AI dialog, always there, and the toolbar's menu for it.
    ai: ai::AiDialog,
    ai_menu: MenuState,
    /// The agent panel, and its splitter.
    agent: agent::AgentUi,
    split_agent: SplitterState,
    /// The connection new tabs run on.
    selected: Option<ConnectionId>,
    tabs: Vec<Tab>,
    active: usize,
    /// The strip's order and active tab; `tabs` and `active` follow it.
    doc_tabs: DocTabsState,
    next_tab: u64,
    /// The saved scripts and the folders they are in.
    scripts: Vec<SavedScript>,
    script_folders: Vec<ScriptFolder>,
    /// The toolbar's menu for the script's file, and the one of the empty
    /// part of the tab strip.
    script_menu: MenuState,
    strip_menu: MenuState,
    /// Asks a script's name or comment, or a folder's name; always there.
    script_prompt: scripts::ScriptPrompt,
    /// Tabs closing with changes not saved to their files.
    close_confirm: Option<scripts::CloseConfirm>,
    /// A script's earlier versions, always there.
    revisions: revisions::RevisionsDialog,
    /// What the editors' completion keeps between frames.
    assist: assist::AssistUi,
    /// What of the open editors is on disk.
    session: session::SessionWatch,
    /// Runs by request, to find their tab.
    requests: HashMap<RequestId, u64>,
    /// Tabs waiting for their connection to open before they run.
    queued: HashMap<u64, RunScope>,
    /// Explains running, with their connection and what was sent: one that
    /// fails may leave its transaction open, even once its tab is closed.
    explains: HashMap<RequestId, (ConnectionId, String)>,
    /// Asks what becomes of open transactions, what waits for each to end,
    /// and whether they were dealt with: the window may close.
    tx_confirm: Option<transactions::TxConfirm>,
    ending: HashMap<ConnectionId, transactions::Then>,
    tx_settled: bool,
    /// The queries run, oldest first, and their dialog.
    history: Vec<violet_core::ports::HistoryEntry>,
    history_dialog: history::HistoryDialog,
    /// Pings sent, by the connection they measure, and whether the next look
    /// at the idle ones is set.
    ping_requests: HashMap<RequestId, ConnectionId>,
    ping_waiting: bool,
    /// Where a run's time went, over the results.
    timing: higanbana_gpui::components::PopoverState,
    chrome: chrome::Chrome,
    projects: projects::ProjectsUi,
    providers: crate::ui::providers::Providers,
    /// Writes without a `WHERE` waiting for the user's word.
    run_review: Option<run::RunReview>,
    /// The toolbar's Explain menu.
    explain_menu: MenuState,
    /// The shortcuts dialog, always there.
    keys: keys::KeysDialog,
    /// The server health panel, what panels asked, and how many opened.
    health: Option<health::Health>,
    health_requests: HashMap<RequestId, (u64, crate::ui::health_flow::Asked)>,
    health_generation: u64,
    /// Index lists being read for the performance hints, by request.
    index_requests: HashMap<RequestId, crate::ui::state::RelationKey>,
    /// Folders of the tree being listed.
    folder_requests: HashMap<RequestId, (ConnectionId, Folder)>,
    /// The dialogs over a key, the names the tree shows, and names on the
    /// server; always there.
    key_prompt: keyspace::KeyPrompt,
    chooser: chooser::ChooserDialog,
    name_prompt: server::NamePrompt,
    drop_prompt: server::DropPrompt,
    table_stats: Option<server::StatsView>,
    /// Commands on keys, definitions and changes to names, by request.
    key_requests: HashMap<RequestId, crate::ui::key_flow::Pending>,
    definitions: HashMap<RequestId, server::Reading>,
    changes: HashMap<RequestId, (ConnectionId, server::Change)>,
    /// Grid changes being written and rows being read to export.
    applying: HashMap<RequestId, edit::Applying>,
    exports: HashMap<RequestId, crate::ui::export_flow::PendingExport>,
    /// Exports with their rows read, and how many are being written.
    to_write: Vec<crate::ui::export_flow::Export>,
    writing: usize,
    /// The columns being read for a diagram, by request.
    diagram_requests: HashMap<RequestId, diagram::Asked>,
    /// The menus over a diagram.
    diagram_menu: MenuState,
    diagram_export: MenuState,
    /// The keys followed from a row of a tab's grid.
    reference: Option<reference::Followed>,
    /// The menu of its cells, and the cell it is on.
    reference_menu: MenuState,
    /// The key being pressed came from the extra row: it is not the grid's.
    reference_key: bool,
    reference_cell: Option<reference::Cell>,
    /// The dialogs over the grid: a cell's value, the changes to write and
    /// what to copy.
    cell_editor: Option<edit::CellEditor>,
    edit_review: Option<edit::EditReview>,
    copy_dialog: Option<export::CopyDialog>,
    copy_choice: (crate::export::Format, bool),
    export_menu: MenuState,
    /// The pickers of the interval and of the page's size.
    refresh_select: higanbana_gpui::components::SelectState,
    fetch_select: higanbana_gpui::components::SelectState,
    tips: data::Tips,
    /// Stands in for a field whose tab or dialog is gone.
    spare_text: TextInputState,
    spare_area: higanbana_gpui::rich::RichTextState,
    /// The tree had the keyboard when it was last drawn.
    tree_focused: bool,
    /// A tab was opened: the cursor goes to its editor.
    focus_editor: bool,
    toasts: Toasts,
    /// The light over the window: whose connection, and how runs go.
    light: light::Light,
    settings: Settings,
    /// Sidebar | main area.
    split_main: SplitterState,
    /// Editor | results, inside the main area.
    split_editor: SplitterState,
    /// A splitter moved since the settings were last written.
    /// The sidebar's tree: its data, bumped on each rebuild, and its state.
    tree: TreeModel,
    tree_generation: u64,
    tree_state: TreeState,
    /// The box that filters the tree.
    tree_filter: TextInputState,
    /// The sidebar's context menu and the node it was opened on.
    menu: MenuState,
    /// The results grid's context menu: the tab and selection it opened on.
    grid_menu: MenuState,
    grid_menu_for: Option<(u64, GridTarget, Selection)>,
    frame: Rc<Frame>,
    /// The scene a screenshot was asked of, until it is taken.
    #[cfg(debug_assertions)]
    snapshot: Option<devtools::Snapshot>,
    /// Where in the window it was asked for.
    /// The menu of the empty part of the tree.
    area_menu: MenuState,
    /// The page's size being typed.
    fetch_custom: Option<TextInputState>,
    /// What waits for a connection to open.
    after_connect: Vec<(ConnectionId, AfterConnect)>,
    /// Stands in for a grid's state when its tab has none.
    spare_grid: DataGridState,
    spare_editor: CodeEditorState,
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
    fn new(services: Services, settings: Settings, wake: Wake) -> Self {
        let selected = services.profiles.all().first().map(|profile| profile.id);
        let mut shell = Self {
            services,
            wake,
            explorer: Explorer {
                schema_filters: settings.schema_filters.clone(),
                database_filters: settings.database_filters.clone(),
                ..Explorer::default()
            },
            ai: ai::AiDialog::default(),
            ai_menu: MenuState::default(),
            agent: agent::AgentUi::default(),
            split_agent: SplitterState::default(),
            selected,
            tabs: Vec::new(),
            active: 0,
            doc_tabs: DocTabsState::new().with_placement(TabPlacement::End),
            next_tab: 1,
            scripts: Vec::new(),
            script_folders: Vec::new(),
            script_menu: MenuState::default(),
            strip_menu: MenuState::default(),
            script_prompt: scripts::ScriptPrompt::default(),
            close_confirm: None,
            revisions: revisions::RevisionsDialog::default(),
            assist: assist::AssistUi::default(),
            session: session::SessionWatch::default(),
            requests: HashMap::new(),
            queued: HashMap::new(),
            explains: HashMap::new(),
            tx_confirm: None,
            ending: HashMap::new(),
            tx_settled: false,
            history: Vec::new(),
            history_dialog: history::HistoryDialog::default(),
            ping_requests: HashMap::new(),
            ping_waiting: false,
            timing: Default::default(),
            chrome: chrome::Chrome::default(),
            projects: projects::ProjectsUi::default(),
            providers: Default::default(),
            run_review: None,
            explain_menu: MenuState::default(),
            keys: keys::KeysDialog::default(),
            health: None,
            health_requests: HashMap::new(),
            health_generation: 0,
            index_requests: HashMap::new(),
            folder_requests: HashMap::new(),
            key_prompt: keyspace::KeyPrompt::default(),
            chooser: chooser::ChooserDialog::default(),
            name_prompt: server::NamePrompt::default(),
            drop_prompt: server::DropPrompt::default(),
            table_stats: None,
            key_requests: HashMap::new(),
            definitions: HashMap::new(),
            changes: HashMap::new(),
            applying: HashMap::new(),
            exports: HashMap::new(),
            to_write: Vec::new(),
            writing: 0,
            diagram_requests: HashMap::new(),
            diagram_menu: MenuState::default(),
            diagram_export: MenuState::default(),
            reference: None,
            reference_menu: MenuState::default(),
            reference_key: false,
            reference_cell: None,
            cell_editor: None,
            edit_review: None,
            copy_dialog: None,
            copy_choice: (crate::export::Format::Csv, true),
            export_menu: MenuState::default(),
            refresh_select: Default::default(),
            fetch_select: Default::default(),
            tips: data::Tips::default(),
            spare_text: TextInputState::default(),
            spare_area: Default::default(),
            tree_focused: false,
            focus_editor: false,
            toasts: Toasts::new().max_visible(4),
            light: light::Light::default(),
            settings,
            split_main: SplitterState::default(),
            split_editor: SplitterState::default(),
            tree: TreeModel::default(),
            tree_generation: 0,
            tree_state: TreeState::new(),
            tree_filter: TextInputState::default(),
            menu: MenuState::default(),
            grid_menu: MenuState::default(),
            grid_menu_for: None,
            frame: Rc::default(),
            #[cfg(debug_assertions)]
            snapshot: devtools::Snapshot::from_env(),
            area_menu: MenuState::default(),
            fetch_custom: None,
            after_connect: Vec::new(),
            spare_grid: DataGridState::new(),
            spare_editor: CodeEditorState::with_text(""),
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
        shell.load_history();
        #[cfg(debug_assertions)]
        let restores = devtools::restores();
        #[cfg(not(debug_assertions))]
        let restores = true;
        if restores {
            shell.restore_session();
        }
        shell.reload_scripts();
        if shell
            .services
            .vault
            .as_ref()
            .is_some_and(|vault| vault.is_locked())
        {
            shell.vault = VaultDialog::unlocking();
        }
        shell
    }

    fn name(&self, id: ConnectionId) -> String {
        crate::ui::connection_name(&self.services.profiles, &self.explorer, id)
            .unwrap_or_else(|| "Connection".to_owned())
    }

    fn link(&self, id: ConnectionId) -> &Link {
        self.explorer.link(id)
    }

    // ---- backend ------------------------------------------------------

    fn drain(&mut self, cx: &mut EventCx) {
        let events = self.services.backend.drain();
        if !events.is_empty() {
            for event in events {
                self.catalog_moved(&event);
                // What follows a commit may close the window.
                if let Event::TransactionDone {
                    id,
                    command,
                    result,
                } = event
                {
                    self.transaction_done(id, command, result, cx);
                } else {
                    self.handle(event);
                }
            }
            self.rebuild_tree();
            self.load_open_nodes();
            self.follow_diagrams();
            self.schedule_retries(cx);
            self.write_exports(cx);
        }
        self.poll_agent(cx);
        self.ai_step(cx);
        // The helper has the update and waits for Violet to quit.
        // Unsaved text is in the session, and comes back with it.
        if self.updating() && self.keep_session(false) {
            cx.quit();
        }
        cx.notify();
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Connected { id, server } => {
                let name = self.name(id);
                self.toasts.push_success(format!("Connected to {name}"));
                self.explorer.links.insert(id, Link::Online(server));
                self.explorer
                    .metrics
                    .entry(id)
                    .or_default()
                    .connected(Instant::now());
                self.ping(id);
                self.explorer.schemas.insert(id, Loadable::Loading);
                self.load_databases(id);
                self.rebuild_tree();
                self.expand(self.tree.session_node(id));
                self.services.backend.load_schemas(id);
                let ready: Vec<(u64, RunScope)> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.connection == Some(id))
                    .filter_map(|tab| Some((tab.id, *self.queued.get(&tab.id)?)))
                    .collect();
                for (tab, scope) in ready {
                    self.queued.remove(&tab);
                    self.run_tab(tab, scope, false);
                }
                let (now, later) = std::mem::take(&mut self.after_connect)
                    .into_iter()
                    .partition(|(waits, _)| *waits == id);
                self.after_connect = later;
                for (_, run) in now {
                    run(self);
                }
            }
            Event::ConnectFailed { id, error } => {
                if let Some(metrics) = self.explorer.metrics.get_mut(&id) {
                    metrics.connect_failed();
                }
                let name = self.name(id);
                self.explorer
                    .links
                    .insert(id, Link::Failed(error.to_string()));
                self.rebuild_tree();
                self.expand(self.tree.session_node(id));
                let waiting: Vec<u64> = self
                    .tabs
                    .iter()
                    .filter(|tab| tab.connection == Some(id))
                    .map(|tab| tab.id)
                    .collect();
                self.queued.retain(|tab, _| !waiting.contains(tab));
                self.after_connect.retain(|(waits, _)| *waits != id);
                // A password the profile does not keep, or one bound to
                // another server, is asked for rather than reported.
                let ask = match self.profile(id) {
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
                self.explorer.links.insert(id, Link::Offline);
                self.explorer.forget(id);
                self.explorer.transactions.remove(&id);
                if let Some(metrics) = self.explorer.metrics.get_mut(&id) {
                    metrics.closed();
                }
                self.rebuild_tree();
                if let Some(node) = self.tree.session_node(id) {
                    self.tree_state.collapse(node);
                }
            }
            Event::Databases { id, result } => {
                self.explorer
                    .databases
                    .insert(id, Loadable::from_result(result));
            }
            Event::Schemas { id, result } => self.schemas_listed(id, result),
            Event::Objects { id, schema, result } => self.objects_listed(id, schema, result),
            Event::Columns {
                id,
                schema,
                relation,
                result,
            } => {
                self.explorer.columns_loaded(
                    id,
                    schema,
                    relation,
                    result.map(Into::into),
                    Instant::now(),
                );
            }
            Event::ForeignKeys { id, schema, result } => {
                self.explorer.foreign_keys_loaded(
                    id,
                    schema,
                    result.map(Into::into),
                    Instant::now(),
                );
            }
            Event::Transaction { id, state } => {
                self.explorer.transactions.insert(id, state);
            }
            Event::QueryFinished { request, result } => {
                if let Some(connection) = self.ping_requests.remove(&request) {
                    self.pinged(connection, &result);
                    return;
                }
                if let Some((generation, asked)) = self.health_requests.remove(&request) {
                    self.health_answered(generation, asked, result);
                    return;
                }
                if let Some(table) = self.index_requests.remove(&request) {
                    hints_flow::store_indexes(&mut self.explorer, table, &result);
                    return;
                }
                if let Some(folder) = self.folder_requests.remove(&request) {
                    self.folder_read(folder, result);
                    return;
                }
                if let Some(pending) = self.key_requests.remove(&request) {
                    self.key_command_done(pending, &result);
                    return;
                }
                if let Some(reading) = self.definitions.remove(&request) {
                    self.definition_read(reading, result);
                    return;
                }
                if let Some(change) = self.changes.remove(&request) {
                    self.change_done(change, &result);
                    return;
                }
                if let Some(asked) = self.diagram_requests.remove(&request) {
                    self.diagram_columns_read(asked, result);
                    return;
                }
                if self.table_stats_read(request, &result) {
                    return;
                }
                if let Some(applying) = self.applying.remove(&request) {
                    self.edits_applied(applying, &result);
                    return;
                }
                if let Some(pending) = self.exports.remove(&request) {
                    self.export_read(pending, result);
                    return;
                }
                if self.awaits_reference(request) {
                    self.reference_read(request, result);
                    return;
                }
                if let Some((connection, sent)) = self.explains.remove(&request)
                    && result.is_err()
                {
                    crate::ui::undo_explain(&self.services.backend, connection, &sent);
                }
                let Some(tab_id) = self.requests.remove(&request) else {
                    return;
                };
                self.run_finished(tab_id, result);
            }
            Event::Counted { request, result } => self.counted(request, result),
            Event::Entries {
                id,
                schema,
                pattern,
                more,
                result,
            } => self.explorer.keys_listed(id, schema, pattern, more, result),
            Event::KeysMatching {
                id,
                schema,
                prefix,
                result,
            } => {
                // A failed lookup counts as done, so it is not asked again.
                let keys = result.map(|page| page.objects).unwrap_or_default();
                self.explorer
                    .key_matches
                    .insert((id, schema, prefix), Loadable::Ready(keys.into()));
            }
            other => {
                if let Some(other) = self.provider_event(other) {
                    self.task_event(other);
                }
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

    /// Runs `then` on connection `id`, opening it first if need be.
    fn when_connected(&mut self, id: ConnectionId, then: impl FnOnce(&mut Self) + 'static) {
        if self.link(id).is_online() {
            then(self);
        } else {
            self.after_connect.push((id, Box::new(then)));
            self.connect(id);
        }
    }

    /// Connects `id`, with a password typed for this one time when given.
    fn connect_with(&mut self, id: ConnectionId, password: Option<violet_core::Secret>) {
        let Some(profile) = self.profile(id) else {
            return;
        };
        self.explorer.links.insert(id, Link::Connecting);
        self.explorer
            .metrics
            .entry(id)
            .or_default()
            .connecting(Instant::now());
        self.rebuild_tree();
        self.services.backend.connect_to(id, profile, password);
    }

    /// The profile a session opens with.
    fn profile(&self, id: ConnectionId) -> Option<violet_core::ConnectionProfile> {
        crate::ui::session_profile(&self.services.profiles, &self.explorer, id)
    }

    /// Disconnects a connection and the sessions on its other databases.
    fn disconnect(&mut self, id: ConnectionId) {
        self.disconnect_opened(id);
        // It says so now: a slow server takes a while to close.
        self.explorer.links.insert(id, Link::Offline);
        self.services.backend.disconnect(id);
        self.rebuild_tree();
    }

    /// Closes the sessions on other databases of `parent`.
    fn disconnect_opened(&mut self, parent: ConnectionId) {
        for id in self.explorer.opened_under(parent) {
            if self.services.backend.is_connected(id) {
                self.services.backend.disconnect(id);
            }
            self.explorer.links.insert(id, Link::Offline);
        }
    }

    /// Rebuilds the sidebar's tree data after the connections, schemas or
    /// objects changed.
    fn rebuild_tree(&mut self) {
        self.tree_generation += 1;
        self.explorer.languages = self
            .services
            .backend
            .registry()
            .infos()
            .into_iter()
            .map(|info| (info.id.as_str().to_owned(), info.language))
            .collect();
        let connections: Vec<_> = self
            .services
            .profiles
            .all()
            .iter()
            .map(|profile| (profile.id, profile.display_name()))
            .collect();
        self.tree = TreeModel::build(
            &connections,
            &self.explorer,
            &tree::Saved {
                scripts: &self.scripts,
                folders: &self.script_folders,
                profiles: self.services.profiles.all(),
                connection_folders: &self.services.profiles.folders(),
            },
            self.tree_generation,
        );
    }

    fn expand(&mut self, node: Option<NodeId>) {
        if let Some(node) = node {
            self.tree_state.expand(node);
        }
    }

    /// A node was opened or closed in the tree.
    fn tree_toggled(&mut self, node: NodeId, open: bool) {
        if !open {
            return;
        }
        match self.tree.key(node).cloned() {
            Some(NodeKey::Connection(id)) => self.connect(id),
            Some(NodeKey::Database(parent, name, _)) => self.open_database(parent, &name),
            Some(NodeKey::Folder(id, folder)) => {
                if matches!(
                    self.explorer.folders.get(&(id, folder)),
                    None | Some(Loadable::Failed(_))
                ) {
                    self.load_folder(id, folder);
                    self.rebuild_tree();
                }
            }
            Some(NodeKey::Schema(id, schema))
                if self.language(id) == violet_core::Language::Redis =>
            {
                if !self
                    .explorer
                    .keys
                    .get(&(id, schema.clone()))
                    .is_some_and(|keys| keys.listed)
                {
                    self.load_keys(id, &schema, false);
                    self.rebuild_tree();
                }
            }
            Some(NodeKey::Schema(id, schema)) => {
                let listed = self.explorer.objects.contains_key(&(id, schema.clone()));
                if !listed {
                    self.load_objects(id, schema);
                }
            }
            Some(NodeKey::Object(id, object)) if object.kind.is_relation() => {
                self.load_columns(id, &object.schema, &object.name);
            }
            _ => {}
        }
    }

    /// A click on a node, off its chevron. As in DBeaver, a table shows its
    /// data; what `TreeModel::opens_on_click` says was opened by now.
    fn tree_clicked(&mut self, node: NodeId) {
        if let Some(key) = self.tree.key(node).cloned() {
            self.follow_tree(&key);
        }
        match self.tree.key(node) {
            Some(NodeKey::Connection(id)) => {
                let id = *id;
                if matches!(self.link(id), Link::Offline | Link::Failed(_)) {
                    self.expand(Some(node));
                    self.connect(id);
                }
            }
            Some(NodeKey::Database(parent, name, session)) => {
                if !session.is_some_and(|id| self.link(id).is_online()) {
                    let (parent, name) = (*parent, name.clone());
                    self.open_database(parent, &name);
                }
            }
            Some(
                NodeKey::Object(..)
                | NodeKey::Script(_)
                | NodeKey::Item(..)
                | NodeKey::HiddenDatabases(..)
                | NodeKey::MatchKeys(..)
                | NodeKey::MoreKeys(..),
            ) => self.tree_activated(node),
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
            Some(NodeKey::Object(id, object)) if browsable(&object) => {
                self.open_table(id, &object);
            }
            Some(NodeKey::Object(id, object)) if object.kind == ObjectKind::Function => {
                self.open_definition(id, &object.schema, &object.name, object.kind);
            }
            Some(NodeKey::Item(id, Folder::Triggers, item)) => {
                if let (Some(schema), Some(table)) = (&item.schema, &item.table) {
                    self.open_trigger(id, schema, table, &item.name);
                }
            }
            Some(NodeKey::HiddenDatabases(id)) => self.choose_databases(id),
            Some(NodeKey::MatchKeys(id, schema)) => self.ask_key_match(id, schema),
            Some(NodeKey::MoreKeys(id, schema)) => {
                self.load_keys(id, &schema, true);
                self.rebuild_tree();
            }
            Some(NodeKey::Script(script)) => self.open_script(script.path),
            _ => {}
        }
    }

    /// The tree's selection moved to another database of the server the
    /// active editor runs on: the editor switches to it. An editor with no
    /// connection takes it too; running ones and ones with grid changes stay.
    fn follow_tree(&mut self, key: &NodeKey) {
        let session = match key {
            NodeKey::Database(parent, name, _) => self.database_session(*parent, name),
            NodeKey::Scripts(..)
            | NodeKey::ScriptFolder(_)
            | NodeKey::Script(_)
            | NodeKey::ConnectionFolder(_) => None,
            other => other.connection(),
        };
        let root = |shell: &Self, id| {
            let opened = shell.explorer.opened.get(&id);
            opened.map_or(id, |(parent, _)| *parent)
        };
        let (Some(session), Some(tab)) = (session, self.tabs.get(self.active)) else {
            return;
        };
        let follows = tab.is_editor()
            && tab.running.is_none()
            && !tab.reading.has_changes()
            && tab.connection != Some(session)
            && tab
                .connection
                .is_none_or(|current| root(self, current) == root(self, session));
        if follows {
            let (tab, moved) = (tab.id, tab.connection.is_some());
            if moved {
                self.info(format!("The editor now runs on {}", self.name(session)));
            }
            self.set_tab_connection(tab, session);
        }
    }

    fn open_tab(&mut self, connection: Option<ConnectionId>, sql: &str) -> u64 {
        let id = self.next_tab;
        self.next_tab += 1;
        // Editors of the last session keep the numbers they had.
        let name = connection.map(|connection| self.name(connection));
        let title = (id..)
            .map(|number| match &name {
                Some(name) => format!("{name} · {number}"),
                None => format!("Query {number}"),
            })
            .find(|title| !self.tabs.iter().any(|tab| tab.title == *title))
            .unwrap_or_default();
        self.tabs.push(Tab::new(id, title, connection, sql));
        self.doc_tabs.open(id);
        self.resync_tabs();
        // The next frame takes the cursor there; the wake asks for one.
        self.focus_editor = true;
        (self.wake)();
        id
    }

    /// The editor of a tab just opened, once: where the cursor goes, unless
    /// a dialog has it.
    fn editor_to_focus(&mut self) -> Option<higanbana_gpui::ElementId> {
        let asked = std::mem::take(&mut self.focus_editor);
        let tab = self.tabs.get(self.active)?;
        (asked && !self.dialog_open()).then(|| ("editor", tab.id as usize).into())
    }

    /// Closes a tab, whatever its script holds; `ask_close` asks first.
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
        if self
            .reference
            .as_ref()
            .is_some_and(|open| open.tab == tab.id)
        {
            self.reference = None;
        }
        self.doc_tabs.close(tab.id);
        self.resync_tabs();
    }

    /// F2 outside the tree: edits the cell picked in the grid; else renames
    /// what a data tab shows, on the server, or the tab in the strip.
    fn rename_front(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let id = tab.id;
        let picked = tab
            .grid()
            .filter(|_| !tab.shows_diagram())
            .and_then(|grid| {
                let cell = grid.state.selection.focus?;
                Some(grid.order().cell(cell))
            });
        if let Some(cell) = picked {
            if tab.can_edit(cell) {
                self.edit_cell(id, cell);
            }
            return;
        }
        let (Some(connection), Some(view)) = (tab.connection, tab.reading.view.clone()) else {
            self.doc_tabs.start_rename(id, &tab.title);
            return;
        };
        if view.subtype.is_some() {
            let object = DbObject {
                schema: view.schema,
                name: view.relation,
                kind: ObjectKind::Key,
                comment: None,
                estimated_rows: None,
                subtype: view.subtype,
                detail: None,
            };
            self.ask_key(connection, &object, crate::ui::key_flow::KeyOp::Rename);
            return;
        }
        let kind = match self
            .explorer
            .objects
            .get(&(connection, view.schema.clone()))
        {
            Some(Loadable::Ready(objects)) => objects
                .iter()
                .find(|object| object.name == view.relation && object.kind.is_relation())
                .map(|object| object.kind),
            _ => None,
        };
        self.ask_name(
            connection,
            server::Target::Relation {
                schema: view.schema,
                name: view.relation,
                kind: kind.unwrap_or(ObjectKind::Table),
            },
        );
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
        self.tabs.sort_by_key(|tab| {
            order
                .iter()
                .position(|id| *id == tab.id)
                .unwrap_or(usize::MAX)
        });
        self.active = self
            .doc_tabs
            .active
            .and_then(|id| self.tabs.iter().position(|tab| tab.id == id))
            .unwrap_or(0)
            .min(self.tabs.len().saturating_sub(1));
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
        .icon(|id| {
            let open = !self.tree_state.filter().is_empty() || self.tree_state.is_expanded(id);
            model.icon(id, open)
        })
        .icon_color(|id| {
            model
                .tint(id, &theme)
                .or_else(|| self.tree_state.is_selected(id).then_some(theme.link))
        })
        .label_weight(|id| model.weight(id))
        .status(|id| model.status(id))
        .detail(|id| model.detail(id).map(Into::into))
        .detail_right(true)
        .detail_font(higanbana_gpui::element::CODE_FONT)
        .indent(14.0)
        .row_inset(6.0, 1.0)
        .filter_by(|id, filter| model.matches(id, filter))
        .child_state(|id| model.child_state(id))
        .detail_color(|_| Some(theme::dim(&theme)))
        .status_color(|id| {
            // Mixed, and not translucent: the dot is always drawn opaque.
            (model.status(id) == Some(NodeStatus::Idle))
                .then(|| theme.sidebar.lerp(theme::dim(&theme), 0.6))
        })
        .tooltip(|id| model.tip(id))
        .toggle_on_click_if(|id| model.opens_on_click(id))
        .on_click(|shell: &mut Self, node, _| shell.tree_clicked(node))
        .empty(if self.tree_state.filter().is_empty() {
            div()
                .flex_col()
                .items_center()
                .gap(6.0)
                .child(text("No connections yet").font_weight(600))
                .child(text("Add one to start exploring.").text_color(theme.muted_foreground))
                .child(
                    Button::new("empty-connection", "New connection")
                        .size(ComponentSize::Sm)
                        .icon(icon("plus"))
                        .on_click(|shell: &mut Self, _, cx| {
                            shell.new_connection();
                            cx.notify();
                        })
                        .render(cx),
                )
        } else {
            text("Nothing matches").text_color(theme.muted_foreground)
        })
        .on_toggle(|shell: &mut Self, node, open, _| shell.tree_toggled(node, open))
        .on_activate(|shell: &mut Self, node, _| shell.tree_activated(node))
        .on_retry(
            |shell: &mut Self, node, _| match shell.tree.key(node).cloned() {
                Some(NodeKey::Connection(id)) => shell.retry_connection(id),
                Some(NodeKey::Database(parent, name, session)) => match session {
                    Some(id) if shell.link(id).is_online() => shell.refresh_connection(id),
                    _ => shell.open_database(parent, &name),
                },
                Some(NodeKey::Folder(id, Folder::Schemas)) => shell.refresh_connection(id),
                Some(NodeKey::Folder(id, folder)) => {
                    shell.load_folder(id, folder);
                    shell.rebuild_tree();
                }
                Some(NodeKey::Schema(id, schema))
                    if shell.language(id) == violet_core::Language::Redis =>
                {
                    shell.load_keys(id, &schema, false);
                    shell.rebuild_tree();
                }
                Some(NodeKey::Schema(id, schema)) => {
                    shell.load_objects(id, schema);
                    shell.rebuild_tree();
                }
                Some(NodeKey::Object(id, object)) => {
                    shell.load_columns(id, &object.schema, &object.name);
                    shell.rebuild_tree();
                }
                _ => {}
            },
        )
        .on_select(|shell: &mut Self, selected, _| {
            let key = selected.first().and_then(|node| shell.tree.key(*node));
            if let Some(id) = key.and_then(NodeKey::connection) {
                shell.selected = Some(id);
            }
        })
        .draggable(|id| {
            matches!(
                model.key(id),
                Some(
                    NodeKey::Script(_)
                        | NodeKey::ScriptFolder(_)
                        | NodeKey::Connection(_)
                        | NodeKey::ConnectionFolder(_)
                )
            )
        })
        .on_drop(|shell: &mut Self, dragged, target, at, cx| {
            shell.drop_nodes(dragged, target, at);
            cx.notify();
        })
        .context_menu(
            &self.menu,
            |shell: &mut Self| &mut shell.menu,
            |node| self.menu_items(node),
        )
        .render(cx);

        let area = ContextMenu::new("tree-area", &self.area_menu, |shell: &mut Self| {
            &mut shell.area_menu
        })
        .items([
            MenuItem::action("New connection", |shell: &mut Self, _| {
                shell.new_connection();
            })
            .icon("plus"),
            MenuItem::action("New folder…", |shell: &mut Self, _| {
                shell.ask_connection_folder("");
            })
            .icon("folder"),
        ])
        .render(cx);

        div()
            .id("sidebar-in")
            .enter(Enter::from(-14.0, 0.0), motion::REVEAL)
            .size_full()
            .flex_col()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .child(
                div()
                    .h(40.0)
                    .pl(14.0)
                    .pr(8.0)
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .child(
                        text("Connections")
                            .text_size(12.5)
                            .font_weight(600)
                            .text_color(theme.foreground),
                    )
                    .child(
                        div()
                            .gap(2.0)
                            .items_center()
                            .children(self.services.vault.as_ref().map(|_| {
                                self.act(
                                    cx,
                                    ("master-password", "lock", "Master password"),
                                    false,
                                    |shell, _| shell.open_vault(),
                                )
                            }))
                            .child(self.act(
                                cx,
                                ("new-folder", "folder", "New folder"),
                                false,
                                |shell, _| shell.ask_connection_folder(""),
                            ))
                            .child(self.act(
                                cx,
                                ("new-connection", "plus", "New connection"),
                                false,
                                |shell, _| shell.new_connection(),
                            )),
                    ),
            )
            .child(
                div().px(12.0).pb(8.0).flex_shrink_0().child(
                    Input::new("tree-filter", &self.tree_filter, |shell: &mut Self| {
                        &mut shell.tree_filter
                    })
                    .prefix("search")
                    .placeholder("Filter objects")
                    .height(28.0)
                    .on_change(|shell: &mut Self, filter, cx| {
                        shell.tree_state.set_filter(filter.trim());
                        cx.notify();
                    })
                    .render(cx),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(0.0)
                    .pb(8.0)
                    .text_color(theme.foreground)
                    .on_key_down(|shell: &mut Self, event, cx| {
                        let bare = event.mods == higanbana_gpui::Modifiers::default();
                        if event.key == higanbana_gpui::Key::Delete && bare && shell.delete_node() {
                            cx.stop_propagation();
                            cx.notify();
                        }
                    })
                    // Below the rows is the top level.
                    .on_drop::<TreeDrag>(|shell: &mut Self, drag, _, cx| {
                        shell.file_nodes(&drag.ids, "");
                        cx.notify();
                    })
                    // A row opens its own menu first.
                    .on_mouse_down(|shell: &mut Self, event, cx| {
                        if event.button == higanbana_gpui::gfx::MouseButton::Right
                            && !shell.menu.is_open()
                        {
                            shell.area_menu.open_at(event.position);
                            cx.notify();
                        }
                    })
                    .child(tree)
                    .child(area),
            )
            .children(self.task_panel(cx))
    }

    /// The context menu of a node: the actions that
    /// this shell can run.
    fn menu_items(&self, node: NodeId) -> Vec<MenuItem<Self>> {
        let Some(key) = self.tree.key(node).cloned() else {
            return Vec::new();
        };
        let id = match &key {
            NodeKey::ConnectionFolder(folder) => return self.folder_items(folder),
            _ => match key.connection() {
                Some(id) => id,
                None => return Vec::new(),
            },
        };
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
            MenuItem::action(label, move |shell: &mut Self, cx| {
                shell.copy_text(&value, cx);
            })
            .icon("copy")
        };
        let redis = self.language(id) == violet_core::Language::Redis;
        let sql = self.language(id) == violet_core::Language::Sql;
        let database_diagram = || {
            MenuItem::action("ER diagram", move |shell: &mut Self, _| {
                shell.open_database_diagram(id);
            })
            .icon("workflow")
        };
        // Backup and restore, on all of the connection or on `objects`; a
        // Redis restore runs on the server's side, not over a connection.
        let archive = move |backup: &'static str, objects: Vec<violet_core::ObjectRef>| {
            let mut items = vec![
                MenuItem::separator(),
                MenuItem::action(backup, move |shell: &mut Self, _| {
                    shell.open_task(id, violet_core::TaskKind::Backup, objects.clone());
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
                self.move_menu(id),
                MenuItem::action("Delete", move |shell: &mut Self, _| {
                    shell.confirm_delete = Some(id);
                })
                .icon("trash-2")
                .shortcut("delete"),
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
                        shell.disconnect_asking(id);
                    })
                    .icon("power"),
                    MenuItem::action("Server health", move |shell: &mut Self, _| {
                        shell.open_health(id);
                    })
                    .icon("activity"),
                    MenuItem::separator(),
                    copy("Copy name", self.name(id)),
                ];
                let scope = Explorer::database_scope(id);
                let mut at = 2;
                if matches!(
                    self.family(id),
                    crate::dialect::Family::Postgres | crate::dialect::Family::MySql
                ) {
                    items.insert(
                        at,
                        MenuItem::action("New database…", move |shell: &mut Self, _| {
                            shell.ask_name(id, server::Target::NewDatabase);
                        })
                        .icon("plus"),
                    );
                    at += 1;
                }
                if redis
                    || self
                        .services
                        .profiles
                        .get(id)
                        .is_some_and(|profile| profile.show_all_databases)
                {
                    items.insert(
                        at,
                        MenuItem::action("Choose databases…", move |shell: &mut Self, _| {
                            shell.choose_databases(id);
                        })
                        .icon("funnel"),
                    );
                    at += 1;
                }
                if self.explorer.database_filters.contains_key(&scope) {
                    items.insert(
                        at,
                        MenuItem::action("Show all databases", move |shell: &mut Self, _| {
                            shell.set_tree_filter(TreeFilter::Databases, &scope, None);
                        })
                        .icon("funnel"),
                    );
                }
                if sql {
                    items.insert(at, database_diagram());
                }
                items.extend(archive("Backup…", Vec::new()));
                items.extend(manage());
                items
            }
            NodeKey::Database(parent, name, session) => {
                let mut items = if session.is_some() && online {
                    let mut items = vec![
                        new_editor(String::new()),
                        MenuItem::action("Refresh", move |shell: &mut Self, _| {
                            shell.refresh_connection(id);
                        })
                        .icon("refresh-cw"),
                    ];
                    if sql {
                        items.push(database_diagram());
                    }
                    // Its own database closes with the connection.
                    if id != parent {
                        items.push(
                            MenuItem::action("Disconnect", move |shell: &mut Self, _| {
                                shell.disconnect_asking(id);
                            })
                            .icon("power"),
                        );
                    }
                    items
                } else {
                    let name = name.clone();
                    vec![
                        MenuItem::action("Connect", move |shell: &mut Self, _| {
                            shell.open_database(parent, &name);
                        })
                        .icon("plug"),
                    ]
                };
                let task = |label: &'static str, kind: violet_core::TaskKind| {
                    let name = name.clone();
                    MenuItem::action(label, move |shell: &mut Self, _| {
                        if let Some(id) = shell.database_session(parent, &name) {
                            shell.open_task(id, kind, Vec::new());
                        }
                    })
                };
                items.extend([
                    MenuItem::separator(),
                    task("Backup…", violet_core::TaskKind::Backup).icon("archive"),
                    task("Restore…", violet_core::TaskKind::Restore).icon("archive-restore"),
                    MenuItem::separator(),
                ]);
                let family = self.family(parent);
                if family == crate::dialect::Family::Postgres {
                    let name = name.clone();
                    items.push(renaming(
                        MenuItem::action("Rename…", move |shell: &mut Self, _| {
                            shell.ask_name(parent, server::Target::Database(name.clone()));
                        })
                        .icon("pencil"),
                    ));
                }
                items.push(copy("Copy name", name.clone()));
                // The connection's own is in use.
                if matches!(
                    family,
                    crate::dialect::Family::Postgres | crate::dialect::Family::MySql
                ) && session != Some(parent)
                {
                    items.push(
                        MenuItem::action("Delete database…", move |shell: &mut Self, _| {
                            shell.ask_drop_database(parent, &name);
                        })
                        .icon("trash-2")
                        .shortcut("delete"),
                    );
                }
                items
            }
            NodeKey::Folder(_, folder) => {
                let mut items = Vec::new();
                if folder == Folder::Schemas {
                    items.push(
                        MenuItem::action("Choose schemas…", move |shell: &mut Self, _| {
                            shell.choose_schemas(id);
                        })
                        .icon("funnel"),
                    );
                }
                if folder == Folder::Schemas
                    && let Some(scope) = self.explorer.schema_scope(id)
                    && self.explorer.schema_filters.contains_key(&scope)
                {
                    items.push(
                        MenuItem::action("Show all schemas", move |shell: &mut Self, _| {
                            shell.set_tree_filter(TreeFilter::Schemas, &scope, None);
                        })
                        .icon("funnel"),
                    );
                }
                items.push(
                    MenuItem::action("Refresh", move |shell: &mut Self, _| {
                        if folder == Folder::Schemas {
                            shell.refresh_connection(id);
                        } else {
                            shell.load_folder(id, folder);
                            shell.rebuild_tree();
                        }
                    })
                    .icon("refresh-cw"),
                );
                items
            }
            NodeKey::Item(_, _, item) => {
                let mut items = Vec::new();
                if let (Some(schema), Some(table)) = (item.schema, item.table) {
                    let name = item.name.clone();
                    items.push(
                        MenuItem::action("Open definition", move |shell: &mut Self, _| {
                            shell.open_trigger(id, &schema, &table, &name);
                        })
                        .icon("file-code"),
                    );
                }
                items.push(copy("Copy name", item.name));
                items
            }
            NodeKey::MatchKeys(_, schema)
            | NodeKey::NoKeys(_, schema)
            | NodeKey::MoreKeys(_, schema) => self.keyspace_items(id, schema),
            NodeKey::HiddenDatabases(..) => vec![
                MenuItem::action("Choose databases…", move |shell: &mut Self, _| {
                    shell.choose_databases(id);
                })
                .icon("funnel"),
            ],
            NodeKey::Schema(_, schema) if redis => self.keyspace_items(id, schema),
            NodeKey::Object(_, object) if object.kind == ObjectKind::Key => {
                self.key_items(id, &object)
            }
            NodeKey::Scripts(..) | NodeKey::ScriptFolder(_) | NodeKey::Script(_) => {
                self.script_items(&key)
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
                items.extend(archive("Backup…", Vec::new()));
                items.extend(manage());
                items
            }
            NodeKey::Schema(_, schema) => {
                let target = violet_core::ObjectRef {
                    schema: schema.clone(),
                    name: None,
                };
                // Postgres finds the names an editor leaves unqualified in
                // the schema it was opened on.
                let postgres = self.family(id) == crate::dialect::Family::Postgres;
                let start = if postgres {
                    format!("SET search_path TO {};\n\n", self.quoted(id, &schema))
                } else {
                    String::new()
                };
                let mut items = vec![
                    new_editor(start),
                    MenuItem::action("Refresh", {
                        let schema = schema.clone();
                        move |shell: &mut Self, _| {
                            shell.refresh_schema(id, &schema);
                        }
                    })
                    .icon("refresh-cw"),
                    MenuItem::separator(),
                ];
                if postgres {
                    let schema = schema.clone();
                    items.push(renaming(
                        MenuItem::action("Rename…", move |shell: &mut Self, _| {
                            shell.ask_name(id, server::Target::Schema(schema.clone()));
                        })
                        .icon("pencil"),
                    ));
                }
                if sql {
                    let schema = schema.clone();
                    items.insert(
                        1,
                        MenuItem::action("ER diagram", move |shell: &mut Self, _| {
                            shell.open_diagram(id, vec![schema.clone()]);
                        })
                        .icon("workflow"),
                    );
                }
                items.push(copy("Copy name", schema));
                items.extend(archive("Backup schema…", vec![target]));
                items
            }
            NodeKey::ConnectionFolder(_) | NodeKey::Group(..) | NodeKey::Nothing(..) => Vec::new(),
            NodeKey::Column(.., column) => vec![copy("Copy name", column.name)],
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
                        self.quoted(id, &object.schema),
                        self.quoted(id, &object.name)
                    )));
                }
                if sql && diagram::drawn(object.kind) {
                    let target = object.clone();
                    items.push(
                        MenuItem::action("ER diagram", move |shell: &mut Self, _| {
                            shell.open_table_diagram(id, &target.schema, &target.name);
                        })
                        .icon("workflow"),
                    );
                }
                if matches!(
                    object.kind,
                    ObjectKind::Table | ObjectKind::MaterializedView
                ) {
                    let target = object.clone();
                    items.push(
                        MenuItem::action("Table statistics…", move |shell: &mut Self, _| {
                            shell.open_table_stats(id, &target.schema, &target.name);
                        })
                        .icon("activity"),
                    );
                }
                if matches!(
                    object.kind,
                    ObjectKind::Function | ObjectKind::View | ObjectKind::MaterializedView
                ) {
                    let target = object.clone();
                    items.push(
                        MenuItem::action("Open definition", move |shell: &mut Self, _| {
                            shell.open_definition(id, &target.schema, &target.name, target.kind);
                        })
                        .icon("file-code"),
                    );
                }
                let target = object.clone();
                items.push(renaming(
                    MenuItem::action("Rename…", move |shell: &mut Self, _| {
                        shell.ask_name(
                            id,
                            server::Target::Relation {
                                schema: target.schema.clone(),
                                name: target.name.clone(),
                                kind: target.kind,
                            },
                        );
                    })
                    .icon("pencil"),
                ));
                items.push(copy("Copy name", object.name.clone()));
                items.push(copy(
                    "Copy qualified name",
                    format!(
                        "{}.{}",
                        self.quoted(id, &object.schema),
                        self.quoted(id, &object.name)
                    ),
                ));
                if object.kind.is_relation() {
                    items.extend(archive(
                        "Backup table…",
                        vec![violet_core::ObjectRef {
                            schema: object.schema.clone(),
                            name: Some(object.name),
                        }],
                    ));
                }
                items
            }
        }
    }

    fn tab_strip(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let theme = cx.theme().clone();
        let tag = |id: ConnectionId| self.profile(id)?.color.map(theme::tag);
        let tabs = DocumentTabs::new("doc-tabs", &self.doc_tabs, |shell: &mut Self| {
            &mut shell.doc_tabs
        })
        .tabs(self.tabs.iter().map(|tab| {
            DocTab::new(tab.id, tab.title.clone())
                .icon(match &tab.reading.view {
                    Some(view) if view.subtype.is_some() => "key",
                    Some(_) => "table",
                    None if tab.diagram.is_some() => "workflow",
                    None => "file-code",
                })
                .loading(tab.running.is_some() || self.queued.contains_key(&tab.id))
                .unsaved(tab.unsaved())
                .color(tab.connection.and_then(tag))
        }))
        .menu_items(|id| self.tab_menu_items(id))
        .on_select(|shell: &mut Self, _, _| shell.resync_tabs())
        .on_close(|shell: &mut Self, id, _| shell.ask_close(id))
        .on_close_many(|shell: &mut Self, ids, _| shell.ask_close_all(ids))
        .on_reorder(|shell: &mut Self, _, _, _| shell.resync_tabs())
        .on_rename(|shell: &mut Self, id, name, _| {
            shell.rename_tab(id, name.trim());
        })
        .render(cx);
        let menu = ContextMenu::new("strip-menu", &self.strip_menu, |shell: &mut Self| {
            &mut shell.strip_menu
        })
        .items_for(|_| self.strip_items())
        .render(cx);
        div()
            .h(44.0)
            .px(8.0)
            .gap(4.0)
            .items_center()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .flex_1()
                    .min_w(0.0)
                    // The strip's own menu: a tab takes the clicks on it.
                    .on_mouse_down(|shell: &mut Self, event, cx| {
                        if event.button == higanbana_gpui::gfx::MouseButton::Right {
                            shell.strip_menu.open_at(event.position);
                            cx.notify();
                        }
                    })
                    .child(tabs)
                    .child(menu),
            )
            .child(
                div()
                    .id("new-tab")
                    .size(28.0)
                    .rounded(theme.radius)
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .softly()
                    .hover({
                        let c = theme.list_hover;
                        move |s| s.bg(c)
                    })
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.open_tab(shell.front_connection(), "");
                        cx.notify();
                    })
                    .child(icon("plus")),
            )
    }

    fn toolbar(&self, cx: &mut RenderCx<'_, Self>, tab: &Tab) -> Element<Self> {
        let theme = cx.theme().clone();
        let running = tab.running.is_some() || self.queued.contains_key(&tab.id);
        let run = Button::new("run", if running { "Running…" } else { "Run" })
            .icon(icon("play"))
            .disabled(running)
            .on_click(|shell: &mut Self, _, cx| {
                shell.run_active(RunScope::Statement);
                cx.notify();
            })
            .render(cx);
        let hint = |label: &str, command| format!("{label} ({})", keys::hint(command));
        let run = self.tip(
            cx,
            "run-tip",
            hint("Run statement", Command::RunStatement),
            run,
        );
        let script = Button::new("run-script", "Run script")
            .variant(Variant::Ghost)
            .disabled(running)
            .on_click(|shell: &mut Self, _, cx| {
                shell.run_active(RunScope::Script);
                cx.notify();
            })
            .render(cx);
        let script = self.tip(
            cx,
            "run-script-tip",
            hint("Run script", Command::RunScript),
            script,
        );
        let format = self.act(
            cx,
            (
                "format-sql",
                "braces",
                hint("Format the selection, or the whole script", Command::Format),
            ),
            false,
            |shell, cx| shell.command(Command::Format, cx),
        );
        let find = self.act(
            cx,
            (
                "open-find",
                "search",
                format!(
                    "Find ({}), replace ({})",
                    keys::hint(Command::Find),
                    keys::hint(Command::Replace)
                ),
            ),
            false,
            |shell, cx| shell.command(Command::Find, cx),
        );
        // Names give way to icons when the agent or a narrow window leaves
        // little room: the connection has to stay in sight.
        let narrow = cx
            .bounds("toolbar")
            .is_some_and(|bounds| bounds.size.width < NARROW_TOOLBAR);
        let explain = self.explain_button(cx, tab, running, narrow);
        let ask = self.ai_button(cx, tab, narrow);
        let file = self.script_button(cx, tab, narrow);
        let picker = self.connection_picker(cx, tab);
        let history = IconButton::new("open-history", "clock")
            .size(ComponentSize::Sm)
            .on_click(|shell: &mut Self, _, cx| {
                shell.open_history();
                cx.notify();
            });
        let history = self
            .tipped(
                history,
                "open-history",
                format!("Query history ({})", keys::hint(Command::History)),
            )
            .render(cx);
        let stop = running.then(|| {
            let id = tab.id;
            let stop =
                IconButton::new("cancel-run", "stop").on_click(move |shell: &mut Self, _, cx| {
                    shell.cancel_run(id);
                    cx.notify();
                });
            let stop = self
                .tipped(stop, "cancel-run", hint("Cancel", Command::Cancel))
                .render(cx);
            div()
                .rounded(theme.radius)
                .bg(theme.destructive.alpha(0.14))
                .text_color(theme.destructive)
                .child(stop)
                .appear("cancel-run-in")
        });
        let transaction = self.transaction_controls(cx, tab);
        let split = (!transaction.is_empty()).then(|| chrome::rule(&theme));
        div()
            .id("toolbar")
            .track_bounds()
            .h(46.0)
            .px(12.0)
            .gap(6.0)
            .items_center()
            .flex_shrink_0()
            .child(run)
            .children(stop)
            .child(script)
            .child(explain)
            .child(chrome::rule(&theme))
            .child(ask)
            .child(format)
            .child(find)
            .child(file)
            .children(split)
            .children(transaction)
            .child(div().flex_1())
            .child(history)
            .child(picker)
    }

    /// The Explain menu: SQL and MongoDB explain a query; Redis has no
    /// plans, so its menu profiles the key of a command.
    fn explain_button(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: &Tab,
        running: bool,
        narrow: bool,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let connection = tab.connection.or(self.selected);
        let language = connection.map_or(violet_core::Language::Sql, |id| self.language(id));
        let redis = language == violet_core::Language::Redis;
        let label = if redis { "Analyze" } else { "Explain" };
        let label = (!narrow).then_some(label);
        let trigger = chrome::tool(&theme, "explain-trigger", "zap", label);
        if running {
            return trigger.opacity(0.5).disabled(true);
        }
        let item = |label: &'static str, command: Command, scope: RunScope| {
            let item = MenuItem::action(label, move |shell: &mut Self, _| {
                shell.run_active(scope);
            });
            match keys::keystroke(command) {
                Some(stroke) => item.keystroke(&stroke),
                None => item,
            }
        };
        let mut items = vec![item(
            if redis {
                "Profile the key"
            } else {
                "Explain plan"
            },
            Command::Explain,
            RunScope::Explain,
        )];
        if !redis {
            items.push(item(
                if language == violet_core::Language::Sql {
                    "Explain analyze (writes rolled back)"
                } else {
                    "Explain analyze (reads only)"
                },
                Command::ExplainAnalyze,
                RunScope::ExplainAnalyze,
            ));
        }
        // Only Postgres counts pages and can leave the clock out.
        if connection.is_some_and(|id| self.family(id) == crate::dialect::Family::Postgres) {
            let id = tab.id;
            items.push(MenuItem::separator());
            items.push(MenuItem::check(
                "Buffers: pages each step touched (analyze)",
                tab.explain.buffers,
                move |shell: &mut Self, _| {
                    if let Some(tab) = shell.tabs.iter_mut().find(|tab| tab.id == id) {
                        tab.explain.buffers = !tab.explain.buffers;
                    }
                },
            ));
            items.push(MenuItem::check(
                "Timing: off, analyze costs less but shows no times",
                tab.explain.timing,
                move |shell: &mut Self, _| {
                    if let Some(tab) = shell.tabs.iter_mut().find(|tab| tab.id == id) {
                        tab.explain.timing = !tab.explain.timing;
                    }
                },
            ));
        }
        let menu = DropdownMenu::new(
            "explain-menu",
            &self.explain_menu,
            |shell: &mut Self| &mut shell.explain_menu,
            trigger,
        )
        .items(items)
        .render(cx);
        self.tip(
            cx,
            "explain-tip",
            if redis {
                "The type, size, encoding and time to live of the key the command uses"
            } else {
                "How the server runs the statement under the cursor"
            },
            menu,
        )
    }
}

impl View for Shell {
    fn render(&mut self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        self.sync_task();
        self.tree_focused = cx.is_focused("sidebar-tree");
        self.resync_tabs();
        self.assist_step(cx);
        self.sync_reading();
        self.watch_pings(cx);
        self.confirm_update();
        self.follow_history(cx);
        self.follow_light(cx.now());
        #[cfg(debug_assertions)]
        self.start_snapshot(cx);
        if let Some(editor) = self.editor_to_focus() {
            cx.request_focus(editor);
        }
        let theme = cx.theme().clone();
        self.frame.follow(theme.dark);
        let active = self.active.min(self.tabs.len().saturating_sub(1));
        let syntax = theme::syntax(&theme);

        let editor_area = match self.tabs.get(active) {
            Some(tab) if tab.shows_diagram() => self.diagram_area(cx, tab),
            Some(tab) if tab.reading.view.is_some() => self.data_area(cx, tab),
            Some(tab) => {
                let id = tab.id;
                let editor = CodeEditor::new(
                    ("editor", tab.id as usize),
                    &tab.editor,
                    move |shell: &mut Self| shell.editor_at(active),
                )
                .syntax(syntax)
                .font_size(13.0)
                .gutter(true)
                .wrap(true)
                // The caret and its line say where the keyboard is.
                .bordered(false)
                .completion_triggers(assist::triggers(self.tab_language(tab)))
                .completion_mut(move |shell: &mut Self, request| shell.complete(id, request))
                .hover(move |shell: &Self, text, at| shell.hover(id, text, at))
                .signature(move |shell: &Self, text, at| shell.signature(id, text, at))
                .diagnostics(self.marks(tab))
                .on_accept(|shell: &mut Self, item, _| shell.completion_accepted(item))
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
                    .on_resize_end(|shell: &mut Self, sizes, _| {
                        // A collapsed panel keeps the size it had.
                        if let [_, results] = split_fractions(sizes)[..]
                            && sizes[1] > 1.0
                        {
                            shell.settings.results_share = results;
                            shell.save_settings();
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
            None => self.welcome(cx),
        };

        self.watch_session(cx);
        let main = div()
            .size_full()
            .flex_col()
            .min_w(0.0)
            // With nothing open the page has the window to itself.
            .children((!self.tabs.is_empty()).then(|| self.tab_strip(cx)))
            .child(editor_area);
        let split = if self.settings.sidebar {
            let sidebar = self.sidebar(cx);
            Splitter::horizontal("split-main", &self.split_main, |shell: &mut Self| {
                &mut shell.split_main
            })
            .line_color(theme.sidebar_border)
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
            .on_resize_end(|shell: &mut Self, sizes, _| {
                let Some(&width) = sizes.first() else {
                    return;
                };
                if width >= 160.0 {
                    shell.settings.sidebar_width = width;
                } else {
                    // Dragged shut: the toggle brings it back as it was.
                    shell.settings.sidebar = false;
                    shell.split_main = SplitterState::default();
                }
                shell.save_settings();
            })
            .render(cx)
        } else {
            main
        };
        let split = if self.agent.panel.open {
            let agent = self.agent_panel(cx);
            Splitter::horizontal("split-agent", &self.split_agent, |shell: &mut Self| {
                &mut shell.split_agent
            })
            .line_color(theme.sidebar_border)
            .panel(Panel::new(split).flex().min(520.0))
            .panel(
                Panel::new(
                    agent
                        .id("agent-in")
                        .enter(Enter::from(24.0, 0.0), motion::REVEAL),
                )
                .size(PanelSize::Px(380.0))
                .min(280.0)
                .max(640.0),
            )
            .render(cx)
        } else {
            split
        };
        let mut dialogs = self.connection_dialogs(cx);
        dialogs.push(self.ai_dialog(cx));
        dialogs.push(self.vault_dialog(cx));
        dialogs.push(self.keys_dialog(cx));
        dialogs.push(self.health_dialog(cx));
        dialogs.push(self.run_review_dialog(cx));
        dialogs.push(self.script_prompt_dialog(cx));
        dialogs.push(self.close_dialog(cx));
        dialogs.push(self.revisions_dialog(cx));
        dialogs.extend(self.task_dialogs(cx));
        dialogs.push(self.key_prompt_dialog(cx));
        dialogs.push(self.chooser_dialog(cx));
        dialogs.extend(self.server_dialogs(cx));
        dialogs.push(self.cell_dialog(cx));
        dialogs.push(self.edit_review_dialog(cx));
        dialogs.push(self.copy_dialog(cx));
        dialogs.push(self.history_window(cx));
        dialogs.push(self.transaction_dialog(cx));
        dialogs.push(self.providers_dialog(cx));
        dialogs.extend(self.project_dialogs(cx));
        let (title, status) = (self.title_bar(cx), self.status_bar(cx));
        if let Some(tab) = self.tabs.get_mut(active) {
            chrome::drawn(tab);
        }
        let toaster =
            Toaster::new("toasts", &self.toasts, |shell: &mut Self| &mut shell.toasts).render(cx);
        div()
            .size_full()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(13.0)
            .child(title)
            .child(div().w_full().flex_1().min_h(0.0).child(split))
            .child(status)
            .children(dialogs)
            .child(toaster)
    }

    fn on_close(&mut self, cx: &mut EventCx) -> bool {
        self.closes_window(cx)
    }
}

impl Shell {
    /// The state of the grid of tab `tab`, for `DataGrid`'s lens.
    fn grid_state(&mut self, tab: u64) -> &mut DataGridState {
        let found = self
            .tabs
            .iter()
            .position(|t| t.id == tab && t.grid().is_some());
        match found.map(|index| &mut self.tabs[index].outcome) {
            Some(Some(Outcome::Rows(grid))) => &mut grid.state,
            _ => &mut self.spare_grid,
        }
    }

    /// The editor of tab `index`, or of the last one when tabs closed since.
    fn editor_at(&mut self, index: usize) -> &mut CodeEditorState {
        let last = self.tabs.len().saturating_sub(1);
        match self.tabs.get_mut(index.min(last)) {
            Some(tab) => &mut tab.editor,
            None => &mut self.spare_editor,
        }
    }
}

/// Whether double clicking an object opens its rows.
const fn browsable(object: &DbObject) -> bool {
    !matches!(object.kind, ObjectKind::Function | ObjectKind::Sequence)
}

fn message(label: &str, color: Color) -> Element<Shell> {
    div()
        .flex_1()
        .p(16.0)
        .text_color(color)
        .child(text(label.to_owned()))
}

/// `item` with the keys that rename.
fn renaming(item: MenuItem<Shell>) -> MenuItem<Shell> {
    match keys::keystroke(Command::Rename) {
        Some(stroke) => item.keystroke(&stroke),
        None => item,
    }
}

/// Whether SQL reads `name` as it is written, with no quotes.
fn plain_ident(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl Shell {
    /// `name` as the SQL of connection `id` takes it: quoted its own way
    /// when it has to be.
    fn quoted(&self, id: ConnectionId, name: &str) -> String {
        if plain_ident(name) {
            name.to_owned()
        } else {
            violet_core::Dialect::quote_ident(&self.dialect(id), name)
        }
    }
}
