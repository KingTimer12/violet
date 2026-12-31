//! Backups and restores: the dialog that sets one up, the panel that shows
//! the ones running or done, and their log. The request, its defaults and
//! what the pages say are `ui::tasks`'.

mod pages;
mod runs;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, Component, ConfirmDialog, Dialog, FormState, NumberState,
    PasswordState, Progress, RunTimerState, SegmentedControl, SelectState,
};
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll;
use violet_app::tasks::TaskSummary;
use violet_app::{Event, TaskId};
use violet_core::{
    ConnectionId, ConnectionProfile, DriverId, ErrorKind, FieldKind, ObjectRef, Secret, Task,
    TaskKind, TaskRequest,
};

use super::ai::code_block;
use super::{Link, Shell, Toast, ToastTone, Variant, error_toast};
use crate::ui::tasks::{
    CONSENT_LIMITS, LOG_LINES, Page, TaskDialog, Tools, bytes, consent_download, consent_programs,
    default_folder, no_command, pages, settings_key, whereabouts,
};

/// Finished tasks kept in the panel.
const KEPT: usize = 6;
/// The height of a page of the dialog.
const PAGE: f32 = 360.0;

/// How a task ended, when not well.
pub struct Failure {
    message: String,
    /// The user stopped it.
    stopped: bool,
}

/// A task started from the dialog.
pub struct TaskRun {
    id: TaskId,
    connection: ConnectionId,
    kind: TaskKind,
    path: PathBuf,
    timer: RunTimerState,
    log: VecDeque<String>,
    result: Option<Result<TaskSummary, Failure>>,
    /// The size of what a backup has written so far, and when it was looked
    /// at.
    size: Option<u64>,
    sized: Option<Instant>,
    /// The dialog it was started from, to run it again.
    setup: TaskDialog,
}

impl TaskRun {
    pub(super) const fn running(&self) -> bool {
        self.result.is_none()
    }

    /// Backups grow on disk: sees how far along this one is, now and then.
    fn measure(&mut self) {
        let due = self
            .sized
            .is_none_or(|at| at.elapsed() > Duration::from_millis(700));
        if self.kind == TaskKind::Backup && self.running() && due {
            self.size = crate::ui::tasks::size(&self.path);
            self.sized = Some(Instant::now());
        }
    }
}

/// The inputs of the dialog; the rest of the request lives in `TaskDialog`.
#[derive(Default)]
pub struct TaskUi {
    form: FormState,
    folder: TextInputState,
    name: TextInputState,
    input: TextInputState,
    client: TextInputState,
    filter: TextInputState,
    password: PasswordState,
    /// The provider's settings by field. The values are the dialog's; these
    /// follow them.
    texts: HashMap<String, TextInputState>,
    numbers: HashMap<String, NumberState>,
    choices: HashMap<String, SelectState>,
    /// A restore asks for a second click.
    confirm: bool,
    /// The consent lists everything the programs may be told.
    vocabulary: bool,
    /// Client programs being downloaded, or why they could not be. Kept
    /// from one dialog to the next.
    tools: HashMap<DriverId, Tools>,
}

impl TaskUi {
    /// Empties the inputs, to say what `dialog` does.
    fn open(&mut self, dialog: &TaskDialog) {
        *self = Self {
            folder: TextInputState::with_text(dialog.folder.clone()),
            name: TextInputState::with_text(dialog.name.clone()),
            input: TextInputState::with_text(dialog.input.clone()),
            client: TextInputState::with_text(dialog.client.clone()),
            filter: TextInputState::with_text(dialog.filter.clone()),
            tools: std::mem::take(&mut self.tools),
            ..Self::default()
        };
    }

    /// Has the settings' inputs show the dialog's values, which a restore
    /// file or a reset may have changed.
    fn follow(&mut self, dialog: &mut TaskDialog, task: &Task) {
        for field in &task.fields {
            let value = dialog
                .settings
                .entry(field.id.clone())
                .or_insert_with(|| field.default.clone());
            match &field.kind {
                FieldKind::Flag => {}
                FieldKind::Text => {
                    let input = self.texts.entry(field.id.clone()).or_default();
                    if input.text() != value.as_str() {
                        input.set_text(value.clone());
                    }
                }
                FieldKind::Number { min, .. } => {
                    let number = value.parse::<i64>().unwrap_or(*min) as f64;
                    let input = self
                        .numbers
                        .entry(field.id.clone())
                        .or_insert_with(|| NumberState::new(number));
                    if input.value() != number {
                        input.set_value(number);
                    }
                }
                FieldKind::Choice(_) => {
                    self.choices.entry(field.id.clone()).or_default();
                }
            }
        }
    }
}

impl Shell {
    pub(super) fn open_task(
        &mut self,
        connection: ConnectionId,
        kind: TaskKind,
        objects: Vec<ObjectRef>,
    ) {
        let Some(profile) = self.profile(connection) else {
            return;
        };
        let driver = profile.driver;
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
        if !matches!(self.offers.get(&driver), Some(Ok(_))) {
            self.ask_offer(driver);
        }
        self.show_task(dialog);
    }

    /// Asks what a driver offers, once at a time.
    fn ask_offer(&mut self, driver: DriverId) {
        self.offers.remove(&driver);
        if self.offers_loading.insert(driver.clone()) {
            self.services.backend.load_tasks(driver);
        }
    }

    fn show_task(&mut self, dialog: TaskDialog) {
        self.task_ui.open(&dialog);
        self.task_dialog = Some(dialog);
        self.init_task();
    }

    fn close_task(&mut self) {
        if let Some(dialog) = self.task_dialog.take() {
            self.task_ui.open(&TaskDialog::new(
                dialog.connection,
                dialog.driver,
                dialog.kind,
                Vec::new(),
            ));
        }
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

    /// Copies what the inputs hold into the dialog, before it is read, and
    /// asks again for what depends on what changed: the command, the client
    /// programs and what a restore file is.
    pub(super) fn sync_task(&mut self) {
        for run in &mut self.runs {
            run.measure();
        }
        let Some(connection) = self.task_dialog.as_ref().map(|dialog| dialog.connection) else {
            return;
        };
        // Its connection may be gone.
        let Some(profile) = self.profile(connection) else {
            self.close_task();
            return;
        };
        let Some(dialog) = &mut self.task_dialog else {
            return;
        };
        let ui = &mut self.task_ui;
        for (held, input) in [
            (&mut dialog.folder, &ui.folder),
            (&mut dialog.name, &ui.name),
            (&mut dialog.input, &ui.input),
            (&mut dialog.client, &ui.client),
            (&mut dialog.filter, &ui.filter),
        ] {
            input.text().clone_into(held);
        }
        if !self.settings.trusted_tools.contains(dialog.driver.as_str()) {
            return;
        }
        let Some(Ok(offer)) = self.offers.get(&dialog.driver) else {
            return;
        };
        let Some(task) = offer.tasks.iter().find(|task| task.kind == dialog.kind) else {
            return;
        };
        dialog.settle_page(task);
        ui.follow(dialog, task);
        let backend = &self.services.backend;
        if let Some(path) = dialog.uninspected() {
            backend.inspect_input(dialog.driver.clone(), path);
        }
        let stale = dialog.stale(task, &profile);
        if stale.programs {
            backend.find_programs(dialog.driver.clone(), task.clone(), dialog.client_folder());
        }
        if stale.preview
            && let Some(request) = dialog.request(task, &profile)
        {
            let id = backend.preview_task(profile, request, dialog.client_folder());
            dialog.preview_request = Some(id);
        }
    }

    pub(super) fn save_settings(&mut self) {
        if let Err(error) = self.services.settings.write(&self.settings) {
            self.toasts
                .push(error_toast("Could not save settings", error.to_string()));
        }
    }

    /// Whether the command is known, so that the task can start.
    fn task_ready(&self) -> bool {
        self.task_dialog
            .as_ref()
            .is_some_and(|dialog| matches!(dialog.preview, Some(Ok(_))))
    }

    /// Asks for the second click of a restore, or starts the task.
    fn task_start_clicked(&mut self) {
        self.sync_task();
        if !self.task_ready() {
            return;
        }
        let restore = self
            .task_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == TaskKind::Restore);
        if restore && !self.task_ui.confirm {
            self.task_ui.confirm = true;
        } else {
            self.start_task();
        }
    }

    /// The dialog's request as it would run now, with its profile.
    fn task_request(&self) -> Option<(ConnectionProfile, TaskRequest)> {
        let dialog = self.task_dialog.as_ref()?;
        let profile = self.profile(dialog.connection)?;
        let offer = self.offers.get(&dialog.driver)?.as_ref().ok()?;
        let task = offer.tasks.iter().find(|task| task.kind == dialog.kind)?;
        let request = dialog.request(task, &profile)?;
        Some((profile, request))
    }

    fn start_task(&mut self) {
        self.task_ui.confirm = false;
        self.sync_task();
        let Some((profile, request)) = self.task_request() else {
            return;
        };
        let Some(dialog) = self.task_dialog.take() else {
            return;
        };
        if !self.settings.trusted_tools.contains(dialog.driver.as_str()) {
            self.task_dialog = Some(dialog);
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
        self.task_ui.open(&dialog);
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
                size: None,
                sized: None,
                setup: dialog,
            },
        );
        self.prune_runs();
        // Closing the log leaves the task running, in the sidebar.
        self.task_log = Some(id);
        self.save_settings();
    }

    /// Opens the dialog a finished task was started from, as it was then.
    fn run_task_again(&mut self, id: TaskId) {
        let Some(run) = self.runs.iter().find(|run| run.id == id) else {
            return;
        };
        let mut dialog = run.setup.clone();
        dialog.reset();
        dialog.refresh();
        dialog.preview = None;
        self.task_log = None;
        self.show_task(dialog);
    }

    /// Keeps the running tasks and the last few finished ones.
    fn prune_runs(&mut self) {
        let mut done = 0;
        let shown = self.task_log;
        self.runs.retain(|run| {
            if run.running() {
                return true;
            }
            done += 1;
            done <= KEPT || shown == Some(run.id)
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
            Event::ToolsDownloading {
                driver,
                label,
                size,
            } => {
                self.toasts.push(
                    Toast::new(format!("Downloading {label}"))
                        .description(bytes(size))
                        .tone(ToastTone::Info),
                );
                self.task_ui
                    .tools
                    .insert(driver, Tools::Downloading { label, size });
            }
            Event::ToolsReady { driver, result } => {
                let label = match self.task_ui.tools.remove(&driver) {
                    Some(Tools::Downloading { label, .. }) => label,
                    _ => "Client programs".to_owned(),
                };
                match result {
                    Ok(Some(_)) => {
                        self.toasts.push_success(format!("{label} downloaded"));
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.toasts.push(error_toast(
                            format!("Could not download {label}"),
                            error.message.clone(),
                        ));
                        self.task_ui
                            .tools
                            .insert(driver.clone(), Tools::Failed(error.message));
                    }
                }
                // Look again: the programs may be there now.
                if let Some(dialog) = &mut self.task_dialog
                    && dialog.driver == driver
                {
                    dialog.refresh();
                }
            }
            Event::ProgramsFound {
                driver,
                kind,
                programs,
            } => {
                if let Some(dialog) = &mut self.task_dialog
                    && dialog.driver == driver
                    && dialog.kind == kind
                {
                    dialog.programs = Some(programs);
                }
            }
            Event::TaskPreview { request, result } => {
                if let Some(dialog) = &mut self.task_dialog
                    && dialog.preview_request == Some(request)
                {
                    dialog.preview = Some(result.map_err(|error| error.message));
                }
            }
            Event::InputInspected { path, result } => match result {
                Ok(settings) => {
                    if let Some(dialog) = &mut self.task_dialog {
                        dialog.apply_inspection(&path, settings);
                    }
                }
                Err(error) => log::warn!("inspect {}: {error}", path.display()),
            },
            Event::TaskOutput { task, lines } => {
                if let Some(run) = self.runs.iter_mut().find(|run| run.id == task) {
                    run.log.extend(lines);
                    let extra = run.log.len().saturating_sub(LOG_LINES);
                    run.log.drain(..extra);
                }
            }
            Event::TaskFinished { task, result } => {
                let run = self.runs.iter_mut().find(|run| run.id == task)?;
                let (connection, kind) = (run.connection, run.kind);
                run.timer.stop(Instant::now());
                let failure = result.as_ref().err().map(|error| {
                    let stopped = error.kind == ErrorKind::Cancelled;
                    (stopped, error.message.clone())
                });
                run.result = Some(result.map_err(|error| Failure {
                    stopped: error.kind == ErrorKind::Cancelled,
                    message: error.message,
                }));
                log::info!("{} ({}) ended", kind.label(), run.path.display());
                let name = self.name(connection);
                let what = kind.label();
                match failure {
                    None => {
                        self.toasts
                            .push_success(format!("{what} of {name} finished"));
                    }
                    Some((true, _)) => {
                        self.toasts.push(
                            Toast::new(format!("{what} of {name} stopped")).tone(ToastTone::Info),
                        );
                    }
                    Some((false, message)) => {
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
            .and_then(|dialog| Some(dialog.restores_into(&self.profile(dialog.connection)?)))
            .unwrap_or_default();
        ConfirmDialog::new("task-restore-confirm", self.task_ui.confirm)
            .title("Restore?")
            .text(format!("{target} Objects in the database may be replaced."))
            .labels("Restore", "Cancel")
            .destructive(true)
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
        let open = self
            .task_dialog
            .as_ref()
            .and_then(|dialog| Some((dialog, self.profile(dialog.connection)?)));
        let Some((dialog, profile)) = open else {
            return Dialog::new("task-dialog", false).render(cx);
        };
        let driver_name = self
            .services
            .backend
            .registry()
            .get(&dialog.driver)
            .map_or_else(|| dialog.driver.to_string(), |driver| driver.info().name);
        let name = self.name(dialog.connection);
        let title = match dialog.kind {
            TaskKind::Backup => format!("Backup of {name}"),
            TaskKind::Restore => format!("Restore into {name}"),
        };
        let shell = Dialog::new("task-dialog", true)
            .title(title)
            .description(whereabouts(&driver_name, &profile))
            .width(760.0)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.close_task();
                }
                cx.notify();
            });
        let cancel = Button::new("task-cancel", "Cancel")
            .variant(Variant::Ghost)
            .on_click(|shell: &mut Self, _, cx| {
                shell.close_task();
                cx.notify();
            })
            .render(cx);
        if !self.settings.trusted_tools.contains(dialog.driver.as_str()) {
            let driver = dialog.driver.clone();
            let allow = Button::new("task-allow", "Allow")
                .icon(icon("check"))
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.settings.trusted_tools.insert(driver.to_string());
                    shell.save_settings();
                    cx.notify();
                })
                .render(cx);
            return shell
                .child(self.task_consent(cx, &dialog.driver, &driver_name))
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
                            .child(text(format!(
                                "Asking the {driver_name} provider what it offers…"
                            )))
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
                        shell.ask_offer(driver.clone());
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
                format!("No {}", dialog.kind.label().to_lowercase()),
            )
            .description(format!(
                "The {driver_name} provider does not offer it. Updating the provider may add it."
            ))
            .render(cx);
            return shell.child(notice).footer(cancel).render(cx);
        };

        let pages = pages(dialog.kind, task.objects);
        let shown = pages.iter().position(|(page, _)| *page == dialog.page);
        let picker = SegmentedControl::new("task-page", shown.unwrap_or(0))
            .items(pages.iter().map(|(_, label)| *label))
            .on_change(move |shell: &mut Self, index, cx| {
                if let (Some(dialog), Some((page, _))) = (&mut shell.task_dialog, pages.get(index))
                {
                    dialog.page = *page;
                }
                cx.notify();
            })
            .render(cx);
        let page = match dialog.page {
            // Its list scrolls by itself.
            Page::Objects => self.task_objects(cx, dialog),
            Page::Settings => scroll("task-settings")
                .size_full()
                .child(self.task_settings(cx, dialog, task)),
            Page::Files => scroll("task-files")
                .size_full()
                .child(self.task_files(cx, dialog, task, &profile)),
        };
        let command = self.task_command(cx, dialog, task, &profile);
        let reset = Button::new("task-reset", "Reset settings")
            .variant(Variant::Ghost)
            .on_click(|shell: &mut Self, _, cx| {
                shell.reset_task_settings();
                cx.notify();
            })
            .render(cx);
        let reset = self.tip(
            cx,
            "task-reset-tip",
            "Back to the provider's defaults",
            reset,
        );
        let (label, glyph, look) = match dialog.kind {
            TaskKind::Backup => ("Back up", "archive", Variant::Default),
            TaskKind::Restore => ("Restore", "archive-restore", Variant::Destructive),
        };
        let start = Button::new("task-start", label)
            .variant(look)
            .icon(icon(glyph))
            .disabled(!self.task_ready())
            .on_click(|shell: &mut Self, _, cx| {
                shell.task_start_clicked();
                cx.notify();
            })
            .render(cx);
        shell
            .child(div().child(picker))
            .child(div().h(PAGE).flex_col().flex_shrink_0().child(page))
            .child(command)
            .footer_start(reset)
            .footer(div().gap(8.0).child(cancel).child(start))
            .render(cx)
    }

    /// Back to what the provider starts with.
    fn reset_task_settings(&mut self) {
        let Some(dialog) = &mut self.task_dialog else {
            return;
        };
        if let Some(Ok(offer)) = self.offers.get(&dialog.driver)
            && let Some(task) = offer.tasks.iter().find(|task| task.kind == dialog.kind)
        {
            dialog.settings = task.defaults();
        }
    }

    /// Asks once per driver before it may run programs outside its sandbox.
    fn task_consent(
        &self,
        cx: &mut RenderCx<'_, Self>,
        driver: &DriverId,
        driver_name: &str,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let offer = self
            .offers
            .get(driver)
            .and_then(|offer| offer.as_ref().ok());
        let plain = |body: String| text(body).text_color(theme.muted_foreground);
        let mut body = div().flex_col().gap(12.0).child(
            Callout::<Self>::new(CalloutKind::Warning, "Allow programs on this computer?")
                .icon("shield-alert")
                .description(consent_programs(driver_name, offer))
                .render(cx),
        );
        body = body.child(plain(CONSENT_LIMITS.to_owned()));
        let Some(offer) = offer else {
            return body;
        };
        body = body.children(consent_download(offer).map(plain));
        let open = self.task_ui.vocabulary;
        let toggle = Button::new("task-vocabulary", "Everything it may run")
            .variant(Variant::Ghost)
            .size(super::ComponentSize::Sm)
            .icon(icon(if open {
                "chevron-down"
            } else {
                "chevron-right"
            }))
            .on_click(|shell: &mut Self, _, cx| {
                shell.task_ui.vocabulary = !shell.task_ui.vocabulary;
                cx.notify();
            })
            .render(cx);
        body = body.child(div().child(toggle));
        if open {
            let lines: Vec<String> = offer
                .tasks
                .iter()
                .map(|task| {
                    format!(
                        "{}: {}\n{}",
                        task.kind.label(),
                        task.programs.join(", "),
                        task.vocabulary().join("  ")
                    )
                })
                .collect();
            body = body.child(code_block(
                cx,
                "task-vocabulary-text",
                &lines.join("\n\n"),
                160.0,
            ));
        }
        body
    }

    /// The exact command, or why there is none.
    fn task_command(
        &self,
        cx: &mut RenderCx<'_, Self>,
        dialog: &TaskDialog,
        task: &Task,
        profile: &ConnectionProfile,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        match &dialog.preview {
            Some(Ok((program, command))) => {
                let shown = violet_app::tasks::display(program, command);
                let copied = shown.clone();
                let copy = self.act(
                    cx,
                    ("task-copy-command", "copy", "Copy"),
                    false,
                    move |shell, cx| shell.copy_text(&copied, cx),
                );
                div()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(4.0)
                    .child(
                        div()
                            .items_center()
                            .justify_between()
                            .child(text("Command").font_weight(600))
                            .child(copy),
                    )
                    .child(code_block(cx, "task-command", &shown, 72.0))
            }
            Some(Err(error)) => Callout::<Self>::new(CalloutKind::Error, error.clone()).render(cx),
            None => {
                let path = dialog.path(task, profile).is_some();
                text(no_command(dialog.kind, path)).text_color(theme.muted_foreground)
            }
        }
    }
}
