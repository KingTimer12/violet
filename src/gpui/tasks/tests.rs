//! Setting a backup or restore up, and what its run shows. The driver is
//! one of these tests', so nothing is downloaded.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use higanbana_gpui::testing::Headless;
use violet_app::Offer;
use violet_app::tasks::Program;
use violet_core::{Choice, Condition, DbError, Field, Login, Target, TaskSettings, ToolCommand};

use super::super::tests::{Fixture, connect, draw, fixture};
use super::*;

/// PostgreSQL with one backup and one restore, whose program is nowhere.
struct Tooled;

type Pending<'a, T> = std::pin::Pin<Box<dyn Future<Output = violet_core::Result<T>> + Send + 'a>>;

impl violet_core::Driver for Tooled {
    fn info(&self) -> violet_core::DriverInfo {
        violet_core::DriverInfo {
            id: DriverId::new("postgres"),
            name: "PostgreSQL".into(),
            default_port: 5432,
            default_database: String::new(),
            default_user: String::new(),
            capabilities: violet_core::Capabilities {
                databases: true,
                schemas: true,
                cancel: false,
                tls: false,
            },
            dialect: violet_core::SqlDialect::ANSI,
            language: violet_core::Language::Sql,
            user: Login::Optional,
            password: Login::Optional,
            schema_label: String::new(),
        }
    }

    fn connect<'a: 'f, 'b: 'f, 'c: 'f, 'f>(
        &'a self,
        _: &'b ConnectionProfile,
        _: &'c violet_core::Credentials,
    ) -> Pending<'f, Box<dyn violet_core::Session>>
    where
        Self: 'f,
    {
        Box::pin(async { Err(DbError::new(ErrorKind::Query, "it never connects")) })
    }
}

fn field(id: &str, section: &str, kind: FieldKind, default: &str) -> Field {
    Field {
        id: id.into(),
        label: id.into(),
        help: format!("What {id} does"),
        section: section.into(),
        kind,
        default: default.into(),
        when: Vec::new(),
    }
}

fn task(kind: TaskKind) -> Task {
    let choice = |value: &str| Choice {
        value: value.into(),
        label: value.to_uppercase(),
    };
    let formats = FieldKind::Choice(vec![choice("custom"), choice("plain")]);
    let mut level = field("level", "Output", FieldKind::Number { min: 0, max: 9 }, "6");
    level.when = vec![Condition {
        field: "format".into(),
        values: vec!["custom".into()],
        except: false,
    }];
    Task {
        kind,
        programs: vec!["violet-no-such-dump".into()],
        locations: Vec::new(),
        version_arg: None,
        fields: vec![
            field("format", "Output", formats, "custom"),
            level,
            field("clean", "Options", FieldKind::Flag, "false"),
            field("extra", "Options", FieldKind::Text, ""),
        ],
        objects: kind == TaskKind::Backup,
        targets: vec![Target {
            when: Vec::new(),
            kind: violet_core::PathKind::File,
            extension: "dump".into(),
        }],
        connection: Default::default(),
        commands: Vec::new(),
    }
}

/// A shell whose driver offers both tasks and may run programs.
fn tooled() -> Fixture {
    let mut fixture = fixture();
    let shell = &mut fixture.shell;
    shell.services.backend.registry().add(Arc::new(Tooled));
    let driver = DriverId::new("postgres");
    shell.settings.trusted_tools.insert(driver.to_string());
    shell.offers.insert(
        driver,
        Ok(Offer {
            tasks: vec![task(TaskKind::Backup), task(TaskKind::Restore)],
            download: None,
        }),
    );
    fixture
}

fn dialog(shell: &Shell) -> &TaskDialog {
    shell.task_dialog.as_ref().expect("the dialog is open")
}

/// A window whose dialogs do not wait to slide in. A test that has one draws
/// with nothing else: its clock stands still.
fn window() -> Headless<Shell> {
    Headless::new(1360.0, 860.0).reduce_motion()
}

/// Answers the preview the dialog waits for.
fn prepared(shell: &mut Shell, result: violet_core::Result<(PathBuf, ToolCommand)>) {
    let request = dialog(shell).preview_request.expect("a preview was asked");
    shell.task_event(Event::TaskPreview { request, result });
}

fn command() -> (PathBuf, ToolCommand) {
    let command = ToolCommand {
        program: "dump".into(),
        args: vec!["--verbose".into()],
        env: Vec::new(),
        password_env: None,
        stdout_to_path: false,
        stdin_from_path: false,
        stdin_lines: Vec::new(),
    };
    (PathBuf::from("dump"), command)
}

/// Starts a backup into the system's temporary folder.
fn started(shell: &mut Shell, id: ConnectionId) -> TaskId {
    shell.open_task(id, TaskKind::Backup, Vec::new());
    let folder = std::env::temp_dir().join("violet-no-such-folder");
    shell.task_ui.folder.set_text(folder.to_string_lossy());
    draw(shell);
    prepared(shell, Ok(command()));
    shell.task_start_clicked();
    shell.runs[0].id
}

#[test]
fn a_backup_starts_only_once_its_command_is_known() {
    let mut fixture = tooled();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    shell.open_task(id, TaskKind::Backup, Vec::new());
    shell.task_ui.folder.set_text("");
    draw(shell);
    assert!(dialog(shell).preview_request.is_none(), "no folder yet");
    shell.task_start_clicked();
    assert!(shell.runs.is_empty());

    shell.task_ui.folder.set_text("somewhere");
    draw(shell);
    assert!(!shell.task_ready());
    prepared(
        shell,
        Err(DbError::new(ErrorKind::Other, "dump was not found")),
    );
    draw(shell);
    shell.task_start_clicked();
    assert!(shell.runs.is_empty(), "it cannot run");

    // An answer to an earlier look is not this one's.
    let old = dialog(shell).preview_request.expect("asked");
    shell.task_ui.name.set_text("other");
    draw(shell);
    let result = Ok(command());
    shell.task_event(Event::TaskPreview {
        request: old,
        result,
    });
    assert!(!shell.task_ready());

    prepared(shell, Ok(command()));
    assert!(draw(shell).find("task-copy-command").is_some());
    shell.task_start_clicked();
    assert_eq!(shell.runs.len(), 1);
    assert!(shell.task_dialog.is_none());
    assert_eq!(shell.settings.backup_folder, "somewhere");
}

#[test]
fn a_session_on_another_database_has_its_tasks() {
    let mut fixture = tooled();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let other = shell.database_session(id, "stock").expect("a session");
    assert!(shell.services.profiles.get(other).is_none());
    shell.open_task(other, TaskKind::Backup, Vec::new());
    draw(shell);
    let profile = shell.profile(other).expect("a profile");
    assert!(whereabouts("PostgreSQL", &profile).contains("stock on "));
    let path = dialog(shell).path(&task(TaskKind::Backup), &profile);
    let name = path.expect("a path").to_string_lossy().into_owned();
    assert!(name.contains("stock-") && name.ends_with(".dump"), "{name}");
}

#[test]
fn settings_follow_the_dialog() {
    let mut fixture = tooled();
    let id = fixture.id;
    let mut app = window();
    let shell = &mut fixture.shell;
    shell.open_task(id, TaskKind::Backup, Vec::new());
    shell.task_dialog.as_mut().expect("open").page = Page::Settings;
    app.settle(shell);
    let level = ("task-setting", 1);
    assert!(app.tree.find(level).is_some());

    app.click(shell, ("task-setting", 2));
    assert_eq!(dialog(shell).settings["clean"], "true");
    app.update(shell, |_, cx| cx.scroll_to("task-settings", 9_000.0));
    app.click(shell, ("task-setting", 3));
    app.type_text(shell, "-j 4");
    assert_eq!(dialog(shell).settings["extra"], "-j 4");

    // A field that does not apply goes.
    let plain = TaskSettings::from([("format".to_owned(), "plain".to_owned())]);
    shell
        .task_dialog
        .as_mut()
        .expect("open")
        .settings
        .extend(plain);
    app.update(shell, |_, cx| cx.notify());
    assert!(app.tree.find(level).is_none());

    app.click(shell, "task-reset");
    assert_eq!(dialog(shell).settings, task(TaskKind::Backup).defaults());
    assert_eq!(shell.task_ui.texts["extra"].text(), "");
}

#[test]
fn what_to_back_up_is_picked() {
    let mut fixture = tooled();
    let id = fixture.id;
    let mut app = window();
    let shell = &mut fixture.shell;
    shell.open_task(id, TaskKind::Backup, Vec::new());
    app.settle(shell);
    assert!(
        app.tree.find("task-connect").is_some(),
        "it asks to connect"
    );

    connect(shell, id);
    app.update(shell, |_, cx| cx.notify());
    assert!(app.tree.find(("task-relation", 1)).is_none());
    app.click(shell, ("task-schema-open", 0));
    app.click(shell, ("task-relation", 1));
    let table = ObjectRef {
        schema: "public".into(),
        name: Some("orders".into()),
    };
    assert_eq!(dialog(shell).objects.iter().collect::<Vec<_>>(), [&table]);

    // The schema takes the place of what was picked in it.
    app.click(shell, "task-pick-all");
    let schema = ObjectRef {
        schema: "public".into(),
        name: None,
    };
    assert_eq!(dialog(shell).objects.iter().collect::<Vec<_>>(), [&schema]);
    app.click(shell, "task-whole");
    assert!(dialog(shell).objects.is_empty());

    shell.task_ui.filter.set_text("nothing like it");
    app.update(shell, |_, cx| cx.notify());
    assert!(app.tree.find(("task-schema", 0)).is_none());
}

#[test]
fn a_restore_file_is_looked_at_once() {
    let mut fixture = tooled();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    shell.open_task(id, TaskKind::Restore, Vec::new());
    shell.task_ui.input.set_text("no such file");
    draw(shell);
    assert!(
        shell
            .task_dialog
            .as_mut()
            .expect("open")
            .uninspected()
            .is_none()
    );

    // Any file that is there will do.
    let file = std::env::current_exe().expect("this test");
    shell.task_ui.input.set_text(file.to_string_lossy());
    draw(shell);
    assert!(
        shell
            .task_dialog
            .as_mut()
            .expect("open")
            .uninspected()
            .is_none()
    );
    shell.task_event(Event::InputInspected {
        path: file,
        result: Ok(TaskSettings::from([("format".into(), "plain".into())])),
    });
    assert!(dialog(shell).plain_sql(&task(TaskKind::Restore)));

    // It asks before it writes over the database.
    draw(shell);
    prepared(shell, Ok(command()));
    shell.task_start_clicked();
    assert!(shell.task_ui.confirm && shell.runs.is_empty());
    draw(shell);
    shell.start_task();
    assert_eq!(shell.runs.len(), 1);
}

#[test]
fn client_programs_that_did_not_download_can_be_tried_again() {
    let mut fixture = tooled();
    let id = fixture.id;
    let mut app = window();
    let shell = &mut fixture.shell;
    let driver = DriverId::new("postgres");
    shell.task_event(Event::ToolsDownloading {
        driver: driver.clone(),
        label: "PostgreSQL 17 tools".into(),
        size: 1 << 20,
    });
    // The download goes on as the dialog opens.
    shell.open_task(id, TaskKind::Backup, Vec::new());
    shell.task_dialog.as_mut().expect("open").page = Page::Files;
    app.settle(shell);
    assert!(app.tree.find("task-downloading").is_some());

    shell.task_event(Event::ToolsReady {
        driver: driver.clone(),
        result: Err(DbError::new(ErrorKind::Connection, "no network")),
    });
    app.update(shell, |_, cx| cx.notify());
    assert!(shell.offers.contains_key(&driver), "the dialog stays");
    app.update(shell, |_, cx| cx.scroll_to("task-files", 9_000.0));
    app.click(shell, "task-tools-retry");
    assert!(shell.task_ui.tools.is_empty());

    shell.task_event(Event::ProgramsFound {
        driver,
        kind: TaskKind::Backup,
        programs: vec![Program {
            name: "dump".into(),
            path: Some("dump".into()),
            version: Some("dump 9.6".into()),
        }],
    });
    assert!(dialog(shell).programs.is_some());
    app.update(shell, |_, cx| cx.notify());
}

#[test]
fn a_run_shows_its_log_and_how_it_ended() {
    let mut fixture = tooled();
    let id = fixture.id;
    let shell = &mut fixture.shell;
    let run = started(shell, id);
    assert_eq!(shell.task_log, Some(run), "its log opens");
    shell.task_event(Event::TaskOutput {
        task: run,
        lines: vec!["reading".into(), "warning: slow".into()],
    });
    let tree = draw(shell);
    assert!(tree.find("task-log-stop").is_some() && tree.find("task-again").is_none());

    shell.task_event(Event::TaskFinished {
        task: run,
        result: Err(DbError::new(ErrorKind::Cancelled, "Cancelled")),
    });
    assert!(matches!(&shell.runs[0].result, Some(Err(failure)) if failure.stopped));
    let tree = draw(shell);
    assert!(tree.find("task-again").is_some() && tree.find("task-log-stop").is_none());
    // Nothing to show in the folder.
    assert!(tree.find("task-log-reveal").is_none());

    // Again: the same dialog, not started.
    shell.run_task_again(run);
    assert!(shell.task_log.is_none() && !shell.task_ready());
    assert!(dialog(shell).folder.ends_with("violet-no-such-folder"));

    let run = started(shell, id);
    shell.task_event(Event::TaskFinished {
        task: run,
        result: Ok(TaskSummary {
            elapsed: Duration::from_secs(2),
            bytes: Some(2048),
        }),
    });
    assert!(draw(shell).find("task-log-reveal").is_some());
}

#[test]
fn programs_run_only_once_allowed() {
    let mut fixture = tooled();
    let id = fixture.id;
    let mut app = window();
    let shell = &mut fixture.shell;
    shell.settings.trusted_tools.clear();
    shell.open_task(id, TaskKind::Backup, Vec::new());
    app.click(shell, "task-vocabulary");
    assert!(app.tree.find("task-start").is_none());
    assert!(app.tree.find("task-vocabulary-text").is_some());
    assert!(dialog(shell).preview_request.is_none());
    app.click(shell, "task-allow");
    assert!(app.tree.find("task-start").is_some());
}

#[test]
fn every_icon_the_task_screens_name_exists() {
    higanbana_gpui::icon::register(super::super::icons::set());
    for source in [include_str!("pages.rs"), include_str!("runs.rs")] {
        for part in source.split("icon(\"").skip(1) {
            let name = part.split('"').next().unwrap_or_default();
            assert!(higanbana_gpui::icon::exists(name), "no icon {name}");
        }
    }
    for name in ["eye", "box", "hash", "table", "stop", "chevron-right"] {
        assert!(higanbana_gpui::icon::exists(name), "no icon {name}");
    }
}
