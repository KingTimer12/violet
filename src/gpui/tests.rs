//! The shell without a window: events go in, and what it would draw is laid
//! out. Nothing here reaches a server or the keychain.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use higanbana_gpui::anim::Animator;
use higanbana_gpui::layout::TextMeasurer;
use higanbana_gpui::prelude::*;
use higanbana_gpui::{Size, Stats, TextStyle, Tree, size};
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
use crate::ui::state::Link;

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
    Fixture {
        shell: Shell::new(services, Settings::default(), Arc::new(|| {})),
        id,
        root,
    }
}

/// What a launch on the files of `root` starts with.
fn services(root: &std::path::Path) -> Services {
    let dirs = AppDirs::at(root);
    let project = dirs.project(None);
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let wasm = violet_wasm::Runtime::new(None).expect("a wasm runtime");
    let index = violet_providers::Source::parse(violet_providers::DEFAULT_INDEX).expect("an index");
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

#[test]
fn the_window_draws_with_the_agent_and_a_failed_run() {
    let mut fixture = fixture();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    connect(shell, id);
    let tree = draw(shell);
    assert!(tree.find("run").is_some() && tree.find("agent-input").is_none());
    assert!(tree.find("fix-with-ai").is_none());

    shell.agent.panel.open = true;
    let active = shell.active;
    shell.tabs[active].outcome = Some(Outcome::Failed(DbError::new(ErrorKind::Query, "no")));
    let tree = draw(shell);
    let panel = tree.rect(tree.find("agent-input").expect("the composer"));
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
    shell.open_keys(&mut EventCx::default());
    assert!(draw(shell).find("keys-done").is_some());
    shell.keys.open = false;
    shell.open_health(id);
    assert!(shell.health.is_some());
    draw(shell);
}

/// Saves the active editor as `name`, as the prompt does.
fn save_as(shell: &mut Shell, name: &str, comment: &str) -> PathBuf {
    let mut cx = EventCx::default();
    shell.save_script(shell.tabs[shell.active].id, "", &mut cx);
    assert!(shell.script_prompt.is_open());
    assert!(draw(shell).find("script-name").is_some());
    shell.script_prompt.name.set_text(name);
    shell.script_prompt.comment.set_text(comment);
    shell.submit_script_prompt(&mut cx);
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
    assert_eq!(labels(shell, root), ["Scripts", "public"]);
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
    let mut cx = EventCx::default();
    shell.save_script(shell.tabs[shell.active].id, "", &mut cx);
    shell.script_prompt.name.set_text("100% sales");
    shell.submit_script_prompt(&mut cx);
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
    assert_eq!(labels(shell, root), ["Scripts", "refused"]);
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
    assert_eq!(labels(shell, scripts), ["log · audit"]);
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
    shell.save_script(tab, "second", &mut cx);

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
    let diff = tree.rect(tree.find("revisions-diff").expect("the diff"));
    assert!(
        diff.size.width > 400.0 && diff.size.height > 100.0,
        "{diff:?}"
    );
    shell.revisions.shown = crate::ui::revisions_flow::View::Full;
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
    use super::session::Pending;
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    draw(shell);
    assert_eq!(shell.session.pending, Pending::None);
    type_in(shell, "SELECT 1;");
    draw(shell);
    assert_eq!(shell.session.pending, Pending::Asked);
    let mut cx = EventCx::default();
    shell.schedule_session(&mut cx);
    draw(shell);
    assert_eq!(shell.session.pending, Pending::Waiting);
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
    assert_eq!(again.tabs.len(), 1);
    type_in(&mut again, "new");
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
    assert!(typist.shell.explorer.columns[&key].is_loading());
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
    assert!(shell.explorer.indexes[&key].is_loading());
    assert!(shell.explorer.columns[&key].is_loading());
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
    assert!(marks[0].message.starts_with("No index: "), "{marks:?}");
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
    let told: Vec<_> = marks
        .iter()
        .map(|mark| mark.message.split(':').next().unwrap_or_default())
        .collect();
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
                databases: false,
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
