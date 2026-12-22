//! Backups and restores: the dialog that sets one up, the panel that shows
//! the ones running or done, and their log. The request, its defaults and
//! the backend calls are the egui screen's (`ui::tasks::TaskDialog`).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, Component, ConfirmDialog, Dialog, DialogSize, Field, FileField,
    Form, FormState, IconButton, Input, PasswordInput, PasswordState, Progress, ProgressSize,
    RunTimer, RunTimerState,
};
use higanbana_gpui::prelude::*;
use violet_app::tasks::TaskSummary;
use violet_app::{Event, TaskId};
use violet_core::{ConnectionId, DriverId, ErrorKind, ObjectRef, Secret, TaskKind};

use super::{ComponentSize, Link, Shell, Toast, Variant, answer_picker, error_toast};
use crate::ui::providers::format_size;
use crate::ui::tasks::{DEFAULT_NAME, TaskDialog, reveal};
use crate::ui::workspace::format_duration;

/// Lines of a task's output kept.
const LOG_LINES: usize = 5_000;
/// Lines of it the log dialog shows.
const LOG_SHOWN: usize = 300;
/// Finished tasks kept in the panel.
const KEPT: usize = 6;

/// A task started from the dialog.
pub struct TaskRun {
    id: TaskId,
    connection: ConnectionId,
    kind: TaskKind,
    path: PathBuf,
    timer: RunTimerState,
    log: VecDeque<String>,
    result: Option<Result<TaskSummary, String>>,
}

impl TaskRun {
    pub(super) fn running(&self) -> bool {
        self.result.is_none()
    }
}

/// The inputs of the dialog; the rest of the request lives in `TaskDialog`.
#[derive(Default)]
pub struct TaskUi {
    form: FormState,
    folder: TextInputState,
    name: TextInputState,
    input: TextInputState,
    password: PasswordState,
    /// What stopped Start, under the form.
    error: Option<String>,
    /// A restore asks for a second click.
    confirm: bool,
}

/// The key a task's last settings are saved under.
fn settings_key(driver: &DriverId, kind: TaskKind) -> String {
    format!("{driver}/{}", kind.label().to_lowercase())
}

/// Where backups go before the user picks: the documents folder.
fn default_folder() -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    home.map(PathBuf::from)
        .map(|home| {
            let documents = home.join("Documents");
            if documents.is_dir() { documents } else { home }
        })
        .map(|folder| folder.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Shell {
    pub(super) fn open_task(
        &mut self,
        connection: ConnectionId,
        kind: TaskKind,
        objects: Vec<ObjectRef>,
    ) {
        let Some(profile) = self.services.profiles.get(connection).cloned() else {
            return;
        };
        let driver = profile.driver.clone();
        let mut dialog = TaskDialog::new(connection, driver.clone(), kind, objects);
        dialog.folder = if self.settings.backup_folder.is_empty() {
            default_folder()
        } else {
            self.settings.backup_folder.clone()
        };
        if !self.settings.backup_name.is_empty() {
            dialog.name.clone_from(&self.settings.backup_name);
        }
        if let Some(folder) = self.settings.client_folders.get(driver.as_str()) {
            dialog.client.clone_from(folder);
        }
        self.task_ui = TaskUi {
            folder: TextInputState::with_text(dialog.folder.clone()),
            name: TextInputState::with_text(dialog.name.clone()),
            ..TaskUi::default()
        };
        if !self.offers.contains_key(&driver) && self.offers_loading.insert(driver.clone()) {
            self.services.backend.load_tasks(driver);
        }
        self.task_dialog = Some(dialog);
        self.init_task();
    }

    /// Fills the dialog's settings once its driver's tasks are known.
    fn init_task(&mut self) {
        let Some(dialog) = &mut self.task_dialog else {
            return;
        };
        let Some(Ok(offer)) = self.offers.get(&dialog.driver) else {
            return;
        };
        if let Some(task) = offer.tasks.iter().find(|task| task.kind == dialog.kind) {
            let last = self
                .settings
                .task_settings
                .get(&settings_key(&dialog.driver, dialog.kind));
            dialog.initialize(task, last);
        }
    }

    /// Copies what the inputs hold into the dialog, before it is read.
    pub(super) fn sync_task(&mut self) {
        if let Some(dialog) = &mut self.task_dialog {
            let ui = &self.task_ui;
            dialog.folder.clear();
            dialog.folder.push_str(ui.folder.text());
            dialog.name.clear();
            dialog.name.push_str(ui.name.text());
            dialog.input.clear();
            dialog.input.push_str(ui.input.text());
        }
    }

    pub(super) fn save_settings(&mut self) {
        if let Err(error) = self.services.settings.write(&self.settings) {
            self.toasts
                .push(error_toast("Could not save settings", error.to_string()));
        }
    }

    /// Asks for the second click of a restore, or starts the task.
    fn task_start_clicked(&mut self) {
        self.sync_task();
        let Some(dialog) = &self.task_dialog else {
            return;
        };
        let restore = dialog.kind == TaskKind::Restore;
        if !self.task_request_ready() {
            return;
        }
        if restore && !self.task_ui.confirm {
            self.task_ui.confirm = true;
        } else {
            self.start_task();
        }
    }

    /// Whether the dialog describes a task that can run; says why not.
    fn task_request_ready(&mut self) -> bool {
        let Some(dialog) = &self.task_dialog else {
            return false;
        };
        let Some(profile) = self.services.profiles.get(dialog.connection) else {
            return false;
        };
        let Some(Ok(offer)) = self.offers.get(&dialog.driver) else {
            return false;
        };
        let Some(task) = offer.tasks.iter().find(|task| task.kind == dialog.kind) else {
            return false;
        };
        let missing = match dialog.kind {
            TaskKind::Backup => "Pick a folder to write the backup to.",
            TaskKind::Restore => "Pick the file or folder to restore from.",
        };
        if dialog.request(task, profile).is_none() {
            self.task_ui.error = Some(missing.to_owned());
            return false;
        }
        self.task_ui.error = None;
        true
    }

    fn start_task(&mut self) {
        self.task_ui.confirm = false;
        self.sync_task();
        let Some(dialog) = &self.task_dialog else {
            return;
        };
        let Some(profile) = self.services.profiles.get(dialog.connection).cloned() else {
            return;
        };
        let Some(Ok(offer)) = self.offers.get(&dialog.driver) else {
            return;
        };
        let Some(task) = offer.tasks.iter().find(|task| task.kind == dialog.kind) else {
            return;
        };
        let Some(request) = dialog.request(task, &profile) else {
            return;
        };
        if !self.settings.trusted_tools.contains(dialog.driver.as_str()) {
            return;
        }
        // What ran is what the dialog opens with next time.
        self.settings.task_settings.insert(
            settings_key(&dialog.driver, dialog.kind),
            request.settings.clone(),
        );
        if dialog.kind == TaskKind::Backup {
            dialog
                .folder
                .trim()
                .clone_into(&mut self.settings.backup_folder);
            dialog
                .name
                .trim()
                .clone_into(&mut self.settings.backup_name);
        }
        let client = dialog.client_folder();
        match &client {
            Some(client) => {
                self.settings.client_folders.insert(
                    dialog.driver.to_string(),
                    client.to_string_lossy().into_owned(),
                );
            }
            None => {
                self.settings.client_folders.remove(dialog.driver.as_str());
            }
        }
        let password = (!self.task_ui.password.is_empty())
            .then(|| Secret::new(self.task_ui.password.text().to_owned()));
        let path = PathBuf::from(&request.path);
        let (connection, kind) = (dialog.connection, dialog.kind);
        let id = self
            .services
            .backend
            .run_task(profile, request, client, password);
        let mut timer = RunTimerState::default();
        timer.start(Instant::now());
        self.runs.insert(
            0,
            TaskRun {
                id,
                connection,
                kind,
                path,
                timer,
                log: VecDeque::new(),
                result: None,
            },
        );
        self.prune_runs();
        self.task_dialog = None;
        self.task_ui = TaskUi::default();
        let name = self.name(connection);
        self.toasts
            .push_success(format!("{} of {name} started", kind.label()));
        self.save_settings();
    }

    /// Keeps the running tasks and the last few finished ones.
    fn prune_runs(&mut self) {
        let mut done = 0;
        self.runs.retain(|run| {
            if run.running() {
                return true;
            }
            done += 1;
            done <= KEPT
        });
    }

    /// Handles the events of the tasks; gives back any other.
    pub(super) fn task_event(&mut self, event: Event) -> Option<Event> {
        match event {
            Event::Tasks { driver, result } => {
                self.offers_loading.remove(&driver);
                self.offers
                    .insert(driver, result.map_err(|error| error.to_string()));
                self.init_task();
            }
            Event::ToolsDownloading { label, size, .. } => {
                self.toasts.push(
                    Toast::new(format!("Downloading {label}")).description(format_size(size)),
                );
            }
            Event::ToolsReady { driver, result } => match result {
                Ok(Some(_)) => {
                    self.toasts.push_success("Client programs downloaded");
                }
                Ok(None) => {}
                Err(error) => {
                    self.toasts.push(error_toast(
                        "Could not download the client programs",
                        error.message,
                    ));
                    self.offers.remove(&driver);
                }
            },
            Event::InputInspected { path, result } => {
                if let (Ok(settings), Some(dialog)) = (result, &mut self.task_dialog) {
                    dialog.apply_inspection(&path, settings);
                }
            }
            Event::TaskOutput { task, lines } => {
                if let Some(run) = self.runs.iter_mut().find(|run| run.id == task) {
                    run.log.extend(lines);
                    while run.log.len() > LOG_LINES {
                        run.log.pop_front();
                    }
                }
            }
            Event::TaskFinished { task, result } => {
                let index = self.runs.iter().position(|run| run.id == task)?;
                let (connection, kind) = (self.runs[index].connection, self.runs[index].kind);
                let cancelled = result
                    .as_ref()
                    .is_err_and(|error| error.kind == ErrorKind::Cancelled);
                let failure = result.as_ref().err().map(|error| error.message.clone());
                let run = &mut self.runs[index];
                run.timer.stop(Instant::now());
                run.result = Some(result.map_err(|error| error.message));
                let name = self.name(connection);
                let what = kind.label();
                match failure {
                    None => {
                        self.toasts
                            .push_success(format!("{what} of {name} finished"));
                    }
                    Some(_) if cancelled => {
                        self.toasts
                            .push(Toast::new(format!("{what} of {name} stopped")));
                    }
                    Some(message) => {
                        self.toasts
                            .push(error_toast(format!("{what} of {name} failed"), message));
                    }
                }
                self.prune_runs();
                // A restore changed the catalog the tree shows, even one that
                // stopped or failed partway.
                if kind == TaskKind::Restore && matches!(self.link(connection), Link::Online { .. })
                {
                    self.refresh_connection(connection);
                }
            }
            // Not shown by this screen yet.
            Event::ProgramsFound { .. } | Event::TaskPreview { .. } => {}
            other => return Some(other),
        }
        None
    }

    // ---- view ---------------------------------------------------------

    /// The dialogs of this file, laid over the window.
    pub(super) fn task_dialogs(&self, cx: &mut RenderCx<'_, Self>) -> Vec<Element<Self>> {
        vec![
            self.task_dialog(cx),
            self.restore_confirm(cx),
            self.log_dialog(cx),
        ]
    }

    fn restore_confirm(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let target = self
            .task_dialog
            .as_ref()
            .map(|d| self.name(d.connection))
            .unwrap_or_default();
        ConfirmDialog::new("task-restore-confirm", self.task_ui.confirm)
            .title("Restore?")
            .text(format!(
                "The restore runs on {target} and can overwrite what is already there."
            ))
            .labels("Restore", "Cancel")
            .on_confirm(|shell: &mut Self, _, cx| {
                shell.start_task();
                cx.notify();
            })
            .on_cancel(|shell: &mut Self, _, cx| {
                shell.task_ui.confirm = false;
                cx.notify();
            })
            .render(cx)
    }

    fn task_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let Some(dialog) = &self.task_dialog else {
            return Dialog::new("task-dialog", false).render(cx);
        };
        let name = self.name(dialog.connection);
        let driver_name = self
            .services
            .backend
            .registry()
            .get(&dialog.driver)
            .map_or_else(|| dialog.driver.to_string(), |driver| driver.info().name);
        let title = match dialog.kind {
            TaskKind::Backup => format!("Backup of {name}"),
            TaskKind::Restore => format!("Restore into {name}"),
        };
        let shell = Dialog::new("task-dialog", true)
            .title(title)
            .description(driver_name.clone())
            .size(DialogSize::Lg)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.task_dialog = None;
                    shell.task_ui = TaskUi::default();
                }
                cx.notify();
            });
        let cancel = Button::new("task-cancel", "Cancel")
            .variant(Variant::Ghost)
            .on_click(|shell: &mut Self, _, cx| {
                shell.task_dialog = None;
                shell.task_ui = TaskUi::default();
                cx.notify();
            })
            .render(cx);
        let trusted = self.settings.trusted_tools.contains(dialog.driver.as_str());
        if !trusted {
            let driver = dialog.driver.clone();
            let allow = Button::new("task-allow", "Allow and continue")
                .icon(icon("archive"))
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.settings.trusted_tools.insert(driver.to_string());
                    shell.save_settings();
                    cx.notify();
                })
                .render(cx);
            let notice =
                Callout::<Self>::new(CalloutKind::Warning, "Allow programs on this computer?")
                    .description(format!(
                        "Backups and restores run {driver_name}'s own tools on this computer. \
                         Unlike the provider itself, which runs in a sandbox, they run as you: \
                         they read and write files and reach the server directly, with the \
                         connection's password."
                    ))
                    .render(cx);
            return shell
                .child(notice)
                .footer(div().gap(8.0).child(cancel).child(allow))
                .render(cx);
        }
        let task = match self.offers.get(&dialog.driver) {
            None => {
                let waiting = Progress::new("task-loading").indeterminate().render(cx);
                return shell
                    .child(
                        div()
                            .flex_col()
                            .gap(8.0)
                            .child(text(format!("Loading what {driver_name} offers…")))
                            .child(waiting),
                    )
                    .footer(cancel)
                    .render(cx);
            }
            Some(Err(message)) => {
                let driver = dialog.driver.clone();
                let retry = Button::new("task-retry", "Retry")
                    .variant(Variant::Outline)
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.offers.remove(&driver);
                        shell.offers_loading.insert(driver.clone());
                        shell.services.backend.load_tasks(driver.clone());
                        cx.notify();
                    })
                    .render(cx);
                let notice = Callout::<Self>::new(CalloutKind::Error, message.clone())
                    .action(retry)
                    .render(cx);
                return shell.child(notice).footer(cancel).render(cx);
            }
            Some(Ok(offer)) => offer.tasks.iter().find(|task| task.kind == dialog.kind),
        };
        let Some(task) = task else {
            let notice = Callout::<Self>::new(
                CalloutKind::Info,
                format!(
                    "{driver_name} does not offer a {}.",
                    dialog.kind.label().to_lowercase()
                ),
            )
            .render(cx);
            return shell.child(notice).footer(cancel).render(cx);
        };

        let ui = &self.task_ui;
        let mut form = Form::new("task-form", &ui.form, |shell: &mut Self| {
            &mut shell.task_ui.form
        });
        match dialog.kind {
            TaskKind::Backup => {
                let folder = FileField::new("task-folder", &ui.folder, |shell: &mut Self| {
                    &mut shell.task_ui.folder
                })
                .folder()
                .placeholder("Folder the backup goes to")
                .button_label("Choose…")
                .on_browse(|shell: &mut Self, cx| {
                    let start = PathBuf::from(shell.task_ui.folder.text().trim());
                    let mut picker = rfd::AsyncFileDialog::new().set_title("Choose a folder");
                    if start.is_dir() {
                        picker = picker.set_directory(start);
                    }
                    let reply = cx.responder(|shell: &mut Self, path: Option<PathBuf>, cx| {
                        if let Some(path) = path {
                            shell
                                .task_ui
                                .folder
                                .set_text(path.to_string_lossy().into_owned());
                            cx.notify();
                        }
                    });
                    answer_picker(picker.pick_folder(), reply);
                })
                .render(cx);
                let file = Input::new("task-name", &ui.name, |shell: &mut Self| {
                    &mut shell.task_ui.name
                })
                .placeholder(DEFAULT_NAME)
                .render(cx);
                let target = self
                    .services
                    .profiles
                    .get(dialog.connection)
                    .and_then(|profile| dialog.path(task, profile));
                let name_field = Field::new("File name", file).control_id("task-name");
                let name_field = match target {
                    Some(path) => name_field.description(format!("Writes {}", path.display())),
                    None => name_field
                        .description("Variables: ${connection} ${database} ${date} ${timestamp}"),
                };
                form = form
                    .field(
                        Field::new("Folder", folder)
                            .control_id("task-folder")
                            .required(true),
                    )
                    .field(name_field);
            }
            TaskKind::Restore => {
                let driver = dialog.driver.clone();
                let input = FileField::new("task-input", &ui.input, |shell: &mut Self| {
                    &mut shell.task_ui.input
                })
                .placeholder("File or folder to restore")
                .button_label("Choose…")
                .on_browse(move |_: &mut Self, cx| {
                    let driver = driver.clone();
                    let reply = cx.responder(move |shell: &mut Self, path: Option<PathBuf>, cx| {
                        if let Some(path) = path {
                            shell
                                .task_ui
                                .input
                                .set_text(path.to_string_lossy().into_owned());
                            shell.services.backend.inspect_input(driver, path);
                            cx.notify();
                        }
                    });
                    let picker = rfd::AsyncFileDialog::new().set_title("Choose what to restore");
                    answer_picker(picker.pick_file(), reply);
                })
                .render(cx);
                form = form.field(
                    Field::new("Restore from", input)
                        .control_id("task-input")
                        .required(true),
                );
            }
        }
        let keeps_password = self
            .services
            .profiles
            .get(dialog.connection)
            .is_some_and(|p| p.save_password || p.is_file());
        if !keeps_password {
            let password = PasswordInput::new("task-password", &ui.password, |shell: &mut Self| {
                &mut shell.task_ui.password
            })
            .placeholder("Password")
            .render(cx);
            form = form.field(
                Field::new("Password", password)
                    .control_id("task-password")
                    .description("This connection keeps no password."),
            );
        }
        if let Some(error) = &ui.error {
            form = form.child(Callout::<Self>::new(CalloutKind::Error, error.clone()).render(cx));
        }
        let form = form.on_submit(|shell: &mut Self, cx| {
            shell.task_start_clicked();
            cx.notify();
        });
        let (label, glyph) = match dialog.kind {
            TaskKind::Backup => ("Start backup", "archive"),
            TaskKind::Restore => ("Start restore", "archive-restore"),
        };
        let start = Button::new("task-start", label)
            .icon(icon(glyph))
            .on_click(|shell: &mut Self, _, cx| {
                shell.task_start_clicked();
                cx.notify();
            })
            .render(cx);
        shell
            .child(form.render(cx))
            .footer(div().gap(8.0).child(cancel).child(start))
            .render(cx)
    }

    fn log_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let run = self
            .task_log
            .and_then(|id| self.runs.iter().find(|run| run.id == id));
        let dialog = Dialog::new("task-log", run.is_some())
            .size(DialogSize::Lg)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.task_log = None;
                }
                cx.notify();
            });
        let Some(run) = run else {
            return dialog.render(cx);
        };
        let theme = cx.theme().clone();
        let skipped = run.log.len().saturating_sub(LOG_SHOWN);
        let mut body = div().flex_col().gap(2.0).text_size(12.0);
        if run.log.is_empty() {
            body = body.child(text("Nothing printed yet.").text_color(theme.muted_foreground));
        }
        if skipped > 0 {
            body = body.child(
                text(format!("… {skipped} earlier lines"))
                    .text_color(theme.muted_foreground)
                    .italic(),
            );
        }
        for line in run.log.iter().skip(skipped) {
            body = body.child(text(line.clone()).whitespace_nowrap());
        }
        let path = run.path.clone();
        let close = Button::new("task-log-close", "Close")
            .variant(Variant::Ghost)
            .on_click(|shell: &mut Self, _, cx| {
                shell.task_log = None;
                cx.notify();
            })
            .render(cx);
        let show = Button::new("task-log-reveal", "Show in folder")
            .variant(Variant::Outline)
            .icon(icon("folder-open"))
            .on_click(move |_: &mut Self, _, _| reveal(&path))
            .render(cx);
        dialog
            .title(format!(
                "{} of {}",
                run.kind.label(),
                self.name(run.connection)
            ))
            .description(run.path.display().to_string())
            .child(body)
            .footer(div().gap(8.0).child(show).child(close))
            .render(cx)
    }

    /// The running and finished tasks, at the foot of the sidebar.
    pub(super) fn task_panel(&self, cx: &mut RenderCx<'_, Self>) -> Option<Element<Self>> {
        if self.runs.is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let mut rows = div().flex_col().gap(6.0).px(6.0).pb(8.0);
        for (index, run) in self.runs.iter().enumerate() {
            let id = run.id;
            let name = format!("{} of {}", run.kind.label(), self.name(run.connection));
            let (status, color) = match &run.result {
                None => (String::new(), theme.muted_foreground),
                Some(Ok(summary)) => (
                    format!("Done in {}", format_duration(summary.elapsed)),
                    theme.success,
                ),
                Some(Err(message)) => (message.clone(), theme.destructive),
            };
            let action = if run.running() {
                IconButton::new(("task-stop", index), "stop")
                    .size(ComponentSize::Sm)
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.services.backend.cancel_task(id);
                        cx.stop_propagation();
                        cx.notify();
                    })
                    .render(cx)
            } else {
                IconButton::new(("task-dismiss", index), "x")
                    .size(ComponentSize::Sm)
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.runs.retain(|run| run.id != id);
                        cx.stop_propagation();
                        cx.notify();
                    })
                    .render(cx)
            };
            let timing: Element<Self> = if run.running() {
                RunTimer::new(&run.timer)
                    .format(format_duration)
                    .size(11.0)
                    .render(cx)
            } else {
                div().max_w(140.0).child(
                    text(status)
                        .text_size(11.0)
                        .text_color(color)
                        .whitespace_nowrap(),
                )
            };
            let glyph = match run.kind {
                TaskKind::Backup => "archive",
                TaskKind::Restore => "archive-restore",
            };
            let mut row = div()
                .id(("task-row", index))
                .flex_col()
                .gap(4.0)
                .p(8.0)
                .rounded(6.0)
                .bg(theme.card)
                .cursor_pointer()
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.task_log = Some(id);
                    cx.notify();
                })
                .child(
                    div()
                        .gap(6.0)
                        .items_center()
                        .child(icon(glyph).size(14.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(0.0)
                                .child(text(name).whitespace_nowrap()),
                        )
                        .child(timing)
                        .child(action),
                );
            if run.running() {
                row = row.child(
                    Progress::new(("task-progress", index))
                        .indeterminate()
                        .size(ProgressSize::XSmall)
                        .render(cx),
                );
            }
            rows = rows.child(row);
        }
        Some(
            div()
                .flex_col()
                .flex_shrink_0()
                .child(div().h(1.0).bg(theme.sidebar_border))
                .child(
                    div()
                        .h(32.0)
                        .px(12.0)
                        .items_center()
                        .child(text("Tasks").font_bold().text_color(theme.foreground)),
                )
                .child(rows),
        )
    }
}
