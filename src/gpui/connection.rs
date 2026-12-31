//! The dialog that creates and edits connections, the delete confirmation
//! and the password prompt.

use std::path::PathBuf;

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, Checkbox, ColorSwatches, ComboItem, Combobox, ComboboxState,
    Component, ConfirmDialog, Dialog, DialogSize, Field, FileField, Form, FormState, Input,
    NumberInput, NumberState, PasswordInput, PasswordState, SegmentedControl, Variant,
};
use higanbana_gpui::prelude::*;
use violet_app::RequestId;
use violet_core::ports::SavedSecret;
use violet_core::uri::ParsedUri;
use violet_core::{
    ConnectionId, ConnectionProfile, DriverInfo, Language, Login, Secret, ServerInfo, SslMode,
    is_loopback,
};

use super::{Link, Shell, answer_picker, error_toast};

/// File extensions SQLite databases go by.
const DATABASE_FILES: [&str; 5] = ["db", "sqlite", "sqlite3", "db3", "s3db"];

/// Colour tags offered in the form.
const TAGS: [[u8; 3]; 7] = [
    [0x8B, 0x5C, 0xF6],
    [0x3B, 0x82, 0xF6],
    [0x10, 0xB9, 0x81],
    [0xF5, 0x9E, 0x0B],
    [0xEF, 0x44, 0x44],
    [0xEC, 0x48, 0x99],
    [0x64, 0x74, 0x8B],
];

/// How the last connection test went.
#[derive(Debug, Default)]
pub enum TestState {
    #[default]
    Idle,
    Running(RequestId),
    Passed(ServerInfo),
    Failed(String),
}

/// The field a validation message belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spot {
    Host,
    Port,
    User,
    Other,
}

/// The connection form. Always present in the shell; `open` says whether
/// its dialog shows.
pub struct ConnectionDialog {
    pub open: bool,
    editing: bool,
    profile: ConnectionProfile,
    /// The drivers on offer, as of when the dialog opened.
    drivers: Vec<DriverInfo>,
    form: FormState,
    name: TextInputState,
    host: TextInputState,
    port: NumberState,
    database: TextInputState,
    user: TextInputState,
    password: PasswordState,
    /// The profile already has a password in the keychain.
    has_saved_password: bool,
    /// A connection string being pasted.
    uri: TextInputState,
    folders: Vec<String>,
    folder: ComboboxState,
    pub test: TestState,
    error: Option<(Spot, String)>,
}

impl Default for ConnectionDialog {
    fn default() -> Self {
        Self {
            open: false,
            editing: false,
            profile: ConnectionProfile::new(violet_core::DriverId::new(""), 0),
            drivers: Vec::new(),
            form: FormState::new(),
            name: TextInputState::default(),
            host: TextInputState::default(),
            port: NumberState::new(0.0),
            database: TextInputState::default(),
            user: TextInputState::default(),
            password: PasswordState::new(),
            has_saved_password: false,
            uri: TextInputState::default(),
            folders: Vec::new(),
            folder: ComboboxState::new(),
            test: TestState::Idle,
            error: None,
        }
    }
}

impl ConnectionDialog {
    fn with(
        profile: ConnectionProfile,
        editing: bool,
        has_saved_password: bool,
        drivers: Vec<DriverInfo>,
        folders: Vec<String>,
    ) -> Self {
        let mut dialog = Self::default();
        dialog.open = true;
        dialog.editing = editing;
        dialog.name = TextInputState::with_text(profile.name.clone());
        dialog.host = TextInputState::with_text(profile.host.clone());
        dialog.port = NumberState::new(f64::from(profile.port));
        dialog.database = TextInputState::with_text(profile.database.clone());
        dialog.user = TextInputState::with_text(profile.username.clone());
        dialog.has_saved_password = has_saved_password;
        dialog.folders = folders;
        dialog.drivers = drivers;
        dialog.profile = profile;
        dialog
    }

    /// The drivers on offer changed while the form is open.
    pub fn set_drivers(&mut self, drivers: Vec<DriverInfo>) {
        if drivers
            .iter()
            .any(|driver| driver.id == self.profile.driver)
        {
            self.drivers = drivers;
        }
    }

    fn driver(&self) -> Option<&DriverInfo> {
        self.drivers.iter().find(|d| d.id == self.profile.driver)
    }

    /// A database file rather than a server: a path, no host, user or
    /// password.
    fn file_based(&self) -> bool {
        self.driver()
            .map_or_else(|| self.profile.is_file(), |d| d.default_port == 0)
    }

    fn user_login(&self) -> Login {
        self.driver().map_or(Login::Required, |d| d.user)
    }

    fn password_login(&self) -> Login {
        self.driver().map_or(Login::Optional, |d| d.password)
    }

    /// Picks another driver, moving fields still at the old one's defaults
    /// to the new one's.
    fn switch_driver(&mut self, to: &DriverInfo) {
        let from = self.driver().cloned();
        let untouched =
            |value: &str, default: Option<&str>| value.trim().is_empty() || Some(value) == default;
        self.profile.driver = to.id.clone();
        if untouched(
            &self.port.value().to_string(),
            from.as_ref().map(|f| f.default_port.to_string()).as_deref(),
        ) {
            self.port.set_value(f64::from(to.default_port));
        }
        if untouched(
            self.database.text(),
            from.as_ref().map(|f| f.default_database.as_str()),
        ) {
            self.database.set_text(to.default_database.clone());
        }
        if untouched(
            self.user.text(),
            from.as_ref().map(|f| f.default_user.as_str()),
        ) {
            self.user.set_text(to.default_user.clone());
        }
        // Between a server and a database file, the host means something
        // else: a host name, or the file's path.
        let was_file = from.as_ref().is_some_and(|f| f.default_port == 0);
        let is_file = to.default_port == 0;
        if is_file && !was_file {
            self.port.set_value(0.0);
            self.host.set_text("");
        } else if was_file && !is_file {
            self.host.set_text("localhost");
        }
        self.profile.port = to.default_port;
    }

    /// Fills the form from a connection string, for `driver`.
    fn apply_uri(&mut self, parsed: ParsedUri, driver: &DriverInfo) {
        self.host.set_text(parsed.host);
        self.port
            .set_value(f64::from(parsed.port.unwrap_or(driver.default_port)));
        self.database.set_text(if parsed.database.is_empty() {
            driver.default_database.clone()
        } else {
            parsed.database
        });
        self.user.set_text(parsed.username);
        if let Some(ssl) = parsed.ssl {
            self.profile.ssl = ssl;
        }
        if let Some(password) = parsed.password {
            self.password.input.set_text(password);
        }
        if self.name.text().trim().is_empty() {
            self.name
                .set_text(format!("{} · {}", driver.name, self.host.text()));
        }
        self.uri.clear();
        self.error = None;
    }

    /// The password typed, if any. Empty means "keep the saved one".
    fn typed_password(&self) -> Option<Secret> {
        (!self.password.is_empty()).then(|| Secret::new(self.password.text().to_owned()))
    }

    /// Checks the form and returns the profile it describes.
    fn finish(&mut self) -> Option<ConnectionProfile> {
        let mut profile = self.profile.clone();
        self.name.text().trim().clone_into(&mut profile.name);
        self.host.text().trim().clone_into(&mut profile.host);
        self.user.text().trim().clone_into(&mut profile.username);
        self.database
            .text()
            .trim()
            .clone_into(&mut profile.database);
        profile.port = if self.file_based() {
            0
        } else {
            self.port.value() as u16
        };
        if profile.is_file() {
            // Nothing to keep in the keychain for a file.
            profile.save_password = false;
        }
        if let Err(message) = profile.validate(self.user_login()) {
            let spot = if message.starts_with("Host") || message.starts_with("Database file") {
                Spot::Host
            } else if message.starts_with("Port") {
                Spot::Port
            } else if message.starts_with("User") {
                Spot::User
            } else {
                Spot::Other
            };
            self.error = Some((spot, message));
            return None;
        }
        self.error = None;
        Some(profile)
    }

    fn spot_error(&self, spot: Spot) -> Option<String> {
        self.error
            .as_ref()
            .filter(|(at, _)| *at == spot)
            .map(|(_, message)| message.clone())
    }
}

impl Drop for ConnectionDialog {
    fn drop(&mut self) {
        self.password.clear();
        self.uri.clear();
    }
}

/// Asks for a password the profile does not keep.
pub struct PasswordPrompt {
    id: ConnectionId,
    name: String,
    password: PasswordState,
    /// Why the saved password was not used, when there is one.
    reason: Option<String>,
}

impl Shell {
    /// Opens the form on the first driver on offer.
    pub(super) fn new_connection(&mut self) {
        let drivers = self.drivers();
        let Some(driver) = drivers.first().cloned() else {
            // Nothing installed and no catalogue yet: opens once it arrives.
            self.providers.awaiting_new_connection = true;
            self.load_providers();
            return;
        };
        let mut profile = ConnectionProfile::new(driver.id.clone(), driver.default_port);
        profile.database.clone_from(&driver.default_database);
        profile.username.clone_from(&driver.default_user);
        let folders = self.services.profiles.folders();
        self.connection = ConnectionDialog::with(profile, false, false, drivers, folders);
    }

    /// Opens the form on what a connection string says; `false` when no
    /// driver on offer speaks it.
    pub(super) fn connection_from(&mut self, parsed: ParsedUri) -> bool {
        let drivers = self.drivers();
        let Some(driver) = drivers
            .iter()
            .find(|driver| driver.id.as_str() == parsed.driver)
            .cloned()
        else {
            return false;
        };
        let profile = ConnectionProfile::new(driver.id.clone(), driver.default_port);
        let folders = self.services.profiles.folders();
        self.connection = ConnectionDialog::with(profile, false, false, drivers, folders);
        self.connection.apply_uri(parsed, &driver);
        true
    }

    pub(super) fn edit_connection(&mut self, id: ConnectionId) {
        // A session on another database is the saved connection's.
        let id = self
            .explorer
            .opened
            .get(&id)
            .map_or(id, |(parent, _)| *parent);
        let Some(profile) = self.services.profiles.get(id).cloned() else {
            return;
        };
        let saved = profile.save_password
            && matches!(
                self.services
                    .profiles
                    .secrets()
                    .get(id, &profile.secret_target()),
                Ok(SavedSecret::Found(_))
            );
        let drivers = self.drivers();
        let folders = self.services.profiles.folders();
        self.connection = ConnectionDialog::with(profile, true, saved, drivers, folders);
    }

    pub(super) fn duplicate_connection(&mut self, id: ConnectionId) {
        let Some(mut profile) = self.services.profiles.get(id).cloned() else {
            return;
        };
        profile.id = ConnectionId::new();
        profile.name = format!("{} copy", profile.display_name());
        let drivers = self.drivers();
        let folders = self.services.profiles.folders();
        self.connection = ConnectionDialog::with(profile, false, false, drivers, folders);
    }

    /// A connection test came back.
    pub(super) fn test_finished(&mut self, request: RequestId, result: Result<ServerInfo, String>) {
        if matches!(self.connection.test, TestState::Running(r) if r == request) {
            self.connection.test = match result {
                Ok(server) => TestState::Passed(server),
                Err(error) => TestState::Failed(error),
            };
        }
    }

    fn test_connection(&mut self) {
        let Some(profile) = self.connection.finish() else {
            return;
        };
        let password = self.connection.typed_password();
        // A saved profile tested without typing a password uses the keychain's.
        let request = self.services.backend.test(profile, password);
        self.connection.test = TestState::Running(request);
    }

    fn save_connection(&mut self, connect: bool) {
        let Some(profile) = self.connection.finish() else {
            return;
        };
        let password = self.connection.typed_password();
        let id = profile.id;
        let reconnect = matches!(self.link(id), Link::Online { .. } | Link::Connecting);
        match self.services.profiles.upsert(profile, password.as_ref()) {
            Ok(()) => {
                // Its other databases were open on the old settings.
                self.disconnect_opened(id);
                self.connection = ConnectionDialog::default();
                self.selected = Some(id);
                if connect || reconnect {
                    // Settings changed: start over on the new ones.
                    self.explorer.links.remove(&id);
                    self.explorer.forget(id);
                    self.rebuild_tree();
                    let node = self.tree.connection_node(id);
                    self.expand(node);
                    self.connect_with(id, password);
                } else {
                    self.rebuild_tree();
                }
            }
            Err(error) => {
                self.toasts.push(error_toast(
                    "Could not save the connection",
                    error.to_string(),
                ));
            }
        }
    }

    /// Removes a connection once confirmed.
    pub(super) fn delete_connection(&mut self, id: ConnectionId) {
        if self.services.backend.is_connected(id) {
            self.services.backend.disconnect(id);
        }
        match self.services.profiles.remove(id) {
            Ok(()) => {
                self.disconnect_opened(id);
                let mut gone = self.explorer.opened_under(id);
                gone.push(id);
                for gone in &gone {
                    self.explorer.remove(*gone);
                    self.explorer.opened.remove(gone);
                }
                for tab in &mut self.tabs {
                    if tab.connection.is_some_and(|id| gone.contains(&id)) {
                        tab.connection = None;
                    }
                }
                if self.selected.is_some_and(|id| gone.contains(&id)) {
                    self.selected = self.services.profiles.all().first().map(|p| p.id);
                }
                self.rebuild_tree();
            }
            Err(error) => {
                self.toasts.push(error_toast(
                    "Could not delete the connection",
                    error.to_string(),
                ));
            }
        }
    }

    /// Asks for the password of connection `id`, which the server refused.
    pub(super) fn ask_password(&mut self, id: ConnectionId, reason: Option<String>) {
        self.password_prompt = Some(PasswordPrompt {
            id,
            name: self.name(id),
            password: PasswordState::new(),
            reason,
        });
    }

    fn fill_from_uri(&mut self) {
        let dialog = &mut self.connection;
        if dialog.uri.text().trim().is_empty() {
            return;
        }
        let parsed = match violet_core::uri::parse(dialog.uri.text()) {
            Ok(parsed) => parsed,
            Err(message) => {
                dialog.error = Some((Spot::Other, message));
                return;
            }
        };
        let Some(driver) = dialog
            .drivers
            .iter()
            .find(|d| d.id.as_str() == parsed.driver)
            .cloned()
        else {
            dialog.error = Some((
                Spot::Other,
                format!("No {} provider is on offer", parsed.driver),
            ));
            return;
        };
        if driver.id != dialog.profile.driver {
            if dialog.editing {
                let current = dialog
                    .driver()
                    .map_or("another database", |d| d.name.as_str());
                dialog.error = Some((
                    Spot::Other,
                    format!(
                        "That string is for {}; this connection is {current}",
                        driver.name
                    ),
                ));
                return;
            }
            dialog.switch_driver(&driver);
        }
        dialog.apply_uri(parsed, &driver);
    }

    fn pick_database_file(&mut self, create: bool, cx: &mut EventCx) {
        let host = self.connection.host.text().trim().to_owned();
        let start = std::path::Path::new(&host)
            .parent()
            .filter(|folder| folder.is_dir())
            .map(std::path::Path::to_path_buf);
        let mut picker = rfd::AsyncFileDialog::new()
            .add_filter("SQLite database", &DATABASE_FILES)
            .add_filter("All files", &["*"]);
        if let Some(folder) = &start {
            picker = picker.set_directory(folder);
        }
        let reply = cx.responder(|shell: &mut Self, path: Option<PathBuf>, cx| {
            if let Some(path) = path {
                shell
                    .connection
                    .host
                    .set_text(path.to_string_lossy().into_owned());
                cx.notify();
            }
        });
        if create {
            picker = picker
                .set_title("Create a SQLite database")
                .set_file_name("database.db");
            answer_picker(picker.save_file(), reply);
        } else {
            picker = picker.set_title("Open a SQLite database");
            answer_picker(picker.pick_file(), reply);
        }
    }

    // ---- view ---------------------------------------------------------

    /// The dialogs of this file, laid over the window.
    pub(super) fn connection_dialogs(&self, cx: &mut RenderCx<'_, Self>) -> Vec<Element<Self>> {
        vec![
            self.connection_dialog(cx),
            self.delete_dialog(cx),
            self.password_dialog(cx),
        ]
    }

    fn delete_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let id = self.confirm_delete;
        let name = id.map(|id| self.name(id)).unwrap_or_default();
        ConfirmDialog::new("confirm-delete", id.is_some())
            .title("Delete connection?")
            .text(format!(
                "\u{201C}{name}\u{201D} and its saved password will be removed. \
                 The database itself is not touched."
            ))
            .labels("Delete", "Cancel")
            .on_confirm(|shell: &mut Self, _, cx| {
                if let Some(id) = shell.confirm_delete.take() {
                    shell.delete_connection(id);
                }
                cx.notify();
            })
            .on_cancel(|shell: &mut Self, _, cx| {
                shell.confirm_delete = None;
                cx.notify();
            })
            .render(cx)
    }

    fn password_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let prompt = self.password_prompt.as_ref();
        let body = prompt
            .map(|p| match &p.reason {
                Some(reason) => reason.clone(),
                None => format!("Enter the password for {}.", p.name),
            })
            .unwrap_or_default();
        let dialog = Dialog::new("password-prompt", prompt.is_some())
            .title("Password required")
            .description(body)
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.password_prompt = None;
                }
                cx.notify();
            });
        let Some(prompt) = prompt else {
            return dialog.render(cx);
        };
        let input = PasswordInput::new(
            "password-prompt-input",
            &prompt.password,
            |shell: &mut Self| {
                &mut shell
                    .password_prompt
                    .get_or_insert_with(|| PasswordPrompt {
                        id: ConnectionId::new(),
                        name: String::new(),
                        password: PasswordState::new(),
                        reason: None,
                    })
                    .password
            },
        )
        .placeholder("Password")
        .on_submit(|shell: &mut Self, _, cx| {
            shell.submit_password();
            cx.notify();
        })
        .render(cx);
        dialog
            .initial_focus("password-prompt-input")
            .child(input)
            .cancel(
                Button::new("password-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.password_prompt = None;
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("password-connect", "Connect")
                    .icon(icon("plug"))
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.submit_password();
                        cx.notify();
                    }),
            )
            .render(cx)
    }

    fn submit_password(&mut self) {
        let Some(prompt) = self.password_prompt.take() else {
            return;
        };
        let secret = Secret::new(prompt.password.text().to_owned());
        self.connect_with(prompt.id, Some(secret));
    }

    fn connection_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let d = &self.connection;
        let dialog = Dialog::new("connection-dialog", d.open)
            .title(if d.editing {
                "Edit connection"
            } else {
                "New connection"
            })
            .description(
                d.driver()
                    .map_or("Unknown driver", |driver| driver.name.as_str())
                    .to_owned(),
            )
            .size(DialogSize::Lg)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.connection = ConnectionDialog::default();
                }
                cx.notify();
            });
        if !d.open {
            return dialog.render(cx);
        }
        let file_based = d.file_based();
        let user_login = d.user_login();
        let password_login = d.password_login();
        let chosen = d.driver().cloned();
        let offered = self
            .offered(&d.profile.driver)
            .filter(|choice| !choice.installed);

        let mut form = Form::new("connection-form", &d.form, |shell: &mut Self| {
            &mut shell.connection.form
        })
        .on_submit(|shell: &mut Self, cx| {
            shell.save_connection(false);
            cx.notify();
        });

        // Driver choice, when there is more than one.
        if d.drivers.len() > 1 && !d.editing {
            let picked = d.drivers.iter().position(|x| x.id == d.profile.driver);
            let ids: Vec<_> = d.drivers.iter().map(|x| x.id.clone()).collect();
            let picker = d
                .drivers
                .iter()
                .fold(
                    SegmentedControl::new("driver", picked.unwrap_or(usize::MAX)),
                    |picker, x| {
                        picker
                            .icon_item(super::providers::driver_icon(x.id.as_str()), x.name.clone())
                    },
                )
                .full_width()
                .on_change(move |shell: &mut Self, index, cx| {
                    let drivers = &shell.connection.drivers;
                    let picked = ids.get(index);
                    if let Some(driver) = drivers.iter().find(|x| Some(&x.id) == picked).cloned() {
                        shell.connection.switch_driver(&driver);
                    }
                    cx.notify();
                })
                .render(cx);
            form = form.field(Field::new("Database", picker));
        }

        if !file_based {
            let uri = Input::new("conn-uri", &d.uri, |shell: &mut Self| {
                &mut shell.connection.uri
            })
            .placeholder("Paste one, e.g. rediss://user:pass@host:6380/0")
            .on_change(|_: &mut Self, _, cx| cx.notify())
            .on_submit(|shell: &mut Self, _, cx| {
                shell.fill_from_uri();
                cx.stop_propagation();
                cx.notify();
            });
            // From the user on, it may hold a password.
            let uri = if d.uri.text().contains('@') {
                uri.password()
            } else {
                uri
            }
            .render(cx);
            let fill = Button::new("conn-fill", "Fill")
                .variant(Variant::Secondary)
                .icon(icon("link"))
                .on_click(|shell: &mut Self, _, cx| {
                    shell.fill_from_uri();
                    cx.notify();
                })
                .render(cx);
            let row = div()
                .gap(8.0)
                .items_center()
                .child(div().flex_1().child(uri))
                .child(fill);
            form = form.field(Field::new("Connection string", row));
        }

        let name = Input::new("conn-name", &d.name, |shell: &mut Self| {
            &mut shell.connection.name
        })
        .placeholder("Production, Local dev…")
        .render(cx);
        form = form.field(Field::new("Name", name).control_id("conn-name"));

        if file_based {
            let file = FileField::new("conn-file", &d.host, |shell: &mut Self| {
                &mut shell.connection.host
            })
            .placeholder("Path to a .db or .sqlite file")
            .invalid(d.spot_error(Spot::Host).is_some())
            .button_label("Open…")
            .on_browse(|shell: &mut Self, cx| {
                shell.pick_database_file(false, cx);
            })
            .render(cx);
            let create = Button::new("conn-file-new", "New file…")
                .variant(Variant::Outline)
                .icon(icon("plus"))
                .on_click(|shell: &mut Self, _, cx| {
                    shell.pick_database_file(true, cx);
                })
                .render(cx);
            let read_only = d.profile.options.get("read_only").map(String::as_str) == Some("true");
            let read_only = Checkbox::new("conn-read-only", read_only)
                .label("Read only")
                .on_change(|shell: &mut Self, on, cx| {
                    let options = &mut shell.connection.profile.options;
                    if on {
                        options.insert("read_only".to_owned(), "true".to_owned());
                    } else {
                        options.remove("read_only");
                    }
                    cx.notify();
                })
                .render(cx);
            form = form
                .field(
                    Field::new("Database file", file)
                        .control_id("conn-file")
                        .required(true)
                        .error(d.spot_error(Spot::Host)),
                )
                .child(
                    div()
                        .gap(12.0)
                        .items_center()
                        .child(create)
                        .child(read_only),
                );
        } else {
            let host = Input::new("conn-host", &d.host, |shell: &mut Self| {
                &mut shell.connection.host
            })
            .placeholder("localhost")
            .invalid(d.spot_error(Spot::Host).is_some())
            .render(cx);
            let port = NumberInput::new("conn-port", &d.port, |shell: &mut Self| {
                &mut shell.connection.port
            })
            .range(1.0, 65535.0)
            .width(140.0)
            .invalid(d.spot_error(Spot::Port).is_some())
            .render(cx);
            form = form.row([
                Field::new("Host", host)
                    .control_id("conn-host")
                    .required(true)
                    .error(d.spot_error(Spot::Host)),
                Field::new("Port", port)
                    .control_id("conn-port")
                    .width(140.0)
                    .error(d.spot_error(Spot::Port)),
            ]);
            let default_database = chosen
                .as_ref()
                .map(|driver| driver.default_database.clone())
                .filter(|x| !x.is_empty())
                .unwrap_or_else(|| "postgres".to_owned());
            let database_label = match chosen.as_ref().map(|x| x.language) {
                Some(Language::Redis) => "Database (0–15…)",
                _ => "Database",
            };
            let database = Input::new("conn-database", &d.database, |shell: &mut Self| {
                &mut shell.connection.database
            })
            .placeholder(default_database)
            .render(cx);
            // The database and the user share a line.
            let mut login = vec![Field::new(database_label, database).control_id("conn-database")];
            if user_login != Login::None {
                let default_user = chosen
                    .as_ref()
                    .map(|driver| driver.default_user.clone())
                    .filter(|x| !x.is_empty())
                    .unwrap_or_else(|| {
                        if user_login == Login::Required {
                            "postgres".to_owned()
                        } else {
                            "default".to_owned()
                        }
                    });
                let user = Input::new("conn-user", &d.user, |shell: &mut Self| {
                    &mut shell.connection.user
                })
                .placeholder(default_user)
                .invalid(d.spot_error(Spot::User).is_some())
                .render(cx);
                let label = if user_login == Login::Optional {
                    "User (optional)"
                } else {
                    "User"
                };
                login.push(
                    Field::new(label, user)
                        .control_id("conn-user")
                        .required(user_login == Login::Required)
                        .error(d.spot_error(Spot::User)),
                );
            }
            form = form.row(login);
            if password_login != Login::None {
                let password =
                    PasswordInput::new("conn-password", &d.password, |shell: &mut Self| {
                        &mut shell.connection.password
                    })
                    .placeholder("Password")
                    .saved(d.has_saved_password)
                    .remask_on_blur(true)
                    .render(cx);
                let label = if password_login == Login::Optional && user_login != Login::Required {
                    "Password (only if the server asks for one)"
                } else {
                    "Password"
                };
                let keep = Checkbox::new("conn-save-password", d.profile.save_password)
                    .label("Save password in the system keychain")
                    .on_change(|shell: &mut Self, on, cx| {
                        shell.connection.profile.save_password = on;
                        cx.notify();
                    })
                    .render(cx);
                form = form
                    .field(Field::new(label, password).control_id("conn-password"))
                    .child(keep);
            }
        }

        if chosen.as_ref().is_some_and(|x| x.capabilities.databases) {
            let all = Checkbox::new("conn-all-databases", d.profile.show_all_databases)
                .label("Show all databases on the server, not only this one")
                .on_change(|shell: &mut Self, on, cx| {
                    shell.connection.profile.show_all_databases = on;
                    cx.notify();
                })
                .render(cx);
            form = form.child(all);
        }

        let tls = !file_based && chosen.as_ref().is_some_and(|x| x.capabilities.tls);
        if tls {
            let ssl = SegmentedControl::by_value(
                "conn-ssl",
                &d.profile.ssl,
                SslMode::ALL.iter().map(|mode| (*mode, mode.label())),
                |shell: &mut Self, mode, cx| {
                    shell.connection.profile.ssl = mode;
                    cx.notify();
                },
            )
            .render(cx);
            form = form.field(Field::new("SSL", ssl));
        }

        // Colour tag.
        let tag = d
            .profile
            .color
            .map(|[r, g, b]| rgb(u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)));
        let swatches = ColorSwatches::new("conn-color", tag)
            .none()
            .colors(TAGS)
            .on_change(|shell: &mut Self, color, _| {
                shell.connection.profile.color = color.map(|color| {
                    let [r, g, b] = color.to_rgb8();
                    [r, g, b]
                });
            })
            .render(cx);
        form = form.field(Field::new("Color", swatches));

        if !d.folders.is_empty() {
            let folders = std::iter::once((String::new(), "(root)".to_owned()))
                .chain(d.folders.iter().map(|f| (f.clone(), f.clone())))
                .map(|(value, label)| (value, ComboItem::from(label).icon("folder")));
            let folder = Combobox::by_value(
                "conn-folder",
                &d.folder,
                |shell: &mut Self| &mut shell.connection.folder,
                &d.profile.folder,
                folders,
                |shell: &mut Self, folder, cx| {
                    shell.connection.profile.folder = folder;
                    cx.notify();
                },
            )
            .search_placeholder("Find a folder…")
            .render(cx);
            form = form.field(Field::new("Folder", folder));
        }

        // Notices.
        if tls && d.profile.ssl == SslMode::Disable && !is_loopback(d.host.text().trim()) {
            form = form.child(
                Callout::<Self>::new(
                    CalloutKind::Warning,
                    "Without SSL, the password and data cross the network unencrypted.",
                )
                .icon("lock")
                .render(cx),
            );
        }
        if let Some(choice) = offered.as_ref().filter(|choice| !choice.installing) {
            form = form.child(
                Callout::<Self>::new(
                    CalloutKind::Info,
                    format!(
                        "The {} provider ({}) is downloaded the first time you connect. It runs \
                         sandboxed and can only reach the server above.",
                        choice.info.name,
                        crate::ui::providers::format_size(choice.size)
                    ),
                )
                .icon("download")
                .render(cx),
            );
        }
        match &d.test {
            TestState::Idle => {}
            TestState::Running(_) => {
                let doing = match offered.as_ref().filter(|choice| choice.installing) {
                    Some(choice) => format!("Downloading the {} provider…", choice.info.name),
                    None => "Testing connection…".to_owned(),
                };
                form = form.child(Callout::<Self>::new(CalloutKind::Info, doing).render(cx));
            }
            TestState::Passed(server) => {
                form = form.child(
                    Callout::<Self>::new(
                        CalloutKind::Success,
                        format!(
                            "Connected to {} · {} as {}",
                            server.version, server.database, server.user
                        ),
                    )
                    .render(cx),
                );
            }
            TestState::Failed(message) => {
                form = form
                    .child(Callout::<Self>::new(CalloutKind::Error, message.clone()).render(cx));
            }
        }
        if let Some((Spot::Other, message)) = &d.error {
            form = form.child(Callout::<Self>::new(CalloutKind::Error, message.clone()).render(cx));
        }

        let testing = matches!(d.test, TestState::Running(_));
        let test = Button::new("conn-test", "Test")
            .variant(Variant::Secondary)
            .icon(icon("zap"))
            .disabled(testing)
            .on_click(|shell: &mut Self, _, cx| {
                shell.test_connection();
                cx.notify();
            });
        let cancel = Button::new("conn-cancel", "Cancel")
            .variant(Variant::Ghost)
            .on_click(|shell: &mut Self, _, cx| {
                shell.connection = ConnectionDialog::default();
                cx.notify();
            })
            .render(cx);
        let save = Button::new("conn-save", "Save")
            .variant(Variant::Secondary)
            .on_click(|shell: &mut Self, _, cx| {
                shell.save_connection(false);
                cx.notify();
            })
            .render(cx);
        let save_connect = Button::new("conn-save-connect", "Save & connect")
            .icon(icon("plug"))
            .on_click(|shell: &mut Self, _, cx| {
                shell.save_connection(true);
                cx.notify();
            });

        dialog
            .child(form.render(cx))
            .secondary(test)
            .footer(cancel)
            .footer(save)
            .primary(save_connect)
            .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use violet_core::DriverId;

    fn form(port: u16) -> ConnectionDialog {
        let profile = ConnectionProfile::new(DriverId::new("postgres"), port);
        ConnectionDialog::with(profile, false, false, Vec::new(), vec!["Prod".to_owned()])
    }

    #[test]
    fn a_server_without_host_points_at_the_host() {
        let mut dialog = form(5432);
        dialog.host.set_text("  ");
        dialog.user.set_text("app");
        assert!(dialog.finish().is_none());
        assert!(dialog.spot_error(Spot::Host).is_some());
    }

    #[test]
    fn a_valid_server_trims_and_keeps_the_folder() {
        let mut dialog = form(5432);
        dialog.name.set_text(" Prod DB ");
        dialog.user.set_text(" app ");
        dialog.profile.folder = "Prod".into();
        let profile = dialog.finish().expect("valid");
        assert_eq!(profile.name, "Prod DB");
        assert_eq!(profile.username, "app");
        assert_eq!(profile.folder, "Prod");
        assert_eq!(profile.port, 5432);
    }

    #[test]
    fn a_file_needs_a_full_path_and_keeps_no_password() {
        let mut dialog = form(0);
        dialog.host.set_text("data.db");
        assert!(dialog.finish().is_none());
        assert!(dialog.spot_error(Spot::Host).is_some());
        let path = std::env::temp_dir().join("data.db");
        dialog.host.set_text(path.display().to_string());
        let profile = dialog.finish().expect("valid");
        assert!(!profile.save_password);
    }
}
