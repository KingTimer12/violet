//! The shell without a window: events go in, and what it would draw is laid
//! out. Nothing here reaches a server or the keychain.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use higanbana_gpui::anim::Animator;
use higanbana_gpui::components::{DataGrid, GridTarget};
use higanbana_gpui::layout::TextMeasurer;
use higanbana_gpui::prelude::*;
use higanbana_gpui::testing::Headless;
use higanbana_gpui::{Modifiers, MouseButton, Size, Stats, TextStyle, Tree, size};
use violet_app::Event;
use violet_core::ports::SecretStore;
use violet_core::{
    ColumnInfo, ConnectionId, ConnectionProfile, DbError, DbObject, ErrorKind, ForeignKey,
    ObjectKind, ServerInfo,
};
use violet_storage::{AppDirs, JsonFile, MemorySecretStore, ScriptStore};

use super::{Outcome, Shell, theme};
use crate::completion::Need;
use crate::settings::Settings;
use crate::ui::Services;
use crate::ui::mcp_flow::Workbench as _;
use crate::ui::state::{Folder, Link, Loadable, TreeFilter};

/// A shell on a folder of its own, with one saved connection.
pub(super) struct Fixture {
    pub(super) shell: Shell,
    pub(super) id: ConnectionId,
    root: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

pub(super) fn fixture() -> Fixture {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "violet-gpui-{}-{}",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut services = services(&root);
    let mut profile = ConnectionProfile::new(violet_core::DriverId::new("postgres"), 5432);
    profile.name = "Shop".into();
    profile.database = "shop".into();
    let id = profile.id;
    services.profiles.upsert(profile, None).expect("it saves");
    let mut shell = Shell::new(services, Settings::default(), Arc::new(|| {}));
    shell.open_tab(Some(id), "");
    Fixture { shell, id, root }
}

/// What a launch on the files of `root` starts with.
fn services(root: &std::path::Path) -> Services {
    let dirs = AppDirs::at(root);
    let project = dirs.project(None);
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let wasm = violet_wasm::Runtime::new(None).expect("a wasm runtime");
    let index = violet_providers::DEFAULT_INDEX.parse().expect("an index");
    let providers = violet_providers::Providers::new(dirs.providers_dir(), wasm, index);
    let backend = violet_app::Backend::start(
        Arc::new(providers),
        Arc::clone(&secrets),
        Arc::new(violet_storage::MemoryResultCache::default()),
        || {},
    )
    .expect("a backend");
    let repository = violet_storage::JsonProfileRepository::new(&project.profiles_file);
    let (profiles, _) = violet_app::ProfileService::load(Arc::new(repository), secrets);
    Services {
        backend,
        profiles,
        settings: JsonFile::new(dirs.settings_file()),
        providers_dir: dirs.providers_dir(),
        history: Arc::new(violet_storage::JsonLinesHistory::new(
            dirs.history_file(),
            10,
        )),
        session: JsonFile::new(project.session_file),
        scripts: ScriptStore::new(project.scripts_dir),
        dirs,
        updates: None,
        update_receipt: None,
        vault: None,
    }
}

/// Violet opened again on the same files.
fn relaunch(fixture: &Fixture) -> Shell {
    let services = services(&fixture.root);
    Shell::new(services, Settings::default(), Arc::new(|| {}))
}

fn table(name: &str) -> DbObject {
    DbObject {
        schema: "public".into(),
        name: name.into(),
        kind: ObjectKind::Table,
        comment: None,
        estimated_rows: None,
        subtype: None,
        detail: None,
    }
}

/// Connected, with `public` and its table `orders` listed.
pub(super) fn connect(shell: &mut Shell, id: ConnectionId) {
    shell.handle(Event::Connected {
        id,
        server: ServerInfo {
            version: "PostgreSQL 17.2".into(),
            database: "shop".into(),
            user: "me".into(),
        },
    });
    shell.handle(Event::Schemas {
        id,
        result: Ok(vec!["public".into()]),
    });
    shell.handle(Event::Objects {
        id,
        schema: "public".into(),
        result: Ok(vec![table("orders")]),
    });
    shell.rebuild_tree();
}

struct Monospace;

impl TextMeasurer for Monospace {
    fn measure(&mut self, text: &str, style: &TextStyle, max_width: Option<f32>) -> Size {
        let wide = text.chars().count() as f32 * style.size * 0.6;
        let line = style.size * 1.4;
        match max_width {
            Some(max) if style.wrap && wide > max && max > 0.0 => {
                size(max, line * (wide / max).ceil())
            }
            _ => size(wide, line),
        }
    }
}

/// Draws a few frames, for what depends on the one before; returns the last.
pub(super) fn draw(shell: &mut Shell) -> Tree<Shell> {
    let theme = theme::for_choice(shell.settings.theme);
    let window = size(1360.0, 860.0);
    let mut animator = Animator::default();
    let mut tree = Tree::new();
    for _ in 0..3 {
        let mut cx = RenderCx::new(
            &theme,
            BackendKind::default(),
            &[],
            Stats::default(),
            &mut animator,
        );
        cx.load_tree_state(&tree, window);
        let root = shell.render(&mut cx);
        tree.rebuild(root, &TextStyle::default(), window, &mut Monospace);
    }
    tree
}

#[test]
fn the_catalog_loads_what_the_ai_needs() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let needs = shell.schema_for_ai(id).needs;
    assert_eq!(
        needs,
        [
            Need::Columns("public".into(), "orders".into()),
            Need::ForeignKeys("public".into()),
        ]
    );
    shell.load_needs(id, needs);
    shell.handle(Event::Columns {
        id,
        schema: "public".into(),
        relation: "orders".into(),
        result: Ok(vec![ColumnInfo {
            name: "customer_id".into(),
            data_type: "bigint".into(),
            nullable: false,
            primary_key: false,
            default: None,
            comment: None,
        }]),
    });
    shell.handle(Event::ForeignKeys {
        id,
        schema: "public".into(),
        result: Ok(vec![ForeignKey {
            name: "fk".into(),
            schema: "public".into(),
            table: "orders".into(),
            columns: vec!["customer_id".into()],
            ref_schema: "public".into(),
            ref_table: "customers".into(),
            ref_columns: vec!["id".into()],
        }]),
    });
    let schema = shell.schema_for_ai(id);
    assert!(schema.needs.is_empty());
    assert!(schema.text.contains("customer_id bigint NOT NULL"));
    assert!(
        schema
            .text
            .contains("orders(customer_id) -> public.customers(id)")
    );
    assert_eq!(shell.product(Some(id)), "PostgreSQL 17.2");
    // Refreshing drops them, so that a changed table is read again.
    shell.refresh_connection(id);
    assert_eq!(shell.schema_for_ai(id).needs.len(), 2);
}

#[test]
fn a_failed_load_is_asked_again_before_it_stands() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let fail = |shell: &mut Shell| {
        shell.handle(Event::Columns {
            id,
            schema: "public".into(),
            relation: "orders".into(),
            result: Err(DbError::new(ErrorKind::Query, "busy")),
        });
        shell.explorer.retries.next_due(std::time::Instant::now())
    };
    assert!(fail(shell).is_some_and(|wait| wait <= Duration::from_millis(250)));
    let later = std::time::Instant::now() + Duration::from_secs(5);
    assert_eq!(shell.explorer.retries.due(later).len(), 1);
    assert!(fail(shell).is_some());
    shell.explorer.retries.due(later);
    assert!(fail(shell).is_none());
}

#[test]
fn disconnecting_forgets_the_catalog() {
    let mut fixture = fixture();
    let id = fixture.id;
    connect(&mut fixture.shell, id);
    fixture.shell.handle(Event::Disconnected { id });
    assert!(matches!(fixture.shell.link(id), Link::Offline));
    assert!(fixture.shell.explorer.objects.is_empty());
}

#[test]
fn answers_go_in_the_editor_and_never_run() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let tab = shell.tabs[shell.active].id;
    shell.place_in_editor(tab, None, "SELECT 1");
    let editor = &shell.tabs[shell.active].editor;
    assert_eq!(editor.text(), "SELECT 1;\n");
    assert_eq!(editor.selection(), 0..9);
    assert!(shell.requests.is_empty() && shell.queued.is_empty());
}

fn composer() -> higanbana_gpui::ElementId {
    higanbana_gpui::components::ChatPanel::<Shell>::input_id("agent-chat")
}

#[test]
fn the_chat_says_what_the_agent_panel_holds() {
    use crate::ui::agent_flow::Entry;
    use higanbana_gpui::components::ChatRole;

    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    shell.agent.panel.open = true;
    let entries = &mut shell.agent.panel.entries;
    entries.push(Entry::User("list the orders".into()));
    entries.push(Entry::Notice {
        text: "one moment".into(),
        error: false,
    });
    shell.sync_chat();
    let roles: Vec<ChatRole> = shell.agent.chat.messages().iter().map(|m| m.role).collect();
    assert_eq!(roles, [ChatRole::User, ChatRole::Entry(1)]);

    // Another conversation in its place.
    shell.agent.panel.entries = vec![Entry::User("and the lines".into())];
    draw(shell);
    let chat = &shell.agent.chat;
    assert_eq!(chat.len(), 1);
    assert_eq!(chat.messages()[0].text(), "and the lines");
}

#[test]
fn the_window_draws_with_the_agent_and_a_failed_run() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let tree = draw(shell);
    assert!(tree.find("run").is_some() && tree.find(composer()).is_none());
    assert!(tree.find("fix-with-ai").is_none());

    shell.agent.panel.open = true;
    let active = shell.active;
    shell.tabs[active].outcome = Some(Outcome::Failed(DbError::new(ErrorKind::Query, "no")));
    let tree = draw(shell);
    let panel = tree.rect(tree.find(composer()).expect("the composer"));
    assert!(
        panel.size.width > 200.0 && panel.origin.x > 900.0,
        "{panel:?}"
    );
    assert!(panel.origin.y + panel.size.height <= 860.0, "{panel:?}");
    assert!(tree.find("fix-with-ai").is_some());
}

#[test]
fn every_icon_the_shell_names_exists() {
    let sources = [
        include_str!("mod.rs"),
        include_str!("agent.rs"),
        include_str!("ai.rs"),
        include_str!("health.rs"),
        include_str!("keys.rs"),
        include_str!("plan.rs"),
        include_str!("connection.rs"),
        include_str!("tasks.rs"),
        include_str!("vault.rs"),
        include_str!("scripts.rs"),
        include_str!("revisions.rs"),
        include_str!("tree.rs"),
        include_str!("folders.rs"),
        include_str!("keyspace.rs"),
        include_str!("chooser.rs"),
        include_str!("server.rs"),
        include_str!("data.rs"),
        include_str!("diagram.rs"),
        include_str!("edit.rs"),
        include_str!("export.rs"),
        include_str!("reference.rs"),
        include_str!("results.rs"),
        include_str!("grid.rs"),
        include_str!("chrome.rs"),
        include_str!("history.rs"),
        include_str!("projects.rs"),
        include_str!("providers.rs"),
        include_str!("pulse.rs"),
        include_str!("transactions.rs"),
    ];
    higanbana_gpui::icon::register(super::icons::set());
    for source in sources {
        let named = source.split("icon(\"").skip(1);
        // `IconButton::new(id, "name")`, and `small` in the agent panel.
        let buttons = source
            .lines()
            .filter(|line| line.contains("IconButton::new(\"") || line.contains(" small(\""))
            .filter_map(|line| line.split(", \"").nth(1));
        for part in named.chain(buttons) {
            let name = part.split('"').next().unwrap_or_default();
            assert!(higanbana_gpui::icon::exists(name), "no icon {name}");
        }
    }
}

#[test]
fn the_shortcuts_and_health_dialogs_draw() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    shell.open_keys();
    assert!(draw(shell).find("keys-done").is_some());
    shell.keys.open = false;
    shell.open_health(id);
    assert!(shell.health.is_some());
    draw(shell);
}

/// Saves the active editor as `name`, as the prompt does.
fn save_as(shell: &mut Shell, name: &str, comment: &str) -> PathBuf {
    shell.save_script(shell.tabs[shell.active].id, "");
    assert!(shell.script_prompt.is_open());
    assert!(draw(shell).find("script-name").is_some());
    shell.script_prompt.name.set_text(name);
    shell.script_prompt.comment.set_text(comment);
    shell.submit_script_prompt();
    assert!(
        !shell.script_prompt.is_open(),
        "{:?}",
        shell.script_prompt.error
    );
    let file = shell.tabs[shell.active].file.as_ref();
    file.expect("a file").path.clone()
}

fn type_in(shell: &mut Shell, text: &str) {
    let active = shell.active;
    shell.tabs[active].editor.set_text(text);
}

fn labels(shell: &Shell, parent: higanbana_gpui::components::NodeId) -> Vec<String> {
    match shell.tree.children(parent) {
        higanbana_gpui::components::Children::Nodes(kids) => kids
            .iter()
            .map(|kid| shell.tree.name(*kid).to_owned())
            .collect(),
        other => panic!("no children: {other:?}"),
    }
}

#[test]
fn a_script_is_saved_listed_and_opened_again() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    type_in(shell, "SELECT 1;");
    let path = save_as(shell, "100% sales", "first");
    assert_eq!(std::fs::read_to_string(&path).expect("a file"), "SELECT 1;");
    let tab = &shell.tabs[shell.active];
    assert_eq!(tab.title, "100% sales");
    assert!(!tab.unsaved());

    let root = shell.tree.connection_node(id).expect("the connection");
    assert_eq!(
        labels(shell, root),
        ["Scripts", "Schemas", "Triggers", "Roles", "Extensions"]
    );
    let scripts = shell.tree.scripts_node(id, "", "").expect("its scripts");
    assert_eq!(labels(shell, scripts), ["100% sales"]);

    // Open already: its tab comes forward.
    shell.open_tab(Some(id), "");
    let tabs = shell.tabs.len();
    shell.open_script(path.clone());
    assert_eq!(shell.tabs.len(), tabs);
    assert!(shell.tabs[shell.active].file.is_some());
    // Closed: it opens on its connection.
    shell.close_tab(shell.active);
    shell.open_script(path);
    let tab = &shell.tabs[shell.active];
    assert_eq!((tab.connection, tab.editor.text()), (Some(id), "SELECT 1;"));

    // Another script cannot take its name.
    shell.open_tab(Some(id), "SELECT 2;");
    shell.save_script(shell.tabs[shell.active].id, "");
    shell.script_prompt.name.set_text("100% sales");
    shell.submit_script_prompt();
    assert!(shell.script_prompt.is_open() && shell.script_prompt.error.is_some());
    draw(shell);
}

#[test]
fn scripts_show_while_the_connection_fails() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    save_as(shell, "q", "");
    shell
        .explorer
        .links
        .insert(id, Link::Failed("refused".into()));
    shell.rebuild_tree();
    let root = shell.tree.connection_node(id).expect("the connection");
    assert_eq!(labels(shell, root), ["Scripts"]);
    assert_eq!(
        shell.tree.child_state(root),
        Some(higanbana_gpui::components::ChildState::Error("refused"))
    );
    draw(shell);
}

#[test]
fn a_script_of_another_database_opens_a_session_there() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let path = shell.services.scripts.path_for(id, "audit", "log", "sql");
    violet_storage::scripts::write(&path, "SELECT 1").expect("it is written");
    shell.reload_scripts();
    let scripts = shell.tree.scripts_node(id, "", "").expect("its scripts");
    assert_eq!(labels(shell, scripts), ["log"]);
    let higanbana_gpui::components::Children::Nodes(kids) = shell.tree.children(scripts) else {
        panic!("no scripts");
    };
    assert_eq!(shell.tree.detail(kids[0]), Some("audit"));
    shell.open_script(path);
    let session = shell.tabs[shell.active].connection.expect("a session");
    assert_ne!(session, id);
    assert_eq!(shell.name(session), "Shop · audit");
    let profile = shell.profile(session).expect("a profile");
    assert_eq!((profile.id, profile.database.as_str()), (id, "audit"));
    // Deleting the connection takes the session with it.
    shell.delete_connection(id);
    assert!(shell.explorer.opened.is_empty());
    assert_eq!(shell.tabs[shell.active].connection, None);
}

#[test]
fn closing_asks_about_unsaved_scripts() {
    use super::scripts::CloseAnswer;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    type_in(shell, "SELECT 1;");
    let path = save_as(shell, "q", "");
    let mut cx = EventCx::default();
    assert!(shell.closes_window(&mut cx));

    type_in(shell, "SELECT 2;");
    let tab = shell.tabs[shell.active].id;
    assert!(!shell.closes_window(&mut cx));
    assert!(draw(shell).find("close-discard").is_some());
    shell.close_confirm = None;

    assert!(!shell.ask_close(tab) && !shell.ask_close(tab));
    assert_eq!(shell.close_confirm.as_ref().map(|c| c.tabs.len()), Some(1));
    shell.answer_close(CloseAnswer::Save, &mut cx);
    assert!(shell.tabs.iter().all(|t| t.id != tab));
    assert_eq!(std::fs::read_to_string(&path).expect("a file"), "SELECT 2;");

    // Not saving leaves the file as it was.
    shell.open_script(path.clone());
    type_in(shell, "SELECT 3;");
    let tab = shell.tabs[shell.active].id;
    assert!(!shell.ask_close(tab));
    shell.answer_close(CloseAnswer::Discard, &mut cx);
    assert!(shell.tabs.iter().all(|t| t.id != tab));
    assert_eq!(std::fs::read_to_string(&path).expect("a file"), "SELECT 2;");
}

#[test]
fn a_script_that_cannot_be_saved_stays_open() {
    use super::scripts::CloseAnswer;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let path = save_as(shell, "q", "");
    // A folder where the file was: writing over it fails.
    std::fs::remove_file(&path).expect("it goes");
    std::fs::create_dir_all(path.join("in the way")).expect("a folder");
    type_in(shell, "SELECT 2;");
    let tab = shell.tabs[shell.active].id;
    assert!(!shell.ask_close(tab));
    shell.answer_close(CloseAnswer::Save, &mut EventCx::default());
    let tab = shell.tabs.iter().find(|t| t.id == tab).expect("still open");
    assert_eq!(tab.editor.text(), "SELECT 2;");
}

#[test]
fn moving_and_renaming_keep_the_editor_and_the_history() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    type_in(shell, "SELECT 1;");
    let old = save_as(shell, "q", "why");
    let tab = shell.tabs[shell.active].id;
    shell
        .services
        .scripts
        .create_folder(id, "shop", "a")
        .expect("a folder");
    shell
        .services
        .scripts
        .create_folder(id, "shop", "b")
        .expect("a folder");
    shell.reload_scripts();
    let node = |shell: &Shell, folder: &str| {
        let node = shell.tree.scripts_node(id, "shop", folder);
        node.expect("a node")
    };
    let script = shell.tree.children(node(shell, ""));
    let higanbana_gpui::components::Children::Nodes(kids) = script else {
        panic!("no scripts");
    };
    let script = *kids.last().expect("the script");
    let target = node(shell, "a");
    shell.drop_scripts(&[script], target);
    // Then its folder goes into the other, and the script gets a new name.
    let (from, to) = (node(shell, "a"), node(shell, "b"));
    shell.drop_scripts(&[from], to);
    shell.rename_tab(tab, "r");

    let file = shell.tabs[shell.active].file.as_ref().expect("a file");
    let path = file.path.clone();
    assert!(path.ends_with("b/a/r.sql") && path.exists() && !old.exists());
    assert_eq!(shell.tabs[shell.active].title, "r");
    let store = &shell.services.scripts;
    let versions = store.revisions(&path).expect("a history");
    assert_eq!(versions.len(), 1);
    assert_eq!(store.revision_note(&path, versions[0].id).comment, "why");
    // Dropped on itself, a folder stays.
    let at = node(shell, "b/a");
    shell.drop_scripts(&[at], at);
    assert!(path.exists());
}

#[test]
fn an_earlier_version_is_shown_commented_and_restored() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    type_in(shell, "SELECT 1;\n-- same");
    // It ran before it was saved: the version says how.
    let active = shell.active;
    shell.tabs[active].origin = (0, "SELECT 1;".into());
    shell.tabs[active].measured = Some((Duration::from_millis(42), Some(1)));
    let path = save_as(shell, "q", "first");
    type_in(shell, "SELECT 2;\n-- same");
    let mut cx = EventCx::default();
    let tab = shell.tabs[active].id;
    shell.save_script(tab, "second");

    shell.open_revisions(path.clone());
    let d = &shell.revisions;
    assert_eq!((d.versions.len(), d.selected), (2, 1));
    assert_eq!(d.comment.text(), "first");
    let old = &d.versions[1];
    assert_eq!((old.added, old.removed), (1, 1));
    let run = old.note.performance.as_ref().and_then(|p| p.run.as_ref());
    assert_eq!(run.expect("a run").rows, Some(1));
    // The statement measured is gone from the second version.
    assert!(d.versions[0].note.performance.is_none());
    let tree = draw(shell);
    let restore = tree.rect(tree.find("revision-restore").expect("the button"));
    assert!(
        restore.origin.y + restore.size.height <= 860.0,
        "{restore:?}"
    );
    let diff = tree.rect(
        tree.find(higanbana_gpui::components::DiffView::<Shell>::scroll_id(
            "revisions-diff",
        ))
        .expect("the diff"),
    );
    assert!(
        diff.size.width > 400.0 && diff.size.height > 100.0,
        "{diff:?}"
    );
    assert_eq!(shell.revisions.diff.stats(), (1, 1));
    shell.revisions.shown = crate::ui::revisions_flow::View::Full;
    shell.compare_revision();
    assert!(shell.revisions.diff.is_identical());
    let lines = shell.revisions.diff.old_len();
    assert_eq!(shell.revisions.diff.rows().len(), lines, "nothing folded");
    draw(shell);

    // A comment typed is kept when another version is picked.
    shell.revisions.comment.set_text("the first one");
    shell.select_revision(0, &mut cx);
    assert_eq!(shell.revisions.comment.text(), "second");
    shell.select_revision(1, &mut cx);
    assert_eq!(shell.revisions.comment.text(), "the first one");
    let kept = shell.revisions.versions[1].revision.id;
    assert_eq!(
        shell.services.scripts.revision_note(&path, kept).comment,
        "the first one"
    );

    shell.restore_revision();
    assert!(!shell.revisions.open);
    let tab = &mut shell.tabs[active];
    assert_eq!(tab.editor.text(), "SELECT 1;\n-- same");
    assert!(tab.unsaved());
    // The file waits for a save, and undo brings the text back.
    assert!(
        std::fs::read_to_string(&path)
            .expect("a file")
            .contains("SELECT 2")
    );
    assert!(tab.editor.undo());
    assert_eq!(tab.editor.text(), "SELECT 2;\n-- same");
}

#[test]
fn the_editors_are_written_a_moment_after_they_change() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let mut app = Headless::new(1360.0, 860.0);
    app.settle(shell);
    type_in(shell, "SELECT 1;");
    app.update(shell, |_, cx| cx.notify());
    let written = |shell: &Shell| {
        let session = shell.services.session.read().expect("it reads");
        session.is_some_and(|session| session.tabs.iter().any(|tab| tab.sql == "SELECT 1;"))
    };
    assert!(!written(shell));
    app.advance(shell, Duration::from_secs(2));
    assert!(written(shell));
}

#[test]
fn the_open_editors_come_back() {
    let mut fixture = fixture();
    let id = fixture.id;
    connect(&mut fixture.shell, id);
    type_in(&mut fixture.shell, "SELECT 1;");
    let path = save_as(&mut fixture.shell, "report", "");
    type_in(&mut fixture.shell, "SELECT 2;");
    let shell = &mut fixture.shell;
    shell.open_tab(Some(id), "never saved");
    let last = shell.open_tab(None, "third");
    let first = shell.tabs[0].id;
    shell.doc_tabs.select(first);
    shell.resync_tabs();
    assert!(shell.keep_session(false));

    let again = relaunch(&fixture);
    let texts: Vec<_> = again.tabs.iter().map(|tab| tab.editor.text()).collect();
    assert_eq!(texts, ["SELECT 2;", "never saved", "third"]);
    assert_eq!(again.active, 0);
    let titles =
        |shell: &Shell| -> Vec<String> { shell.tabs.iter().map(|tab| tab.title.clone()).collect() };
    assert_eq!(titles(&again), titles(&fixture.shell));
    // The script still knows its file, and that it differs from it.
    let file = again.tabs[0].file.as_ref().expect("a file");
    assert_eq!((&file.path, file.saved.as_str()), (&path, "SELECT 1;"));
    assert!(again.tabs[0].unsaved());
    assert_eq!(again.tabs[0].connection, Some(id));
    assert_eq!((again.selected, again.tabs[2].connection), (Some(id), None));

    // A new editor takes no title in use.
    fixture.shell.close_tab_id(first);
    fixture.shell.close_tab_id(last);
    assert!(fixture.shell.keep_session(false));
    let mut again = relaunch(&fixture);
    again.open_tab(Some(id), "");
    let names = titles(&again);
    assert_ne!(names[0], names[1]);

    // The script's file is gone: its text stays, with no file.
    let shell = &mut fixture.shell;
    shell.open_script(path.clone());
    type_in(shell, "only here");
    assert!(shell.keep_session(false));
    std::fs::remove_file(&path).expect("it was there");
    let again = relaunch(&fixture);
    let tab = &again.tabs[again.active];
    assert_eq!((tab.editor.text(), tab.file.is_none()), ("only here", true));
}

#[test]
fn changes_not_saved_can_be_dropped_on_closing() {
    let mut fixture = fixture();
    let id = fixture.id;
    connect(&mut fixture.shell, id);
    type_in(&mut fixture.shell, "SELECT 1;");
    save_as(&mut fixture.shell, "report", "");
    type_in(&mut fixture.shell, "SELECT 2;");
    let shell = &mut fixture.shell;
    shell.open_tab(None, "never saved");
    let mut cx = EventCx::default();
    assert!(!shell.closes_window(&mut cx));
    shell.answer_close(super::scripts::CloseAnswer::Discard, &mut cx);
    let again = relaunch(&fixture);
    let texts: Vec<_> = again.tabs.iter().map(|tab| tab.editor.text()).collect();
    assert_eq!(texts, ["SELECT 1;", "never saved"]);
}

#[test]
fn an_edit_asks_for_one_write() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    assert!(shell.keep_session(false));
    draw(shell);
    assert!(!shell.session.waiting);
    type_in(shell, "SELECT 1;");
    draw(shell);
    assert!(shell.session.waiting);
    assert!(shell.keep_session(false));
    let kept = shell.services.session.read().expect("it reads");
    assert_eq!(kept.expect("a session").tabs[0].sql, "SELECT 1;");
}

#[test]
fn editors_that_cannot_be_kept_hold_the_window_once() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    type_in(shell, "only here");
    // A folder where the file goes: it cannot be replaced.
    let path = shell.services.session.path().to_owned();
    std::fs::create_dir_all(path.join("in the way")).expect("a folder");
    let mut cx = EventCx::default();
    assert!(!shell.closes_window(&mut cx));
    assert!(shell.closes_window(&mut cx));
}

#[test]
fn a_session_that_cannot_be_read_is_set_aside() {
    let fixture = fixture();
    let path = fixture.shell.services.session.path().to_owned();
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
    std::fs::write(&path, "{ not json").expect("it writes");
    let mut again = relaunch(&fixture);
    assert!(again.tabs.is_empty());
    again.open_tab(None, "new");
    assert!(again.keep_session(false));
    let aside = std::fs::read_to_string(path.with_extension("broken.json"));
    assert_eq!(aside.expect("a copy"), "{ not json");
}

/// The active editor under the keyboard: keys go through the window's tree.
struct Typist<'a> {
    shell: &'a mut Shell,
    tree: Tree<Shell>,
    cx: EventCx,
}

impl<'a> Typist<'a> {
    fn new(shell: &'a mut Shell) -> Self {
        let mut typist = Self {
            tree: draw(shell),
            shell,
            cx: EventCx::default(),
        };
        typist.draw();
        typist
    }

    fn draw(&mut self) {
        self.tree = draw(self.shell);
        let id = self.shell.tabs[self.shell.active].id;
        let editor = higanbana_gpui::ElementId::from(("editor", id as usize));
        self.tree.focus(editor);
    }

    fn write(&mut self, text: &str) {
        for c in text.chars() {
            assert!(self.tree.char_input(c, self.shell, &mut self.cx));
            self.draw();
        }
    }

    fn press(&mut self, stroke: &str) {
        let stroke = higanbana_gpui::Keystroke::parse(stroke).expect("a stroke");
        let event = higanbana_gpui::KeyEvent {
            key: stroke.key,
            mods: higanbana_gpui::Modifiers {
                ctrl: stroke.ctrl,
                shift: stroke.shift,
                alt: stroke.alt,
                ..Default::default()
            },
            repeat: false,
        };
        self.tree.key_down(&event, self.shell, &mut self.cx);
        self.draw();
    }

    fn list(&self) -> Vec<String> {
        let editor = &self.shell.tabs[self.shell.active].editor;
        editor
            .completion_items()
            .map(|(item, ..)| item.label.clone())
            .collect()
    }

    fn text(&self) -> &str {
        self.shell.tabs[self.shell.active].editor.text()
    }
}

fn column(name: &str) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: "integer".into(),
        nullable: false,
        default: None,
        primary_key: false,
        comment: None,
    }
}

fn columns_arrive(shell: &mut Shell, id: ConnectionId) {
    let event = Event::Columns {
        id,
        schema: "public".into(),
        relation: "orders".into(),
        result: Ok(vec![column("id"), column("total")]),
    };
    shell.catalog_moved(&event);
    shell.handle(event);
}

#[test]
fn the_list_follows_the_typing_and_the_catalog() {
    let mut fixture = fixture();
    let id = fixture.id;
    connect(&mut fixture.shell, id);
    let mut typist = Typist::new(&mut fixture.shell);
    // A table goes after `FROM `: the list opens by itself.
    typist.write("SELECT * FROM ");
    assert!(
        typist.list().contains(&"orders o".to_owned()),
        "{:?}",
        typist.list()
    );
    typist.write("or");
    assert_eq!(typist.list()[0], "orders o");
    typist.press("enter");
    assert!(
        typist.text().starts_with("SELECT * FROM orders o"),
        "{}",
        typist.text()
    );
    assert!(typist.list().is_empty());

    // The columns are not loaded: they are asked for, and come in.
    let end = typist.text().len();
    let active = typist.shell.active;
    typist.shell.tabs[active].editor.set_caret(end, false);
    typist.write(" WHERE o.");
    assert!(typist.shell.tabs[active].editor.completion_loading());
    let key = (id, "public".to_owned(), "orders".to_owned());
    assert!(matches!(
        typist.shell.explorer.columns[&key],
        Loadable::Loading
    ));
    columns_arrive(typist.shell, id);
    typist.draw();
    assert!(
        typist.list().contains(&"total".to_owned()),
        "{:?}",
        typist.list()
    );
    assert!(!typist.shell.tabs[active].editor.completion_loading());
    // The choice goes back to the best match as the word grows.
    typist.press("down");
    typist.write("to");
    assert_eq!(typist.list(), ["total"]);
    typist.press("tab");
    assert!(
        typist.text().ends_with("WHERE o.total"),
        "{}",
        typist.text()
    );

    // Nothing in a string; Escape closes, Ctrl+Space opens.
    typist.write(" = 1 AN");
    assert!(!typist.list().is_empty());
    typist.press("escape");
    assert!(typist.list().is_empty());
    typist.press("ctrl-space");
    assert!(typist.list().contains(&"AND".to_owned()));
    typist.press("escape");
    typist.write("D 'or");
    assert!(typist.list().is_empty());
}

#[test]
fn what_was_accepted_comes_first() {
    let mut fixture = fixture();
    let id = fixture.id;
    connect(&mut fixture.shell, id);
    let mut typist = Typist::new(&mut fixture.shell);
    typist.write("s");
    let before = typist.list();
    typist.press("down");
    typist.press("enter");
    typist.shell.open_tab(Some(id), "");
    typist.draw();
    typist.write("s");
    assert_eq!(typist.list()[0], before[1], "{before:?}");
}

#[test]
fn insert_columns_fit_inside_the_closed_parenthesis() {
    let mut fixture = fixture();
    let id = fixture.id;
    connect(&mut fixture.shell, id);
    columns_arrive(&mut fixture.shell, id);
    let mut typist = Typist::new(&mut fixture.shell);
    typist.write("INSERT INTO orders (");
    assert_eq!(typist.text(), "INSERT INTO orders ()");
    assert!(!typist.list().is_empty());
    typist.press("enter");
    let (open, close) = (
        typist.text().matches('(').count(),
        typist.text().matches(')').count(),
    );
    assert_eq!(open, close, "{}", typist.text());
}

#[test]
fn problems_are_marked_once_the_text_stands_still() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    shell.open_tab(Some(id), "SELECT * FROM nope;\n");
    let active = shell.active;
    draw(shell);
    assert!(shell.marks(&shell.tabs[active]).is_empty());
    std::thread::sleep(crate::diagnostics::Tracker::SETTLE);
    draw(shell);
    let marks = shell.marks(&shell.tabs[active]);
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(marks[0].range, 14..18);
    let tab = shell.tabs[active].id;
    let text = "SELECT * FROM nope;\n";
    let hover = shell.hover(tab, text, 15).expect("a tooltip");
    assert_eq!(hover.title, marks[0].message);
    // The one the cursor is in is left alone, but still told.
    shell.tabs[active].editor.set_caret(16, false);
    assert!(shell.marks(&shell.tabs[active]).is_empty());
    assert!(shell.hover(tab, text, 15).is_some());
    shell.tabs[active].editor.set_caret(0, false);
    // The table is there after all.
    let event = Event::Objects {
        id,
        schema: "public".into(),
        result: Ok(vec![table("orders"), table("nope")]),
    };
    shell.catalog_moved(&event);
    shell.handle(event);
    draw(shell);
    assert!(shell.marks(&shell.tabs[active]).is_empty());
}

#[test]
fn a_failed_run_marks_where_it_failed() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let active = shell.active;
    type_in(shell, "-- é\nSELECT nope;");
    let tab = &mut shell.tabs[active];
    tab.origin = (6, "SELECT nope;".into());
    tab.sent = "EXPLAIN SELECT nope".into();
    let mut error = DbError::new(ErrorKind::Query, "no such column");
    error.position = Some(16);
    tab.outcome = Some(Outcome::Failed(error));
    let marks = shell.marks(&shell.tabs[active]);
    assert_eq!(marks.len(), 1);
    assert_eq!(
        &shell.tabs[active].editor.text()[marks[0].range.clone()],
        "nope"
    );
    assert_eq!(marks[0].message, "no such column");
    // Once that text is changed the place means nothing.
    type_in(shell, "-- é\nSELECT 1;");
    assert!(shell.marks(&shell.tabs[active]).is_empty());
}

#[test]
fn a_click_in_the_editor_takes_the_typing() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let mut tree = draw(shell);
    let id = shell.tabs[shell.active].id;
    let editor = higanbana_gpui::ElementId::from(("editor", id as usize));
    let area = tree.rect(tree.find(editor).expect("an editor"));
    assert!(
        area.size.height > 100.0 && area.size.width > 300.0,
        "{area:?}"
    );

    let middle = higanbana_gpui::point(
        area.origin.x + area.size.width / 2.0,
        area.origin.y + area.size.height / 2.0,
    );
    let (button, mods) = (
        higanbana_gpui::MouseButton::Left,
        higanbana_gpui::Modifiers::default(),
    );
    let mut cx = EventCx::default();
    tree.mouse_down(middle, button, mods, shell, &mut cx);
    tree.mouse_up(middle, button, mods, shell, &mut cx);
    assert_eq!(tree.focused(), Some(editor));
    assert!(tree.char_input('x', shell, &mut cx));
    assert_eq!(shell.tabs[shell.active].editor.text(), "x");
}

#[test]
fn slow_filters_are_hinted_once_the_indexes_arrive() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let text = "SELECT * FROM orders WHERE total = 1;\n";
    shell.open_tab(Some(id), text);
    let active = shell.active;
    shell.tabs[active].editor.set_caret(text.len(), false);
    draw(shell);
    assert!(shell.index_requests.is_empty(), "the text still moves");
    std::thread::sleep(crate::diagnostics::Tracker::SETTLE);
    draw(shell);
    // Asked for once, however many frames are drawn.
    let key = (id, "public".to_owned(), "orders".to_owned());
    assert_eq!(shell.index_requests.len(), 1);
    assert!(matches!(shell.explorer.indexes[&key], Loadable::Loading));
    assert!(matches!(shell.explorer.columns[&key], Loadable::Loading));
    assert!(shell.marks(&shell.tabs[active]).is_empty());

    let indexes = |column: &str| {
        let mut set = violet_core::ResultSet::default();
        set.rows.push([Some("orders_index"), Some(column)]);
        violet_core::QueryOutput {
            sets: vec![set],
            ..Default::default()
        }
    };
    let request = *shell.index_requests.keys().next().expect("a request");
    columns_arrive(shell, id);
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(indexes("id")),
    });
    draw(shell);
    let marks = shell.marks(&shell.tabs[active]);
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(&text[marks[0].range.clone()], "total");
    assert_eq!(marks[0].detail, "No index");
    assert_eq!(marks[0].severity, higanbana_gpui::code::Severity::Info);

    // Another text is not marked with this one's hints.
    type_in(shell, "x");
    assert!(shell.marks(&shell.tabs[active]).is_empty());
    type_in(shell, text);

    // The catalog read again, the indexes are too: now one serves.
    shell.refresh_connection(id);
    draw(shell);
    std::thread::sleep(crate::diagnostics::Tracker::SETTLE);
    draw(shell);
    let request = *shell.index_requests.keys().next().expect("a request");
    columns_arrive(shell, id);
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(indexes("total")),
    });
    draw(shell);
    assert!(shell.marks(&shell.tabs[active]).is_empty());

    // An answer that comes after the connection closed is dropped.
    let shell = &mut fixture.shell;
    shell.explorer.forget(id);
    crate::ui::hints_flow::store_indexes(&mut shell.explorer, key.clone(), &Ok(indexes("id")));
    assert!(!shell.explorer.indexes.contains_key(&key));
}

#[test]
fn a_big_table_read_whole_is_hinted() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let mut big = table("orders");
    big.estimated_rows = Some(crate::hints::LARGE_ROWS);
    shell.handle(Event::Objects {
        id,
        schema: "public".into(),
        result: Ok(vec![big]),
    });
    shell.open_tab(Some(id), "SELECT * FROM orders;\n");
    let active = shell.active;
    draw(shell);
    std::thread::sleep(crate::diagnostics::Tracker::SETTLE);
    draw(shell);
    let marks = shell.marks(&shell.tabs[active]);
    let told: Vec<_> = marks.iter().map(|mark| mark.detail.as_str()).collect();
    assert_eq!(marks.len(), 2, "{told:?}");
    assert_eq!(told[0], "No LIMIT");
}

#[test]
fn a_new_tab_takes_the_cursor() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    shell.editor_to_focus();
    let tab = shell.open_tab(None, "");
    let editor = shell.editor_to_focus().expect("the new editor");
    assert_eq!(editor, ("editor", tab as usize).into());
    let mut tree = draw(shell);
    tree.focus(editor);
    assert!(tree.char_input('x', shell, &mut EventCx::default()));
    assert_eq!(shell.tabs[shell.active].editor.text(), "x");
    // Once only, and never from under a dialog.
    assert!(shell.editor_to_focus().is_none());
    shell.open_tab(None, "");
    shell.connection.open = true;
    assert!(shell.editor_to_focus().is_none());
}

/// A driver that never connects, for what it says of itself.
struct Speaks(violet_core::Language);

type Connecting<'a> = std::pin::Pin<
    Box<dyn Future<Output = violet_core::Result<Box<dyn violet_core::Session>>> + Send + 'a>,
>;

impl violet_core::Driver for Speaks {
    fn info(&self) -> violet_core::DriverInfo {
        violet_core::DriverInfo {
            id: violet_core::DriverId::new("spoken"),
            name: "Spoken".into(),
            default_port: 1,
            default_database: String::new(),
            default_user: String::new(),
            capabilities: violet_core::Capabilities {
                databases: true,
                schemas: true,
                cancel: false,
                tls: false,
            },
            dialect: violet_core::SqlDialect::ANSI,
            language: self.0,
            user: violet_core::Login::Optional,
            password: violet_core::Login::Optional,
            schema_label: String::new(),
        }
    }

    fn connect<'a: 'f, 'b: 'f, 'c: 'f, 'f>(
        &'a self,
        _: &'b ConnectionProfile,
        _: &'c violet_core::Credentials,
    ) -> Connecting<'f>
    where
        Self: 'f,
    {
        Box::pin(async { Err(DbError::new(ErrorKind::Query, "it never connects")) })
    }
}

#[test]
fn the_editor_reads_its_connections_language() {
    use violet_core::Language;
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let speak = |shell: &Shell, language| {
        let driver = Arc::new(Speaks(language));
        shell.services.backend.registry().add(driver);
    };
    let mut other = ConnectionProfile::new(violet_core::DriverId::new("spoken"), 1);
    other.name = "Cache".into();
    let spoken = other.id;
    shell.services.profiles.upsert(other, None).expect("saved");

    shell.open_tab(Some(spoken), "GET user:1");
    let active = shell.active;
    shell.tabs[active].editor.set_caret(3, false);
    let first = |shell: &Shell| shell.tabs[active].editor.snapshot().tokens()[0].kind;
    use higanbana_gpui::code::TokenKind::{Identifier, Keyword};
    // Its driver is not installed yet: read as SQL until it is.
    draw(shell);
    assert_eq!(shell.tabs[active].language, Language::Sql);
    assert_eq!(first(shell), Identifier);
    speak(shell, Language::Redis);
    draw(shell);
    assert_eq!(shell.tabs[active].language, Language::Redis);
    assert_eq!(first(shell), Keyword);
    // The text and the cursor stay as they were.
    assert_eq!(shell.tabs[active].editor.text(), "GET user:1");
    assert_eq!(shell.tabs[active].editor.caret(), 3);

    speak(shell, Language::Mongodb);
    draw(shell);
    assert_eq!(shell.tabs[active].language, Language::Mongodb);
    // Another connection, another language.
    shell.tabs[active].connection = Some(fixture.id);
    draw(shell);
    assert_eq!(shell.tabs[active].language, Language::Sql);
}

#[test]
fn a_script_prompt_opens_on_its_field() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let tab = shell.tabs[shell.active].id;
    shell.save_script(tab, "");
    assert!(shell.script_prompt.is_open());
    assert_eq!(draw(shell).focused(), Some("script-name".into()));
}

#[test]
fn connections_are_filed_in_folders() {
    use higanbana_gpui::components::DropPosition;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let make = |shell: &mut Shell, parent: &str, name: &str| {
        shell.ask_connection_folder(parent);
        shell.script_prompt.name.set_text(name);
        shell.submit_script_prompt();
    };
    make(shell, "", "Prod");
    assert!(!shell.script_prompt.is_open());
    make(shell, "Prod", "Clients");
    // The name is taken: the dialog stays and says so.
    make(shell, "", "Prod");
    assert!(shell.script_prompt.is_open() && shell.script_prompt.error.is_some());
    draw(shell);
    shell.script_prompt = super::scripts::ScriptPrompt::default();

    let node = |shell: &Shell, folder: &str| shell.tree.folder_node(folder).expect("a folder");
    let clients = node(shell, "Prod/Clients");
    let shop = shell.tree.connection_node(id).expect("the connection");
    shell.drop_nodes(&[shop], clients, DropPosition::Inside);
    let folder = |shell: &Shell| shell.services.profiles.get(id).expect("it").folder.clone();
    assert_eq!(folder(shell), "Prod/Clients");
    assert_eq!(shell.tree.roots, [node(shell, "Prod")]);
    assert_eq!(shell.tree.detail(node(shell, "Prod")), Some("1"));
    assert_eq!(labels(shell, clients), ["Shop"]);

    // Renamed while open, it stays open.
    shell.expand(Some(node(shell, "Prod")));
    shell.ask_rename_folder("Prod");
    shell.script_prompt.name.set_text("Live");
    shell.submit_script_prompt();
    assert_eq!(folder(shell), "Live/Clients");
    assert!(shell.tree_state.is_expanded(node(shell, "Live")));

    // Below the rows is the top level too.
    let shop = shell.tree.connection_node(id).expect("the connection");
    shell.file_nodes(&[shop], "");
    assert_eq!(folder(shell), "");
    shell.drop_nodes(&[shop], node(shell, "Live"), DropPosition::Inside);
    assert_eq!(folder(shell), "Live");

    // Beside a folder at the top is the top level.
    let shop = shell.tree.connection_node(id).expect("the connection");
    shell.drop_nodes(&[shop], node(shell, "Live"), DropPosition::After);
    assert_eq!(folder(shell), "");
    draw(shell);
}

#[test]
fn a_table_opens_into_its_columns() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let public = shell.tree.schema_node(id, "public").expect("the schema");
    assert_eq!(labels(shell, public), ["Tables"]);
    let only = |shell: &Shell, parent| match shell.tree.children(parent) {
        higanbana_gpui::components::Children::Nodes([kid]) => *kid,
        other => panic!("not one child: {other:?}"),
    };
    let orders = only(shell, only(shell, public));
    shell.expand(Some(orders));
    shell.tree_toggled(orders, true);
    let key = (id, "public".to_owned(), "orders".to_owned());
    assert!(shell.explorer.columns.contains_key(&key));
    shell.handle(Event::Columns {
        id,
        schema: "public".into(),
        relation: "orders".into(),
        result: Ok(vec![ColumnInfo {
            name: "id".into(),
            data_type: "bigint".into(),
            nullable: false,
            default: None,
            primary_key: true,
            comment: None,
        }]),
    });
    shell.rebuild_tree();
    let column = only(shell, orders);
    assert_eq!(shell.tree.name(column), "id");
    assert_eq!(
        shell.tree.tip(column).as_deref(),
        Some("id bigint NOT NULL")
    );
    assert_eq!(shell.tree.detail(column), Some("bigint"));
    assert_eq!(shell.tree.icon(column, false), Some("key"));

    // A refresh drops the columns; the open table asks for them again.
    shell.refresh_connection(id);
    assert!(!shell.explorer.columns.contains_key(&key));
    shell.load_open_nodes();
    assert!(shell.explorer.columns.contains_key(&key));
}

#[test]
fn a_click_on_a_table_shows_its_data_once() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let shop = shell.tree.connection_node(id).expect("the connection");
    // Not connected, a click asks for it instead of opening the node.
    assert!(!shell.tree.opens_on_click(shop));
    shell.tree_clicked(shop);
    assert!(matches!(shell.link(id), Link::Connecting));
    assert!(shell.tree_state.is_expanded(shop));
    connect(shell, id);
    assert!(shell.tree.opens_on_click(shop));
    assert!(shell.tree.tip(shop).is_some());

    shell.tree_state.set_filter("orders");
    draw(shell);
    let rows = shell.tree_state.cached_rows().expect("rows");
    let orders = rows.last().expect("the table").id;
    assert_eq!(shell.tree.name(orders), "orders");
    assert!(!shell.tree.opens_on_click(orders));
    let before = shell.tabs.len();
    shell.tree_clicked(orders);
    assert_eq!(shell.tabs.len(), before + 1);
    let shown = shell.tabs[shell.active].id;
    assert_eq!(shell.tabs[shell.active].title, "orders");
    // The second click of a double one, and a click from another tab, go
    // to the same tab.
    shell.tree_activated(orders);
    shell.open_tab(Some(id), "");
    shell.tree_clicked(orders);
    assert_eq!(shell.tabs.len(), before + 2);
    assert_eq!(shell.tabs[shell.active].id, shown);
}

/// The answer to a folder's query: rows of three columns.
fn listed(rows: &[[Option<&str>; 3]]) -> violet_core::QueryOutput {
    let column = |name: &str| violet_core::ColumnMeta {
        name: name.into(),
        type_name: None,
        numeric: false,
    };
    let mut set = violet_core::ResultSet {
        columns: vec![column("name"), column("schema"), column("table")],
        ..Default::default()
    };
    for row in rows {
        set.rows.push(*row);
    }
    violet_core::QueryOutput {
        sets: vec![set],
        ..Default::default()
    }
}

#[test]
fn a_catalog_folder_lists_when_it_opens() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let triggers = shell.tree.catalog_node(id, Folder::Triggers).expect("it");
    assert!(shell.folder_requests.is_empty());
    let open = |shell: &mut Shell| {
        shell.expand(Some(triggers));
        shell.tree_toggled(triggers, true);
        let request = *shell.folder_requests.keys().next().expect("a request");
        assert_eq!(shell.folder_requests.len(), 1);
        request
    };
    let request = open(shell);
    // Opened again before the answer, it is not asked twice.
    shell.tree_toggled(triggers, true);
    assert_eq!(shell.folder_requests.len(), 1);
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(listed(&[[Some("audit"), Some("public"), Some("orders")]])),
    });
    shell.rebuild_tree();
    assert_eq!(labels(shell, triggers), ["audit"]);
    assert_eq!(shell.tree.detail(triggers), Some("1"));
    let audit = match shell.tree.children(triggers) {
        higanbana_gpui::components::Children::Nodes([kid]) => *kid,
        other => panic!("not one trigger: {other:?}"),
    };
    assert_eq!(shell.tree.detail(audit), Some("orders"));
    assert_eq!(shell.tree.tip(audit).as_deref(), Some("On public.orders"));

    // A refresh lists it again, as it is open; nothing in it says so.
    shell.refresh_connection(id);
    shell.rebuild_tree();
    shell.load_open_nodes();
    let request = *shell.folder_requests.keys().next().expect("a request");
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(listed(&[])),
    });
    shell.rebuild_tree();
    assert_eq!(labels(shell, triggers), ["None"]);
    draw(shell);

    // A failure stays until it is asked again.
    shell.refresh_connection(id);
    shell.rebuild_tree();
    let request = open(shell);
    shell.handle(Event::QueryFinished {
        request,
        result: Err(DbError::new(ErrorKind::Query, "permission denied")),
    });
    shell.rebuild_tree();
    assert!(matches!(
        shell.tree.children(triggers),
        higanbana_gpui::components::Children::Error(error) if error.contains("denied")
    ));
    open(shell);
}

#[test]
fn a_server_lists_its_databases() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let driver = Arc::new(Speaks(violet_core::Language::Sql));
    shell.services.backend.registry().add(driver);
    let mut profile = ConnectionProfile::new(violet_core::DriverId::new("spoken"), 1);
    profile.name = "Server".into();
    profile.database = "shop".into();
    profile.show_all_databases = true;
    let id = profile.id;
    shell
        .services
        .profiles
        .upsert(profile, None)
        .expect("saved");
    let online = |shell: &mut Shell, id, database: &str| {
        shell.handle(Event::Connected {
            id,
            server: ServerInfo {
                version: "1".into(),
                database: database.into(),
                user: "me".into(),
            },
        });
    };
    online(shell, id, "shop");
    let server = shell.tree.connection_node(id).expect("the connection");
    assert_eq!(
        shell.tree.children(server),
        higanbana_gpui::components::Children::Loading
    );
    shell.handle(Event::Databases {
        id,
        result: Ok(vec!["logs".into(), "shop".into(), "template1".into()]),
    });
    shell.rebuild_tree();
    assert_eq!(labels(shell, server), ["logs", "shop", "template1"]);

    // Its own is on the connection's session.
    let own = shell.tree.database_node(id, "shop").expect("its own");
    assert!(shell.tree.opens_on_click(own));
    assert_eq!(labels(shell, own), ["Schemas", "Triggers"]);
    // Another gets a session of its own, and stays the same node.
    let logs = shell.tree.database_node(id, "logs").expect("another");
    assert_eq!(labels(shell, logs), [""; 0]);
    assert!(!shell.tree.opens_on_click(logs));
    shell.tree_clicked(logs);
    let session = shell.explorer.opened(id, "logs").expect("a session");
    assert!(matches!(shell.link(session), Link::Connecting));
    assert!(shell.tree_state.is_expanded(logs));
    online(shell, session, "logs");
    shell.handle(Event::Schemas {
        id: session,
        result: Ok(vec!["public".into()]),
    });
    shell.rebuild_tree();
    assert_eq!(shell.tree.session_node(session), Some(logs));
    assert_eq!(labels(shell, logs), ["Schemas", "Triggers"]);
    assert!(shell.tree.schema_node(session, "public").is_some());
    draw(shell);

    // Closed, it folds; the connection stays as it was.
    shell.handle(Event::Disconnected { id: session });
    assert!(!shell.tree_state.is_expanded(logs));
    assert!(shell.link(id).is_online());
    assert!(!shell.tree.opens_on_click(logs));

    // The ones left out are counted, and can come back.
    let scope = crate::ui::state::Explorer::database_scope(id);
    let picked: std::collections::BTreeSet<String> = ["shop".to_owned()].into();
    shell
        .settings
        .database_filters
        .insert(scope.clone(), picked.clone());
    shell
        .explorer
        .database_filters
        .insert(scope.clone(), picked);
    shell.rebuild_tree();
    assert_eq!(labels(shell, server), ["shop", "2 hidden databases"]);
    draw(shell);
    shell.set_tree_filter(TreeFilter::Databases, &scope, None);
    assert_eq!(labels(shell, server), ["logs", "shop", "template1"]);
    let kept = shell.services.settings.read().expect("it reads");
    assert!(kept.expect("settings").database_filters.is_empty());
}

#[test]
fn a_mysql_database_shows_its_tables_straight_away() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let mut profile = ConnectionProfile::new(violet_core::DriverId::new("mysql"), 3306);
    profile.name = "My".into();
    let id = profile.id;
    shell
        .services
        .profiles
        .upsert(profile, None)
        .expect("saved");
    shell.handle(Event::Connected {
        id,
        server: ServerInfo {
            version: "MySQL 9".into(),
            database: "public".into(),
            user: "me".into(),
        },
    });
    let root = shell.tree.connection_node(id).expect("the connection");
    assert_eq!(labels(shell, root), ["Triggers", "Roles"]);
    let note = shell.tree.child_state(root);
    assert_eq!(note, Some(higanbana_gpui::components::ChildState::Loading));
    shell.handle(Event::Schemas {
        id,
        result: Ok(vec!["public".into()]),
    });
    let objects = shell.explorer.objects.get(&(id, "public".into()));
    assert!(matches!(objects, Some(Loadable::Loading)));
    shell.handle(Event::Objects {
        id,
        schema: "public".into(),
        result: Ok(vec![table("orders")]),
    });
    shell.rebuild_tree();
    assert_eq!(labels(shell, root), ["Tables", "Triggers", "Roles"]);
    assert!(shell.tree.child_state(root).is_none());
    // Without a database of its own, each shows as one.
    shell.handle(Event::Schemas {
        id,
        result: Ok(vec!["a".into(), "b".into()]),
    });
    shell.rebuild_tree();
    assert_eq!(labels(shell, root), ["a", "b", "Triggers", "Roles"]);
    let a = shell.tree.schema_node(id, "a").expect("a database");
    assert_eq!(shell.tree.icon(a, false), Some("database"));
}

#[test]
fn the_tree_only_names_icons_that_exist() {
    higanbana_gpui::icon::register(super::icons::set());
    for name in ["funnel", "info", "zap", "lock", "package", "layers"] {
        assert!(higanbana_gpui::icon::exists(name), "no icon {name}");
    }
}

#[test]
fn the_filter_is_after_names_and_not_groups() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let shown = |shell: &mut Shell, filter: &str| -> Vec<String> {
        shell.tree_state.set_filter(filter);
        draw(shell);
        let rows = shell.tree_state.cached_rows().expect("rows");
        rows.iter()
            .map(|row| shell.tree.name(row.id).to_owned())
            .collect()
    };
    assert_eq!(
        shown(shell, "ORD"),
        ["Shop", "Schemas", "public", "Tables", "orders"]
    );
    // An online connection stays: what it has not listed may match.
    let folders = ["Shop", "Schemas", "Triggers", "Roles", "Extensions"];
    assert_eq!(shown(shell, "tables"), folders);
}

/// Connected to a server that speaks `language`, on `database`.
fn speaking(
    shell: &mut Shell,
    language: violet_core::Language,
    driver: &str,
    database: &str,
) -> ConnectionId {
    shell
        .services
        .backend
        .registry()
        .add(Arc::new(Speaks(language)));
    let mut profile = ConnectionProfile::new(violet_core::DriverId::new(driver), 1);
    profile.name = "Spoken".into();
    profile.database = database.into();
    let id = profile.id;
    shell
        .services
        .profiles
        .upsert(profile, None)
        .expect("saved");
    shell.handle(Event::Connected {
        id,
        server: ServerInfo {
            version: "1".into(),
            database: database.into(),
            user: "me".into(),
        },
    });
    id
}

fn key(name: &str, subtype: &str) -> DbObject {
    DbObject {
        schema: "db0".into(),
        kind: ObjectKind::Key,
        subtype: Some(subtype.into()),
        ..table(name)
    }
}

#[test]
fn a_key_value_store_lists_its_keys_a_page_at_a_time() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let id = speaking(shell, violet_core::Language::Redis, "spoken", "db0");
    shell.handle(Event::Schemas {
        id,
        result: Ok(vec!["db0".into(), "db1".into()]),
    });
    shell.rebuild_tree();
    shell.load_open_nodes();
    let own = shell.tree.schema_node(id, "db0").expect("its database");
    assert!(shell.tree_state.is_expanded(own));
    let entry = (id, "db0".to_owned());
    assert!(shell.explorer.keys.get(&entry).is_some_and(|k| k.loading));

    let page = |names: &[&str], next: Option<&str>| {
        Ok(violet_core::EntryPage {
            objects: names.iter().map(|name| key(name, "hash")).collect(),
            next: next.map(str::to_owned),
        })
    };
    let entries = |pattern: &str, more, result| Event::Entries {
        id,
        schema: "db0".into(),
        pattern: pattern.into(),
        more,
        result,
    };
    shell.handle(entries("*", false, page(&["user:1"], Some("7"))));
    shell.rebuild_tree();
    let all = "Match keys, e.g. user:*";
    assert_eq!(labels(shell, own), [all, "user:1", "Load more keys…"]);
    assert_eq!(shell.tree.detail(own), Some("1+"));
    draw(shell);

    let higanbana_gpui::components::Children::Nodes(kids) = shell.tree.children(own) else {
        panic!("the keys");
    };
    let (glob, first, more) = (kids[0], kids[1], kids[2]);
    assert_eq!(shell.tree.icon(first, false), Some("braces"));
    shell.tree_clicked(more);
    assert!(shell.explorer.keys[&entry].loading);
    shell.handle(entries("*", true, page(&["user:2"], None)));
    shell.rebuild_tree();
    assert_eq!(labels(shell, own), [all, "user:1", "user:2"]);

    // The glob is asked in a dialog, and lists from the start.
    shell.tree_clicked(glob);
    assert!(shell.dialog_open());
    draw(shell);
    shell.key_prompt.text.set_text("cart");
    shell.submit_key_prompt();
    assert!(!shell.dialog_open());
    assert_eq!(shell.explorer.keys[&entry].glob(), "*cart*");
    shell.handle(entries("*cart*", false, page(&[], None)));
    shell.rebuild_tree();
    assert_eq!(labels(shell, own), ["*cart*", "No keys match"]);

    // A command that changed nothing says so.
    shell.ask_key(id, &key("user:1", "hash"), crate::ui::key_flow::KeyOp::Ttl);
    draw(shell);
    shell.key_prompt.text.set_text("soon");
    shell.submit_key_prompt();
    assert!(shell.key_prompt.error.is_some());
    shell.key_prompt.text.set_text("60");
    shell.submit_key_prompt();
    assert_eq!(shell.key_requests.len(), 1);
}

#[test]
fn the_databases_to_show_are_picked() {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let id = speaking(shell, violet_core::Language::Redis, "spoken", "db0");
    shell.choose_databases(id);
    assert!(!shell.dialog_open(), "nothing is listed yet");
    shell.handle(Event::Schemas {
        id,
        result: Ok(vec!["db0".into(), "db1".into(), "db2".into()]),
    });
    shell.choose_databases(id);
    draw(shell);
    let choice = shell.chooser.choice.as_mut().expect("it opened");
    choice.picked.clear();
    shell.save_choice();
    assert!(shell.dialog_open(), "none picked is no choice");
    let choice = shell.chooser.choice.as_mut().expect("still open");
    choice.picked.insert("db1".into());
    shell.save_choice();
    let node = shell.tree.connection_node(id).expect("the connection");
    // The one the editors are on always shows.
    assert_eq!(labels(shell, node), ["db0", "db1"]);
    // All of them is no filter.
    shell.choose_databases(id);
    let choice = shell.chooser.choice.as_mut().expect("it opened");
    choice.picked = choice.all.iter().cloned().collect();
    shell.save_choice();
    assert!(shell.settings.database_filters.is_empty());
}

fn one_cell(value: &str) -> violet_core::QueryOutput {
    let mut set = violet_core::ResultSet {
        columns: vec![violet_core::ColumnMeta {
            name: "definition".into(),
            type_name: None,
            numeric: false,
        }],
        ..violet_core::ResultSet::default()
    };
    set.rows.push([Some(value)]);
    violet_core::QueryOutput {
        sets: vec![set],
        elapsed: Duration::ZERO,
        ..violet_core::QueryOutput::default()
    }
}

#[test]
fn a_function_opens_its_definition() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let function = DbObject {
        kind: ObjectKind::Function,
        ..table("total(a integer)")
    };
    shell.handle(Event::Objects {
        id,
        schema: "public".into(),
        result: Ok(vec![function]),
    });
    shell.rebuild_tree();
    let public = shell.tree.schema_node(id, "public").expect("the schema");
    let higanbana_gpui::components::Children::Nodes(groups) = shell.tree.children(public) else {
        panic!("groups");
    };
    let higanbana_gpui::components::Children::Nodes(functions) = shell.tree.children(groups[0])
    else {
        panic!("functions");
    };
    let node = functions[0];
    let tabs = shell.tabs.len();
    shell.tree_clicked(node);
    let request = *shell.definitions.keys().next().expect("it is read");
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(one_cell("CREATE FUNCTION total() …")),
    });
    assert_eq!(shell.tabs.len(), tabs + 1);
    let tab = &shell.tabs[shell.active];
    assert_eq!(tab.title, "total");
    assert_eq!(tab.editor.text(), "CREATE FUNCTION total() …;\n");
    // Asked again, the same editor comes forward.
    shell.tree_clicked(node);
    assert!(shell.definitions.is_empty());
}

#[test]
fn names_on_the_server_are_changed_with_care() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let target = super::server::Target::Relation {
        schema: "public".into(),
        name: "orders".into(),
        kind: ObjectKind::Table,
    };
    shell.ask_name(id, target);
    draw(shell);
    shell.name_prompt.name.set_text(" ");
    shell.submit_name();
    assert!(shell.name_prompt.error.is_some());
    shell.name_prompt.name.set_text("sales");
    shell.submit_name();
    assert!(!shell.dialog_open());
    let request = *shell.changes.keys().next().expect("it is sent");
    shell.handle(Event::QueryFinished {
        request,
        result: Err(DbError::new(ErrorKind::Query, "denied")),
    });
    assert!(shell.changes.is_empty());

    // The connection's own database is neither renamed nor deleted.
    shell.ask_name(id, super::server::Target::Database("shop".into()));
    shell.ask_drop_database(id, "shop");
    assert!(!shell.dialog_open());

    // Another goes only once its phrase is typed.
    shell.ask_drop_database(id, "old");
    draw(shell);
    shell.drop_prompt.typed.set_text("old");
    shell.drop_database();
    assert!(shell.changes.is_empty() && shell.dialog_open());
    let phrase = shell.drop_prompt.ask.as_ref().expect("open").phrase.clone();
    shell.drop_prompt.typed.set_text(phrase);
    shell.drop_database();
    assert_eq!(shell.changes.len(), 1);
    assert!(!shell.dialog_open());
}

#[test]
fn a_tables_statistics_show() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    shell.open_table_stats(id, "public", "orders");
    draw(shell);
    let view = shell.table_stats.as_mut().expect("the dialog");
    view.stats = Loadable::Ready(crate::stats::TableStats {
        total_bytes: Some(4096.0),
        indexes: vec![crate::stats::IndexStat {
            name: "orders_idx".into(),
            scans: Some(0.0),
            bytes: Some(1.0),
        }],
        ..crate::stats::TableStats::default()
    });
    draw(shell);
}

/// A page of `orders`: ids from `from`, each with a customer.
fn orders(from: usize, count: usize, more: bool) -> violet_core::QueryOutput {
    let meta = |name: &str, numeric: bool| violet_core::ColumnMeta {
        name: name.into(),
        type_name: None,
        numeric,
    };
    let mut set = violet_core::ResultSet {
        columns: vec![
            meta("id", true),
            meta("customer_id", true),
            meta("note", false),
        ],
        ..Default::default()
    };
    for id in from..from + count {
        let id = id.to_string();
        set.rows.push([Some(id.as_str()), Some("7"), None]);
    }
    violet_core::QueryOutput {
        sets: vec![set],
        elapsed: Duration::from_millis(3),
        page: Some(violet_core::PageInfo {
            offset: from as u64 - 1,
            limit: 200,
            has_more: more,
        }),
        cached: None,
    }
}

/// Answers what tab `tab` is running.
fn answer(shell: &mut Shell, tab: u64, output: violet_core::QueryOutput) {
    let request = shell.tab(tab).and_then(|tab| tab.running).expect("a run");
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(output),
    });
}

/// `orders` open in a data tab, its first two rows read.
fn browsing(shell: &mut Shell, id: ConnectionId) -> u64 {
    connect(shell, id);
    shell.browse(id, &table("orders"));
    let tab = shell.tabs[shell.active].id;
    answer(shell, tab, orders(1, 2, true));
    let named = |name: &str, primary_key: bool| ColumnInfo {
        primary_key,
        ..column(name)
    };
    draw(shell);
    shell.handle(Event::Columns {
        id,
        schema: "public".into(),
        relation: "orders".into(),
        result: Ok(vec![
            named("id", true),
            named("customer_id", false),
            named("note", false),
        ]),
    });
    draw(shell);
    tab
}

#[test]
fn a_data_tab_filters_sorts_and_reads_on() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let tab = browsing(shell, id);
    assert_eq!(
        shell.tab(tab).expect("a tab").sent,
        "SELECT * FROM \"public\".\"orders\""
    );

    // The next page joins the rows on show.
    shell.fetch_more(tab, false);
    answer(shell, tab, orders(3, 2, false));
    let rows = |shell: &Shell| {
        shell
            .tab(tab)
            .expect("there")
            .grid()
            .expect("there")
            .set()
            .rows
            .len()
    };
    assert_eq!(rows(shell), 4);
    shell.fetch_more(tab, false);
    assert!(
        shell.tab(tab).expect("there").running.is_none(),
        "all are read"
    );

    // The server sorts and filters.
    shell.sort_results(tab, Some((2, higanbana_gpui::components::SortDir::Desc)));
    assert!(
        shell
            .tab(tab)
            .expect("there")
            .sent
            .contains("ORDER BY \"note\" DESC")
    );
    answer(shell, tab, orders(1, 2, false));
    shell
        .tab_mut(tab)
        .expect("there")
        .reading
        .filter
        .set_text("id > 1; DROP TABLE t");
    shell.run_data(tab, violet_app::CachePolicy::Use);
    assert!(
        shell.tab(tab).expect("there").running.is_none(),
        "one condition only"
    );
    shell
        .tab_mut(tab)
        .expect("there")
        .reading
        .filter
        .set_text("id > 1");
    shell.run_data(tab, violet_app::CachePolicy::Use);
    let sent = shell.tab(tab).expect("there").sent.clone();
    assert!(
        sent.contains("id > 1") && sent.contains("ORDER BY"),
        "{sent}"
    );
    answer(shell, tab, orders(2, 1, false));
    draw(shell);
    // Data tabs are not kept for the next launch.
    assert!(
        !relaunch(&fixture)
            .tabs
            .iter()
            .any(|tab| tab.title == "orders")
    );
}

#[test]
fn a_querys_sort_wraps_it_and_comes_off() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let tab = shell.open_tab(Some(id), "SELECT id, note FROM orders;");
    shell.run_active(crate::ui::action::RunScope::Statement);
    let sent = shell.tab(tab).expect("there").sent.clone();
    answer(shell, tab, orders(1, 2, true));
    let sort = higanbana_gpui::components::SortDir::Asc;
    shell.sort_results(tab, Some((0, sort)));
    let sorted = shell.tab(tab).expect("there").sent.clone();
    assert!(
        sorted.contains(&sent) && sorted.ends_with("ORDER BY 1 ASC"),
        "{sorted}"
    );
    answer(shell, tab, orders(1, 2, true));
    draw(shell);
    assert_eq!(
        shell
            .tab(tab)
            .expect("there")
            .grid()
            .expect("there")
            .state
            .sort,
        Some((0, sort))
    );
    shell.sort_results(tab, None);
    assert_eq!(shell.tab(tab).expect("there").sent, sent);
}

#[test]
fn rows_change_only_once_reviewed_and_applied() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let tab = browsing(shell, id);
    let reading = |shell: &Shell| {
        let reading = &shell.tab(tab).expect("there").reading;
        (reading.edits.len(), reading.added, reading.deleted.len())
    };
    // The key does not change, and a NULL left alone stays NULL.
    shell.type_cell(tab, (0, 0), "9".into());
    shell.type_cell(tab, (0, 2), String::new());
    assert_eq!(reading(shell), (0, 0, 0));
    shell.type_cell(tab, (0, 2), "it's".into());
    shell.type_cell(tab, (0, 1), "8".into());
    shell.type_cell(tab, (0, 1), "7".into());
    assert_eq!(
        reading(shell),
        (1, 0, 0),
        "back to the server's is no change"
    );
    let mut cx = EventCx::default();
    shell.add_row(tab, &mut cx);
    shell.add_row(tab, &mut cx);
    shell.type_cell(tab, (3, 0), "9".into());
    shell.delete_rows(tab, vec![1, 2]);
    assert_eq!(reading(shell), (2, 1, 1));
    draw(shell);

    // Reading again would drop them.
    shell.refresh_rows(tab);
    assert!(shell.tab(tab).expect("there").running.is_none());
    shell.review_edits(tab);
    let sql = shell.edit_review.as_ref().expect("a review").sql.clone();
    assert_eq!(
        sql,
        "DELETE FROM \"public\".\"orders\"\nWHERE \"id\" = '2';\n\n\
         UPDATE \"public\".\"orders\"\nSET \"note\" = 'it''s'\nWHERE \"id\" = '1';\n\n\
         INSERT INTO \"public\".\"orders\" (\"id\")\nVALUES ('9');"
    );
    draw(shell);
    assert!(shell.applying.is_empty(), "nothing ran yet");

    shell.apply_edits();
    let request = *shell.applying.keys().next().expect("a write");
    shell.handle(Event::QueryFinished {
        request,
        result: Err(DbError::new(ErrorKind::Query, "refused")),
    });
    assert_eq!(reading(shell), (2, 1, 1), "a failed write keeps them");
    draw(shell);
    shell.review_edits(tab);
    shell.apply_edits();
    let request = *shell.applying.keys().next().expect("a write");
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(violet_core::QueryOutput::default()),
    });
    assert_eq!(reading(shell), (0, 0, 0));
    assert!(
        shell.tab(tab).expect("there").running.is_some(),
        "read again"
    );
}

#[test]
fn a_foreign_key_opens_the_row_it_points_at() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let tab = browsing(shell, id);
    shell.handle(Event::ForeignKeys {
        id,
        schema: "public".into(),
        result: Ok(vec![ForeignKey {
            name: "fk".into(),
            schema: "public".into(),
            table: "orders".into(),
            columns: vec!["customer_id".into()],
            ref_schema: "public".into(),
            ref_table: "customers".into(),
            ref_columns: vec!["id".into()],
        }]),
    });
    draw(shell);
    assert_eq!(
        shell.tab(tab).expect("there").reading.links,
        [false, true, false]
    );
    shell.follow_key(tab, 0, 1);
    let step = &shell.reference.as_ref().expect("a panel").steps[0];
    let super::reference::Lookup::Loading(request) = step.lookup else {
        panic!("it is being read");
    };
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(orders(7, 1, false)),
    });
    let grid = ("results", tab as usize);
    let extra = higanbana_gpui::components::DataGrid::<Shell>::detail_id(grid);
    let tree = draw(shell);
    assert!(shell.reference.is_some());
    // It opens inside the grid, right under the row clicked, and holds its
    // title and the row found.
    let body = higanbana_gpui::components::DataGrid::<Shell>::body_id(grid);
    let body = tree.rect(tree.find(body).expect("the grid's rows"));
    let shown = tree.rect(tree.find(extra).expect("the extra row"));
    let row = higanbana_gpui::components::ROW_H;
    assert!((shown.origin.y - body.origin.y - row).abs() < 0.5);
    assert!(shown.origin.x < body.origin.x, "the row numbers' width too");
    let rows = tree.find(("reference-rows", 0)).expect("the rows found");
    let rows = tree.rect(rows);
    assert!(rows.origin.y > shown.origin.y);
    assert!(rows.origin.y + rows.size.height <= shown.origin.y + shown.size.height);
    // Delete marks the picked rows from the grid, not from the extra row.
    let mut tree = tree;
    let mut cx = EventCx::default();
    let state = &mut shell.grid_state(tab).selection;
    state.click((0, 0), higanbana_gpui::components::Mode::Replace);
    let delete = higanbana_gpui::KeyEvent {
        key: higanbana_gpui::Key::Delete,
        mods: higanbana_gpui::Modifiers::default(),
        repeat: false,
    };
    let deleted = |shell: &Shell| shell.tab(tab).expect("there").reading.deleted.len();
    tree.focus("reference-close");
    tree.key_down(&delete, shell, &mut cx);
    assert_eq!(deleted(shell), 0);
    tree.focus(grid);
    tree.key_down(&delete, shell, &mut cx);
    assert_eq!(deleted(shell), 1);
    // Following it again closes it.
    shell.follow_key(tab, 0, 1);
    assert!(shell.reference.is_none());
    assert!(draw(shell).find(extra).is_none());
}

#[test]
fn rows_go_to_a_file_and_the_clipboard() {
    let mut fixture = fixture();
    let id = fixture.id;
    let path = fixture.root.join("orders");
    let shell = &mut fixture.shell;
    let tab = browsing(shell, id);
    // More rows wait on the server: all of them are read first.
    shell.export_to(
        tab,
        crate::ui::export_flow::PendingExport {
            path: path.clone(),
            format: crate::export::Format::Csv,
            title: "orders".into(),
            table: "orders".into(),
            dialect: violet_core::SqlDialect::ANSI,
        },
    );
    let request = *shell.exports.keys().next().expect("a read");
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(orders(1, 3, false)),
    });
    // It is written away from the interface.
    let mut app = Headless::new(1360.0, 860.0);
    app.update(shell, super::Shell::write_exports);
    assert_eq!((shell.writing, shell.to_write.len()), (1, 0));
    assert!(app.wait_tasks(shell, Duration::from_secs(10)));
    assert_eq!(shell.writing, 0);
    let file = std::fs::read_to_string(path.with_extension("csv")).expect("a file");
    assert_eq!(file.trim_end().lines().count(), 4);

    let state = shell.grid_state(tab);
    state
        .selection
        .click((1, 0), higanbana_gpui::components::Mode::Replace);
    shell.open_copy_dialog(tab);
    shell.set_copy_format(crate::export::Format::Csv, false);
    let copy = shell.copy_dialog.as_ref().expect("a dialog");
    assert_eq!(copy.text.as_deref().map(str::trim_end), Ok("2"));
    draw(shell);
}

#[test]
fn each_result_of_a_script_can_show() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let tab = shell.open_tab(Some(id), "SELECT 1; SELECT 2;");
    shell.run_active(crate::ui::action::RunScope::Script);
    let mut output = orders(1, 1, false);
    output.page = None;
    output.sets.push(orders(5, 2, false).sets.remove(0));
    answer(shell, tab, output);
    draw(shell);
    let first = |shell: &Shell| {
        let grid = shell.tab(tab).expect("there").grid().expect("there");
        grid.cell(0, 0).map(str::to_owned)
    };
    assert_eq!(first(shell).as_deref(), Some("5"), "the last one shows");
    shell.tab_mut(tab).expect("there").show_result(0);
    assert_eq!(first(shell).as_deref(), Some("1"));
    shell.tab_mut(tab).expect("there").show_result(1);
    assert_eq!(first(shell).as_deref(), Some("5"));
}

/// Runs `sql` in the active editor and answers it.
fn run_and_answer(
    shell: &mut Shell,
    sql: &str,
    result: violet_core::Result<violet_core::QueryOutput>,
) {
    type_in(shell, sql);
    let tab = shell.tabs[shell.active].id;
    shell.run_tab(tab, crate::ui::action::RunScope::Script, true);
    let request = shell.tab(tab).and_then(|tab| tab.running).expect("a run");
    shell.handle(Event::QueryFinished { request, result });
}

#[test]
fn runs_go_to_the_history_and_come_back() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    run_and_answer(shell, "SELECT 1", Ok(one_cell("1")));
    let secret = "ALTER ROLE me PASSWORD 'hunter2'";
    run_and_answer(shell, secret, Err(DbError::new(ErrorKind::Other, secret)));
    assert_eq!(shell.history.len(), 2);
    assert_eq!(
        (shell.history[0].rows, shell.history[0].error.is_none()),
        (Some(1), true)
    );
    // Neither the statement nor what the server quotes keeps the password.
    let kept = &shell.history[1];
    assert!(!kept.sql.contains("hunter2"), "{}", kept.sql);
    assert!(
        !kept
            .error
            .as_deref()
            .expect("it failed")
            .contains("hunter2")
    );

    shell.command(
        crate::ui::shortcuts::Command::History,
        &mut EventCx::default(),
    );
    assert_eq!(shell.history_dialog.selected, Some(1));
    assert!(draw(shell).find("history-open").is_some());
    shell.history_dialog.search.set_text("select");
    assert_eq!(shell.history_shown(), [0]);
    shell.history_dialog.selected = Some(0);
    type_in(shell, "");
    shell.use_history(true);
    assert_eq!(shell.tabs[shell.active].editor.text(), "SELECT 1;\n");
    assert!(!shell.history_dialog.open);

    // A data tab's reads are Violet's, not the user's.
    browsing(shell, id);
    assert_eq!(shell.history.len(), 2);
    assert_eq!(relaunch(&fixture).history.len(), 2);
}

/// Says a transaction is open on `id`, as the backend does.
fn open_transaction(shell: &mut Shell, id: ConnectionId) {
    shell.handle(Event::Transaction {
        id,
        state: violet_app::Transaction {
            manual: true,
            open: true,
            writes: 2,
        },
    });
}

#[test]
fn an_open_transaction_is_never_dropped_silently() {
    use super::transactions::Then;
    use violet_app::TxCommand;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let mut cx = EventCx::default();
    connect(shell, id);
    let tree = draw(shell);
    assert!(tree.find("tx-mode").is_some() && tree.find("tx-commit").is_none());
    open_transaction(shell, id);
    assert!(draw(shell).find("tx-commit").is_some());

    // The window stays, and Cancel changes nothing.
    assert!(!shell.closes_window(&mut cx));
    assert_eq!(shell.tx_confirm.as_ref().map(|c| c.then), Some(Then::Quit));
    assert!(draw(shell).find("tx-roll-back").is_some());
    shell.tx_confirm = None;
    assert!(!shell.closes_window(&mut cx));

    // A commit that fails keeps the window, and asks again next time.
    shell.answer_transactions(true, &mut cx);
    let refused = Err(DbError::new(ErrorKind::Other, "deferred constraint"));
    shell.transaction_done(id, TxCommand::Commit, refused, &mut cx);
    assert!(!shell.tx_settled && shell.ending.is_empty());

    shell.disconnect_asking(id);
    assert!(shell.link(id).is_online());
    shell.tx_confirm = None;
    shell.transact(id, TxCommand::AutoCommit(true));
    assert_eq!(
        shell.tx_confirm.as_ref().map(|c| c.then),
        Some(Then::AutoCommit)
    );
    shell.tx_confirm = None;

    assert!(!shell.closes_window(&mut cx));
    shell.answer_transactions(true, &mut cx);
    shell.transaction_done(id, TxCommand::Commit, Ok(()), &mut cx);
    assert!(shell.tx_settled);
}

#[test]
fn pings_time_the_connection_and_tell_when_it_is_lost() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    assert_eq!(shell.ping_requests.len(), 1, "one on connecting");
    let pong = |shell: &mut Shell, result| {
        let request = *shell.ping_requests.keys().next().expect("a ping");
        shell.handle(Event::QueryFinished { request, result });
    };
    pong(shell, Ok(one_cell("1")));
    let last = |shell: &Shell| shell.explorer.metrics[&id].latency.last();
    assert!(last(shell).is_some());
    run_and_answer(shell, "SELECT 1", Ok(one_cell("1")));
    let tab = &shell.tabs[shell.active];
    assert_eq!(tab.rtt, last(shell));
    shell.timing.open = true;
    shell.chrome.health.open = true;
    draw(shell);
    assert!(shell.tabs[shell.active].render.is_some());
    shell.ping(id);
    pong(
        shell,
        Err(DbError::new(ErrorKind::Connection, "reset by peer")),
    );
    assert!(!shell.link(id).is_online());
    assert_eq!(shell.explorer.metrics[&id].drops, 1);
}

#[test]
fn a_workspace_has_its_own_connections_and_editors() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    type_in(shell, "SELECT 'first'");
    shell.projects.ask = Some(None);
    shell.projects.name.set_text("Side");
    draw(shell);
    shell.submit_project();
    assert_eq!(shell.settings.project_name(), "Side");
    assert!(shell.services.profiles.all().is_empty() && shell.tabs.is_empty());
    // No tab is open: the welcome page shows.
    assert!(draw(shell).find("welcome-new").is_some());
    let side = shell.settings.project().map(str::to_owned).expect("an id");
    shell.delete_project(&side);
    assert_eq!(shell.settings.projects.len(), 1, "the open one stays");

    assert!(shell.switch_project(None));
    assert!(shell.services.profiles.get(id).is_some());
    assert_eq!(shell.tabs[shell.active].editor.text(), "SELECT 'first'");
    // Work under way keeps the workspace open.
    connect(shell, id);
    open_transaction(shell, id);
    assert!(!shell.switch_project(Some(side.clone())));
    assert_eq!(shell.settings.project(), None);
    shell.projects.delete = Some(side.clone());
    draw(shell);
    shell.delete_project(&side);
    assert!(shell.settings.projects.is_empty());
}

#[test]
fn a_workspace_goes_to_a_file_and_back() {
    use crate::ui::backup_flow::{Outcome as Backed, export_to, open_file};
    let mut fixture = fixture();
    let id = fixture.id;
    let path = fixture.root.join("w.dbv2bak");
    let shell = &mut fixture.shell;
    let password = violet_core::Secret::new("a long enough one".to_owned());
    let (saved, secrets) = (
        shell.services.profiles.saved(),
        shell.services.profiles.secrets(),
    );
    let scripts = shell.services.scripts.root().to_path_buf();
    let done = export_to(path.clone(), &saved, &*secrets, &scripts, &password);
    shell.projects.backup = Some(super::projects::Backup::default());
    assert!(draw(shell).find("backup-confirm").is_some());
    shell.backup_done(done);
    assert!(shell.projects.backup.is_none() && path.exists());

    shell.services.profiles.remove(id).expect("it goes");
    let wrong = violet_core::Secret::new("not that one".to_owned());
    assert!(matches!(open_file(&path, &wrong), Backed::Failed(_)));
    shell.backup_done(open_file(&path, &password));
    assert!(shell.services.profiles.get(id).is_some());
}

#[test]
fn providers_on_offer_are_listed_and_fill_the_form() {
    use super::providers::driver_icon;
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    shell.close_tab(0);
    // Nothing on offer yet: the form waits for the catalogue.
    shell.providers.listing = crate::ui::providers::Listing::Loading;
    shell.new_connection();
    assert!(!shell.connection.open && shell.providers.awaiting_new_connection);
    let info = violet_core::Driver::info(&Speaks(violet_core::Language::Sql));
    let driver = info.id.clone();
    shell.handle(Event::Providers(Ok(vec![
        violet_core::ports::ProviderListing {
            info,
            version: "1.1.0".into(),
            description: "For tests".into(),
            size: 387_836,
            installed: Some("1.0.0".into()),
        },
    ])));
    assert!(shell.connection.open);
    shell.connection.open = false;
    shell.providers.open = true;
    assert!(draw(shell).find("providers-done").is_some());
    shell.handle(Event::ProviderInstalling { id: driver.clone() });
    assert!(shell.providers.busy.contains(&driver));
    draw(shell);
    shell.providers.open = false;
    shell.chrome.uri.set_text("nonsense");
    shell.open_uri();
    assert!(!shell.connection.open);
    higanbana_gpui::icon::register(super::icons::set());
    for name in ["postgres", "mariadb", "mysql", "sqlite", "redis"] {
        assert!(higanbana_gpui::icon::exists(driver_icon(name)), "{name}");
    }
}

#[test]
fn the_theme_goes_around_and_is_kept() {
    use crate::settings::ThemeChoice;
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let mut cx = EventCx::default();
    let seen: Vec<_> = (0..3)
        .map(|_| {
            shell.next_theme(&mut cx);
            draw(shell);
            shell.settings.theme
        })
        .collect();
    assert_eq!(
        seen,
        [ThemeChoice::Light, ThemeChoice::Dark, ThemeChoice::System]
    );
}

#[test]
fn a_run_never_drops_grid_changes_not_saved() {
    use crate::ui::action::RunScope;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let tab = shell.open_tab(Some(id), "SELECT id, note FROM orders;");
    shell.run_active(RunScope::Statement);
    answer(shell, tab, orders(1, 2, false));
    shell.tab_mut(tab).expect("there").reading.deleted.insert(0);
    for scope in [RunScope::Statement, RunScope::Script, RunScope::Explain] {
        shell.run_active(scope);
        let tab = shell.tab(tab).expect("there");
        assert!(tab.running.is_none() && tab.reading.has_changes());
    }
    shell.discard_edits(tab);
    shell.run_active(RunScope::Statement);
    assert!(shell.tab(tab).expect("there").running.is_some());
}

#[test]
fn a_data_tab_takes_no_editor_command() {
    use crate::ui::shortcuts::Command;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let tab = browsing(shell, id);
    let sql = shell.tab(tab).expect("there").editor.text().to_owned();
    let mut cx = EventCx::default();
    for command in [
        Command::Save,
        Command::AskAi,
        Command::Format,
        Command::Comment,
    ] {
        shell.command(command, &mut cx);
        assert!(!shell.dialog_open(), "{command:?}");
    }
    shell.insert_sql("SELECT 1");
    assert_eq!(shell.tab(tab).expect("there").editor.text(), sql);
    assert!(crate::ui::mcp_flow::Workbench::editor(shell).is_none());
}

#[test]
fn f2_on_a_data_tab_renames_its_table() {
    use crate::ui::shortcuts::Command;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let tab = browsing(shell, id);
    shell.command(Command::Rename, &mut EventCx::default());
    assert!(shell.name_prompt.is_open());
    shell.name_prompt.name.set_text("sales");
    shell.submit_name();
    let request = *shell.changes.keys().next().expect("it is sent");
    shell.handle(Event::QueryFinished {
        request,
        result: Ok(violet_core::QueryOutput::default()),
    });
    // The tab reads the table by its new name from now on.
    let tab = shell.tab(tab).expect("there");
    let view = tab.reading.view.as_ref().expect("a view");
    assert_eq!(
        (view.relation.as_str(), tab.title.as_str()),
        ("sales", "sales")
    );
}

#[test]
fn new_editors_and_f4_follow_the_tab_in_front() {
    use crate::ui::shortcuts::Command;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let mut other = ConnectionProfile::new(violet_core::DriverId::new("postgres"), 5432);
    other.name = "Logs".into();
    let logs = other.id;
    shell
        .services
        .profiles
        .upsert(other, None)
        .expect("it saves");
    shell.selected = Some(logs);
    let mut cx = EventCx::default();
    shell.command(Command::NewEditor, &mut cx);
    assert_eq!(shell.tabs[shell.active].connection, Some(id));
    shell.command(Command::EditConnection, &mut cx);
    assert!(shell.connection.open);
}

#[test]
fn closing_several_tabs_waits_for_one_answer() {
    use super::scripts::CloseAnswer;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    type_in(shell, "SELECT 1;");
    save_as(shell, "q", "");
    type_in(shell, "SELECT 2;");
    shell.open_tab(Some(id), "");
    let all: Vec<u64> = shell.tabs.iter().map(|tab| tab.id).collect();
    assert!(!shell.ask_close_all(&all));
    assert_eq!(shell.tabs.len(), all.len(), "none closes before the answer");
    draw(shell);
    shell.answer_close(CloseAnswer::Discard, &mut EventCx::default());
    assert!(shell.tabs.iter().all(|tab| !all.contains(&tab.id)));
}

#[test]
fn a_changed_shortcut_works_at_once() {
    use crate::ui::shortcuts::Command;
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let mut app = Headless::new(1360.0, 860.0);
    app.settle(shell);
    let keys = "Command+F9".parse().expect("a shortcut");
    app.update(shell, |shell, cx| {
        shell.set_shortcut(Command::ToggleSidebar, Some(keys), cx);
    });
    let before = shell.settings.sidebar;
    app.press(shell, "cmd-f9");
    assert_ne!(shell.settings.sidebar, before);
    app.update(shell, |shell, cx| {
        shell.set_shortcut(Command::ToggleSidebar, None, cx);
    });
    let before = shell.settings.sidebar;
    app.press(shell, "cmd-f9");
    assert_eq!(
        shell.settings.sidebar, before,
        "the old keys are free again"
    );
}

#[test]
fn a_failed_run_says_all_the_server_does() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let mut error = DbError::new(ErrorKind::Query, "column \"x\" does not exist");
    error.detail = Some("a detail".into());
    error.hint = Some("a hint".into());
    run_and_answer(shell, "SELECT x", Err(error));
    let tree = draw(shell);
    for id in ["error-message", "error-detail", "error-hint", "fix-with-ai"] {
        assert!(tree.find(id).is_some(), "{id}");
    }
    // What the server never read has nothing to fix.
    run_and_answer(
        shell,
        "SELECT x",
        Err(DbError::new(ErrorKind::Cancelled, "stopped")),
    );
    assert!(draw(shell).find("fix-with-ai").is_none());
}

#[test]
fn a_run_shows_its_time_and_that_it_is_stopping() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let tab = shell.open_tab(Some(id), "SELECT 1");
    shell.run_active(crate::ui::action::RunScope::Statement);
    assert!(draw(shell).find("running-cancel").is_some());
    shell.cancel_run(tab);
    let shown = shell.tab(tab).expect("there");
    assert!(shown.cancelling.is_some() && shown.cancelling == shown.running);
    draw(shell);
}

#[test]
fn the_grids_menu_acts_on_the_cell_under_the_mouse() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let tab = browsing(shell, id);
    let mut app = Headless::new(1360.0, 860.0);
    app.settle(shell);
    let body = DataGrid::<Shell>::body_id(("results", tab as usize));
    let at = app.tree.rect(app.tree.find(body).expect("the rows")).origin;
    let press = |app: &mut Headless<Shell>, shell: &mut Shell, x: f32, y: f32| {
        let point = higanbana_gpui::point(at.x + x, at.y + y);
        app.dispatch(shell, |tree, shell, cx| {
            tree.mouse_down(point, MouseButton::Right, Modifiers::default(), shell, cx)
        });
        let (_, target, _) = shell.grid_menu_for.clone().expect("a menu");
        shell.grid_menu.close();
        (target, shell.grid_menu_items().len())
    };
    let (cell, all) = press(&mut app, shell, 5.0, 40.0);
    assert_eq!(cell, GridTarget::Cell((1, 0)));
    // A header sorts and gives its name: nothing about the cells.
    let (header, few) = press(&mut app, shell, 5.0, -10.0);
    assert_eq!(header, GridTarget::Header(0));
    assert!(few < all, "{few} of {all}");
}

#[test]
fn a_tab_has_the_colour_of_its_connection() {
    use higanbana_gpui::components::DocumentTabs;
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let tab = shell.tabs[shell.active].id;
    let strip = DocumentTabs::<Shell>::color_id("doc-tabs", tab);
    assert!(draw(shell).find(strip).is_none());
    let mut profile = shell.profile(id).expect("it");
    profile.color = Some([239, 68, 68]);
    shell
        .services
        .profiles
        .upsert(profile, None)
        .expect("it saves");
    assert!(draw(shell).find(strip).is_some());
}

#[test]
fn cut_values_show_whole_and_short_ones_do_not() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let tab = browsing(shell, id);
    for (value, whole) in [
        ("a\nb".to_owned(), true),
        ("x".repeat(41), true),
        ("é".repeat(40), false),
    ] {
        shell.set_cell(tab, (0, 2), Some(value.clone()));
        let tip = shell.tab(tab).and_then(|tab| tab.whole_value((0, 2)));
        assert_eq!(tip, whole.then_some(value));
    }
    shell.set_cell(tab, (0, 2), Some("x".repeat(1_000_000)));
    let tip = shell.tab(tab).and_then(|tab| tab.whole_value((0, 2)));
    assert!(tip.is_some_and(|tip| tip.len() < 3_000));
}

/// A window where nothing moves: dialogs are open as soon as they are asked
/// for. It fails when a frame always asks for another one.
fn still(shell: &mut Shell) -> Headless<Shell> {
    let mut app = Headless::new(1360.0, 860.0);
    app.update(shell, |_, cx| cx.set_reduce_motion(true));
    app.settle(shell);
    app
}

#[test]
fn advanced_copy_has_its_keys_in_the_grid() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let tab = browsing(shell, id);
    let mut app = still(shell);
    shell
        .grid_state(tab)
        .selection
        .click((0, 0), higanbana_gpui::components::data::Mode::Replace);
    app.update(shell, |_, cx| cx.focus(("results", tab as usize)));
    app.press(shell, "cmd-shift-c");
    assert!(shell.dialog_open());
}

#[test]
fn a_click_elsewhere_forgets_clearing_the_history() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    run_and_answer(shell, "SELECT 'one'", Ok(one_cell("1")));
    let mut app = still(shell);
    app.update(shell, |shell, cx| {
        shell.open_history();
        cx.notify();
    });
    app.settle(shell);
    assert_eq!(shell.history_dialog.preview.text(), "SELECT 'one'");
    app.click(shell, "history-clear");
    app.click(shell, "history-search");
    app.click(shell, "history-clear");
    assert_eq!(shell.history.len(), 1, "one click never clears");
    app.click(shell, "history-clear");
    assert!(shell.history.is_empty());
}

#[test]
fn generated_sql_quotes_only_what_needs_it() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    assert_eq!(shell.quoted(id, "orders"), "orders");
    assert_eq!(shell.quoted(id, "Order items"), "\"Order items\"");
    assert_eq!(shell.quoted(id, "2024"), "\"2024\"");
}

#[test]
fn what_needs_a_connection_opens_it_first() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    shell.open_health(id);
    assert!(shell.health.is_none() && matches!(shell.link(id), Link::Connecting));
    connect(shell, id);
    assert!(shell.health.is_some() && shell.after_connect.is_empty());
}

#[test]
fn the_tab_strip_takes_the_width_it_has() {
    use higanbana_gpui::components::DocumentTabs;
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    let tree = draw(shell);
    let strip = DocumentTabs::<Shell>::scroll_id("doc-tabs");
    let strip = tree.rect(tree.find(strip).expect("the strip"));
    assert!(strip.size.width > 600.0, "{strip:?}");
}

/// Off macOS, which draws its own.
#[cfg(not(target_os = "macos"))]
#[test]
fn the_bar_at_the_top_is_the_windows_title_bar() {
    use higanbana_gpui::gfx::{HitKind, HitRegion};
    use higanbana_gpui::point;

    let mut fixture = fixture();
    let tree = draw(&mut fixture.shell);
    let place = |id: &'static str| tree.rect(tree.find(id).expect(id));
    let close = place("window-close");
    assert_eq!(
        (close.origin.x + close.size.width, close.origin.y),
        (1360.0, 0.0)
    );
    assert!(place("window-minimize").origin.x < place("window-maximize").origin.x);
    assert!(place("window-maximize").origin.x < close.origin.x);

    let mut regions: Vec<HitRegion> = Vec::new();
    tree.hit_regions(&mut regions);
    let kind = |at| {
        (regions.iter().rev())
            .find(|region| region.rect.contains(at))
            .map(|region| region.kind)
    };
    // The bar moves the window, all but what is in it to be clicked.
    assert_eq!(kind(point(700.0, 20.0)), Some(HitKind::Caption));
    assert_eq!(
        kind(place("window-maximize").center()),
        Some(HitKind::Maximize)
    );
    for id in [
        "window-minimize",
        "window-close",
        "theme",
        "title-connection",
    ] {
        assert_eq!(kind(place(id).center()), Some(HitKind::Client), "{id}");
    }
    assert_eq!(kind(point(700.0, 400.0)), None);
}
