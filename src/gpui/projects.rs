//! Workspaces: sets of connections, open editors and scripts, one open at a
//! time (the code calls them projects); and their encrypted backups.

use std::path::PathBuf;
use std::sync::Arc;

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, Component, ConfirmDialog, Dialog, DialogSize, DropdownMenu,
    Input, MenuItem, PasswordInput, PasswordState, Variant,
};
use higanbana_gpui::prelude::*;
use violet_app::ProfileService;
use violet_backup::{Bundle, EXTENSION, workspace};
use violet_core::Secret;
use violet_storage::{JsonFile, JsonProfileRepository, ScriptStore};

use super::{Shell, answer_picker, error_toast, session};
use crate::settings::Project;
use crate::ui::backup_flow::{self, Outcome};
use crate::ui::state::Explorer;

/// The dialogs over workspaces, always there.
#[derive(Default)]
pub struct ProjectsUi {
    pub menu: higanbana_gpui::components::MenuState,
    /// Asks a workspace's name: a new one, or the one with this id.
    pub ask: Option<Option<String>>,
    pub name: TextInputState,
    /// The workspace waiting for the user to confirm its deletion.
    pub delete: Option<String>,
    pub backup: Option<Backup>,
    /// Stands in for the fields of a backup dialog that is gone.
    spare: PasswordState,
}

/// A backup being set up, or running.
#[derive(Default)]
pub struct Backup {
    /// The file to import; `None` to export.
    pub import: Option<PathBuf>,
    pub password: PasswordState,
    pub confirm: PasswordState,
    error: Option<String>,
    pub running: bool,
}

impl Drop for Backup {
    fn drop(&mut self) {
        self.password.clear();
        self.confirm.clear();
    }
}

impl Backup {
    fn problem(&self) -> Option<&'static str> {
        backup_flow::password_problem(
            self.import.is_none(),
            self.password.text(),
            self.confirm.text(),
        )
    }
}

impl Shell {
    pub(super) const fn project_dialog_open(&self) -> bool {
        self.projects.ask.is_some()
            || self.projects.delete.is_some()
            || self.projects.backup.is_some()
    }

    /// Why the open workspace cannot be left now, if it cannot: closing it
    /// would lose work or cut something short.
    fn busy(&self) -> Option<&'static str> {
        if self.tabs.iter().any(|tab| tab.running.is_some())
            || !self.applying.is_empty()
            || !self.changes.is_empty()
            || !self.key_requests.is_empty()
            || !self.exports.is_empty()
            || self.writing > 0
        {
            Some("A query is running.")
        } else if self.tabs.iter().any(|tab| tab.reading.has_changes()) {
            Some("A grid has changes not saved.")
        } else if self.tabs.iter().any(super::Tab::unsaved) {
            Some("A script has changes not saved.")
        } else if self.runs.iter().any(super::tasks::TaskRun::running) {
            Some("A backup or restore is running.")
        } else if self.explorer.transactions.values().any(|tx| tx.open) {
            Some("A transaction is open.")
        } else {
            None
        }
    }

    /// Closes the open workspace, its sessions and editors, and opens
    /// workspace `id` (`None` for the default one). Returns whether it did.
    pub(super) fn switch_project(&mut self, id: Option<String>) -> bool {
        if id.as_deref() == self.settings.project() {
            return true;
        }
        if let Some(reason) = self.busy() {
            self.toasts
                .push(error_toast("Cannot switch workspaces yet", reason));
            return false;
        }
        // Editors that cannot be kept would be lost: stay on them.
        if !self.keep_session(false) {
            return false;
        }
        let sessions: Vec<_> = self
            .explorer
            .links
            .keys()
            .chain(self.explorer.opened.keys())
            .chain(self.services.profiles.all().iter().map(|p| &p.id))
            .copied()
            .collect();
        for session in sessions {
            if self.services.backend.is_connected(session) {
                self.services.backend.disconnect(session);
            }
        }
        self.explorer = Explorer {
            schema_filters: std::mem::take(&mut self.explorer.schema_filters),
            database_filters: std::mem::take(&mut self.explorer.database_filters),
            languages: std::mem::take(&mut self.explorer.languages),
            ..Explorer::default()
        };
        for tab in std::mem::take(&mut self.tabs) {
            self.doc_tabs.close(tab.id);
        }
        self.active = 0;
        self.requests.clear();
        self.queued.clear();
        self.explains.clear();
        self.index_requests.clear();
        self.folder_requests.clear();
        self.definitions.clear();
        self.ping_requests.clear();
        self.ending.clear();
        self.reference = None;
        self.password_prompt = None;
        self.confirm_delete = None;
        self.health = None;
        self.table_stats = None;
        self.tree_state = higanbana_gpui::components::TreeState::new();
        self.tree_filter.clear();

        let paths = self.services.dirs.project(id.as_deref());
        let repository = Arc::new(JsonProfileRepository::new(&paths.profiles_file));
        let (profiles, error) = ProfileService::load(repository, self.services.profiles.secrets());
        self.services.profiles = profiles;
        if let Some(error) = error {
            self.toasts.push(error_toast(
                "Saved connections could not be read",
                error.to_string(),
            ));
        }
        self.services.session = JsonFile::new(paths.session_file);
        self.services.scripts = ScriptStore::new(paths.scripts_dir);
        // A write under way finds the new session unchanged.
        let waiting = self.session.waiting;
        self.session = session::SessionWatch::default();
        self.session.waiting = waiting;
        self.settings.active_project = id;
        self.save_settings();
        self.selected = self.services.profiles.all().first().map(|p| p.id);
        self.restore_session();
        self.reload_scripts();
        self.rebuild_tree();
        true
    }

    /// Adds a workspace or renames one, as the prompt asks.
    pub(super) fn submit_project(&mut self) {
        let name = self.projects.name.text().trim().to_owned();
        let Some(ask) = self.projects.ask.clone().filter(|_| !name.is_empty()) else {
            return;
        };
        self.projects.ask = None;
        match ask {
            Some(id) => {
                for project in self.settings.projects.iter_mut().filter(|p| p.id == id) {
                    project.name.clone_from(&name);
                }
                self.save_settings();
            }
            None => {
                let id = uuid::Uuid::new_v4().simple().to_string();
                self.settings.projects.push(Project {
                    id: id.clone(),
                    name,
                });
                self.save_settings();
                self.switch_project(Some(id));
            }
        }
    }

    /// Deletes a workspace that is not open, with its connections'
    /// passwords and its files.
    pub(super) fn delete_project(&mut self, id: &str) {
        let known = self.settings.projects.iter().any(|p| p.id == id);
        if !known || self.settings.project() == Some(id) {
            return;
        }
        let paths = self.services.dirs.project(Some(id));
        let repository = Arc::new(JsonProfileRepository::new(&paths.profiles_file));
        let (mut profiles, _) = ProfileService::load(repository, self.services.profiles.secrets());
        let ids: Vec<_> = profiles.all().iter().map(|profile| profile.id).collect();
        for connection in ids {
            if let Err(error) = profiles.remove(connection) {
                log::warn!("workspace {id}: {error}");
            }
        }
        for file in [
            &paths.profiles_file,
            &paths.session_file,
            &paths.scripts_dir,
        ] {
            if let Some(folder) = file.parent()
                && let Err(error) = std::fs::remove_dir_all(folder)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                log::warn!("workspace {id}: {error}");
            }
        }
        self.settings.projects.retain(|project| project.id != id);
        self.save_settings();
    }

    // ---- backups ------------------------------------------------------

    fn pick_import(&mut self, cx: &mut EventCx) {
        let picked = rfd::AsyncFileDialog::new()
            .set_title("Import workspace backup")
            .add_filter("Violet backup", &[EXTENSION])
            .pick_file();
        let reply = cx.responder(|shell: &mut Self, path: Option<PathBuf>, cx| {
            if path.is_some() {
                let mut backup = Backup::default();
                backup.import = path;
                shell.projects.backup = Some(backup);
            }
            cx.notify();
        });
        answer_picker(picked, reply);
    }

    /// Starts the backup the dialog describes; an export asks where first.
    fn run_backup(&mut self, cx: &mut EventCx) {
        let Some(backup) = &self.projects.backup else {
            return;
        };
        if backup.running || backup.problem().is_some() {
            return;
        }
        if let Some(path) = backup.import.clone() {
            let password = Secret::new(backup.password.text().to_owned());
            self.work(cx, move || backup_flow::open_file(&path, &password));
            return;
        }
        let picked = rfd::AsyncFileDialog::new()
            .set_title("Export workspace")
            .set_file_name(format!("{}.{EXTENSION}", self.settings.project_name()))
            .add_filter("Violet backup", &[EXTENSION])
            .save_file();
        let reply = cx.responder(|shell: &mut Self, path: Option<PathBuf>, cx| {
            if let Some(path) = path {
                shell.export_project(path, cx);
            }
            cx.notify();
        });
        answer_picker(picked, reply);
    }

    pub(super) fn export_project(&mut self, path: PathBuf, cx: &mut EventCx) {
        let Some(backup) = self
            .projects
            .backup
            .as_ref()
            .filter(|backup| !backup.running && backup.problem().is_none())
        else {
            return;
        };
        let password = Secret::new(backup.password.text().to_owned());
        let saved = self.services.profiles.saved();
        let secrets = self.services.profiles.secrets();
        let scripts = self.services.scripts.root().to_path_buf();
        self.work(cx, move || {
            backup_flow::export_to(path, &saved, &*secrets, &scripts, &password)
        });
    }

    /// Deriving the key takes a moment: `work` runs on a thread of its own.
    fn work(&mut self, cx: &mut EventCx, work: impl FnOnce() -> Outcome + Send + 'static) {
        if let Some(backup) = &mut self.projects.backup {
            backup.running = true;
            backup.error = None;
        }
        let reply = cx.responder(|shell: &mut Self, outcome: Outcome, cx| {
            shell.backup_done(outcome);
            cx.notify();
        });
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
            reply.send(
                outcome.unwrap_or_else(|_| {
                    Outcome::Failed("The backup stopped unexpectedly".to_owned())
                }),
            );
        });
    }

    pub(super) fn backup_done(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Exported(path) => {
                self.projects.backup = None;
                let name = path
                    .file_name()
                    .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
                self.toasts
                    .push_success(format!("Workspace exported to {name}"));
            }
            Outcome::Opened(bundle) => {
                self.projects.backup = None;
                self.apply_backup(&bundle);
            }
            Outcome::Failed(error) => {
                if let Some(backup) = &mut self.projects.backup {
                    backup.running = false;
                    backup.password.clear();
                    backup.confirm.clear();
                    backup.error = Some(error);
                }
            }
        }
    }

    /// Writes an opened backup into the open workspace.
    fn apply_backup(&mut self, bundle: &Bundle) {
        let files = match workspace::restore_files(self.services.scripts.root(), &bundle.files) {
            Ok(files) => files,
            Err(error) => {
                self.toasts.push(error_toast(
                    "The backup's scripts could not be restored",
                    error.to_string(),
                ));
                return;
            }
        };
        let imported = self
            .services
            .profiles
            .import(&bundle.profiles, &bundle.passwords);
        self.reload_scripts();
        self.rebuild_tree();
        let connections = match imported {
            Ok(connections) => connections,
            Err(error) => {
                self.toasts.push(error_toast(
                    "The backup's connections could not be saved",
                    error.message,
                ));
                return;
            }
        };
        self.toasts.push_success(format!(
            "Imported {connections} connection{} and {files} file{}",
            if connections == 1 { "" } else { "s" },
            if files == 1 { "" } else { "s" },
        ));
    }

    // ---- view ---------------------------------------------------------

    /// The open workspace, and a menu to open, add, rename or delete one.
    pub(super) fn project_menu(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let active = self.settings.project();
        let projects = &self.settings.projects;
        let all = std::iter::once((None, "Default".to_owned())).chain(
            projects
                .iter()
                .map(|project| (Some(project.id.clone()), project.name.clone())),
        );
        let mut items: Vec<MenuItem<Self>> = all
            .map(|(id, name)| {
                let here = id.as_deref() == active;
                MenuItem::action(name, move |shell: &mut Self, _| {
                    shell.switch_project(id.clone());
                })
                .icon(if here { "check" } else { "folder" })
            })
            .collect();
        items.push(MenuItem::separator());
        items.push(
            MenuItem::action("New workspace…", |shell: &mut Self, _| {
                shell.projects.name = TextInputState::default();
                shell.projects.ask = Some(None);
            })
            .icon("plus"),
        );
        if let Some(id) = active {
            let (id, name) = (id.to_owned(), self.settings.project_name().to_owned());
            items.push(
                MenuItem::action("Rename…", move |shell: &mut Self, _| {
                    shell.projects.name = TextInputState::with_text(name.clone());
                    shell.projects.name.select_all();
                    shell.projects.ask = Some(Some(id.clone()));
                })
                .icon("pencil"),
            );
        }
        items.push(MenuItem::separator());
        items.push(
            MenuItem::action("Export workspace…", |shell: &mut Self, _| {
                shell.projects.backup = Some(Backup::default());
            })
            .icon("archive"),
        );
        items.push(
            MenuItem::action("Import backup…", |shell: &mut Self, cx| {
                shell.pick_import(cx);
            })
            .icon("archive-restore"),
        );
        items.push(
            MenuItem::action("Master password…", |shell: &mut Self, _| {
                shell.open_vault();
            })
            .icon("lock"),
        );
        // The default workspace and the open one stay.
        let others: Vec<_> = projects
            .iter()
            .filter(|project| Some(project.id.as_str()) != active)
            .map(|project| {
                let id = project.id.clone();
                MenuItem::action(
                    format!("{}…", project.name),
                    move |shell: &mut Self, _| {
                        shell.projects.delete = Some(id.clone());
                    },
                )
                .icon("trash-2")
            })
            .collect();
        if !others.is_empty() {
            items.push(MenuItem::submenu("Delete", others));
        }
        let trigger = div()
            .h(26.0)
            .px(6.0)
            .gap(4.0)
            .items_center()
            .child(
                text(self.settings.project_name().to_owned())
                    .font_weight(500)
                    .whitespace_nowrap(),
            )
            .child(icon("chevron-down").size(12.0));
        let menu = DropdownMenu::new(
            "project-menu",
            &self.projects.menu,
            |shell: &mut Self| &mut shell.projects.menu,
            trigger,
        )
        .items(items)
        .render(cx);
        self.tip(
            cx,
            "project-tip",
            "Workspace: its own connections, editors and scripts",
            menu,
        )
    }

    pub(super) fn project_dialogs(&self, cx: &mut RenderCx<'_, Self>) -> Vec<Element<Self>> {
        vec![
            self.project_name_dialog(cx),
            self.project_delete_dialog(cx),
            self.backup_dialog(cx),
        ]
    }

    fn project_name_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let ui = &self.projects;
        let dialog = Dialog::new("project-name", ui.ask.is_some())
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.projects.ask = None;
                }
                cx.notify();
            });
        let (title, verb) = match &ui.ask {
            None => return dialog.render(cx),
            Some(None) => ("New workspace", "Create"),
            Some(Some(_)) => ("Rename workspace", "Rename"),
        };
        let field = Input::new("project-text", &ui.name, |shell: &mut Self| {
            &mut shell.projects.name
        })
        .placeholder("Name")
        .on_change(|_: &mut Self, _, cx| cx.notify())
        .on_submit(|shell: &mut Self, _, cx| {
            shell.submit_project();
            cx.notify();
        })
        .render(cx);
        dialog
            .initial_focus("project-text")
            .title(title)
            .description("A workspace has its own connections, editors and scripts.")
            .child(field)
            .cancel(
                Button::new("project-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.projects.ask = None;
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("project-submit", verb)
                    .disabled(ui.name.text().trim().is_empty())
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.submit_project();
                        cx.notify();
                    }),
            )
            .render(cx)
    }

    fn project_delete_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let Some(id) = &self.projects.delete else {
            return ConfirmDialog::new("project-delete", false).render(cx);
        };
        let name = self
            .settings
            .projects
            .iter()
            .find(|project| project.id == *id)
            .map_or("", |project| project.name.as_str());
        ConfirmDialog::new("project-delete", true)
            .title("Delete workspace?")
            .text(format!(
                "\u{201C}{name}\u{201D}, its connections, their saved passwords and its scripts will be removed. The databases themselves are not touched."
            ))
            .labels("Delete", "Cancel")
            .destructive(true)
            .on_confirm(|shell: &mut Self, _, cx| {
                if let Some(id) = shell.projects.delete.take() {
                    shell.delete_project(&id);
                }
                cx.notify();
            })
            .on_cancel(|shell: &mut Self, _, cx| {
                shell.projects.delete = None;
                cx.notify();
            })
            .render(cx)
    }

    fn backup_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("backup-dialog", self.projects.backup.is_some())
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                // The work cannot be stopped halfway: the dialog stays.
                let running = shell.projects.backup.as_ref().is_some_and(|b| b.running);
                if !open && !running {
                    shell.projects.backup = None;
                }
                cx.notify();
            });
        let Some(backup) = &self.projects.backup else {
            return dialog.render(cx);
        };
        let (title, body, verb) = match &backup.import {
            None => (
                "Export workspace",
                "Its connections, their saved passwords and its scripts go into one encrypted file. Anyone with the file and this password can read them: keep the password apart from the file.".to_owned(),
                "Export",
            ),
            Some(path) => (
                "Import workspace backup",
                format!(
                    "Connections and scripts from {} are added to this workspace; the ones it shares with it are replaced.",
                    path.file_name()
                        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
                ),
                "Import",
            ),
        };
        let password =
            PasswordInput::new("backup-password", &backup.password, |shell: &mut Self| {
                let ui = &mut shell.projects;
                ui.backup
                    .as_mut()
                    .map_or(&mut ui.spare, |b| &mut b.password)
            })
            .placeholder("Password")
            .disabled(backup.running)
            .on_change(|_: &mut Self, _, cx| cx.notify())
            .on_submit(|shell: &mut Self, _, cx| {
                shell.run_backup(cx);
                cx.notify();
            })
            .render(cx);
        let mut fields = div().flex_col().gap(10.0).child(password);
        if backup.import.is_none() {
            fields = fields.child(
                PasswordInput::new("backup-confirm", &backup.confirm, |shell: &mut Self| {
                    let ui = &mut shell.projects;
                    ui.backup.as_mut().map_or(&mut ui.spare, |b| &mut b.confirm)
                })
                .placeholder("Repeat the password")
                .disabled(backup.running)
                .on_change(|_: &mut Self, _, cx| cx.notify())
                .on_submit(|shell: &mut Self, _, cx| {
                    shell.run_backup(cx);
                    cx.notify();
                })
                .render(cx),
            );
        }
        let problem = backup.problem();
        if let Some(error) = &backup.error {
            fields =
                fields.child(Callout::<Self>::new(CalloutKind::Error, error.clone()).render(cx));
        } else if let Some(problem) = problem.filter(|_| !backup.password.is_empty()) {
            fields = fields.child(text(problem).text_color(cx.theme().muted_foreground));
        }
        dialog
            .initial_focus("backup-password")
            .title(title)
            .description(body)
            .child(fields)
            .cancel(
                Button::new("backup-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .disabled(backup.running)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.projects.backup = None;
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("backup-run", if backup.running { "Working…" } else { verb })
                    .icon(icon("lock"))
                    .disabled(backup.running || problem.is_some())
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.run_backup(cx);
                        cx.notify();
                    }),
            )
            .render(cx)
    }
}
