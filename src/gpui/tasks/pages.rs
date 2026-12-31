//! The dialog's pages: what to back up, the provider's settings, and where
//! the backup goes or comes from with the programs that do it.

use std::path::{Path, PathBuf};

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, CheckState, Checkbox, Component, Field, FileField, Form,
    FormSection, IconButton, Input, NumberInput, PasswordInput, Select, Spinner, VirtualList,
};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use violet_app::tasks::Program;
use violet_core::{
    ConnectionId, ConnectionProfile, DbObject, FieldKind, ObjectKind, ObjectRef, PathKind, Task,
    TaskKind,
};

use super::super::{ComponentSize, Link, Loadable, Shell, Variant, answer_picker};
use super::TaskUi;
use crate::ui::tasks::{
    DEFAULT_NAME, NAME_VARIABLES, PLAIN_SQL, SINGLE_TABLES, TaskDialog, Tools, bytes, can_pick,
    format_label, older_than, sections, summary,
};

/// The height of a row of the objects.
const ROW: f32 = 28.0;

/// A row of the objects: a schema, a relation in it, or what stands for
/// its relations.
enum Row<'a> {
    Schema(&'a str),
    Relation(&'a str, &'a DbObject),
    Note(&'a str),
}

fn notice(
    cx: &mut RenderCx<'_, Shell>,
    kind: CalloutKind,
    body: impl Into<String>,
) -> Element<Shell> {
    Callout::<Shell>::new(kind, body.into()).render(cx)
}

/// Puts what an async picker gives in the input `into` finds.
fn browse(
    cx: &mut EventCx,
    picked: impl Future<Output = Option<rfd::FileHandle>> + Send + 'static,
    into: fn(&mut TaskUi) -> &mut TextInputState,
) {
    let reply = cx.responder(move |shell: &mut Shell, path: Option<PathBuf>, cx| {
        if let Some(path) = path {
            into(&mut shell.task_ui).set_text(path.to_string_lossy().into_owned());
            cx.notify();
        }
    });
    answer_picker(picked, reply);
}

/// Changes one of the open dialog's settings.
fn set(shell: &mut Shell, field: &str, value: String) {
    if let Some(dialog) = &mut shell.task_dialog {
        dialog.settings.insert(field.to_owned(), value);
    }
}

const fn kind_icon(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::View => "eye",
        ObjectKind::MaterializedView => "box",
        ObjectKind::Sequence => "hash",
        _ => "table",
    }
}

impl Shell {
    // ---- objects ------------------------------------------------------

    /// Schemas and relations to include.
    pub(super) fn task_objects(
        &self,
        cx: &mut RenderCx<'_, Self>,
        dialog: &TaskDialog,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let id = dialog.connection;
        let picked = !dialog.objects.is_empty();
        let clear = |key: &'static str, label: &'static str| {
            Button::new(key, label)
                .variant(Variant::Ghost)
                .size(ComponentSize::Sm)
                .on_click(|shell: &mut Self, _, cx| {
                    if let Some(dialog) = &mut shell.task_dialog {
                        dialog.objects.clear();
                    }
                    cx.notify();
                })
        };
        let whole = picked.then(|| clear("task-whole", "Whole database").render(cx));
        let page = div().size_full().flex_col().gap(10.0).child(
            div()
                .h(28.0)
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .child(text(summary(&dialog.objects)).font_weight(500))
                .children(whole),
        );
        let schemas = match (self.link(id), self.explorer.schemas.get(&id)) {
            (Link::Online(_), Some(Loadable::Ready(schemas))) => std::sync::Arc::clone(schemas),
            (Link::Online(_), Some(Loadable::Failed(error))) => {
                return page.child(notice(cx, CalloutKind::Error, error.clone()));
            }
            (Link::Online(_), _) => {
                return page.child(text("Loading schemas…").text_color(theme.muted_foreground));
            }
            (link, _) => {
                let connecting = matches!(link, Link::Connecting);
                let connect = Button::new(
                    "task-connect",
                    if connecting {
                        "Connecting…"
                    } else {
                        "Connect"
                    },
                )
                .variant(Variant::Secondary)
                .icon(icon("plug"))
                .disabled(connecting)
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.connect(id);
                    cx.notify();
                })
                .render(cx);
                let failed = match link {
                    Link::Failed(error) => Some(notice(cx, CalloutKind::Error, error.clone())),
                    _ => None,
                };
                return page
                    .child(notice(
                        cx,
                        CalloutKind::Info,
                        "Connect to pick schemas and tables. Without a choice, the whole \
                         database is backed up.",
                    ))
                    .children(failed)
                    .child(div().child(connect));
            }
        };

        let single = dialog.objects.iter().any(|o| o.name.is_some());
        let single = single.then(|| notice(cx, CalloutKind::Info, SINGLE_TABLES));
        let filter = dialog.filter.trim().to_lowercase();
        let search = Input::new("task-filter", &self.task_ui.filter, |shell: &mut Self| {
            &mut shell.task_ui.filter
        })
        .prefix("search")
        .placeholder("Filter schemas and tables")
        .height(30.0)
        .on_change(|_: &mut Self, _, cx| cx.notify())
        .render(cx);
        // Picks every schema the filter shows, whole.
        let shown: Vec<String> = schemas
            .iter()
            .filter(|schema| filter.is_empty() || schema.to_lowercase().contains(&filter))
            .cloned()
            .collect();
        let all = Button::new(
            "task-pick-all",
            if filter.is_empty() {
                "Select all schemas"
            } else {
                "Select shown schemas"
            },
        )
        .variant(Variant::Secondary)
        .size(ComponentSize::Sm)
        .icon(icon("check"))
        .on_click(move |shell: &mut Self, _, cx| {
            if let Some(dialog) = &mut shell.task_dialog {
                for schema in &shown {
                    dialog.pick_schema(schema, true);
                }
            }
            cx.notify();
        })
        .render(cx);
        let none = picked.then(|| clear("task-clear", "Clear").icon(icon("x")).render(cx));

        let rows = self.object_rows(dialog, &schemas, &filter);
        let list = VirtualList::uniform("task-objects", rows.len(), ROW)
            .render(cx, |at, cx| object_row(cx, dialog, at, &rows[at]));
        page.children(single.map(|notice| div().flex_shrink_0().child(notice)))
            .child(div().flex_shrink_0().child(search))
            .child(div().flex_shrink_0().gap(8.0).child(all).children(none))
            .child(div().flex_1().min_h(0.0).flex_col().child(list))
    }

    /// What the filter leaves of the schemas, those open with what is in
    /// them.
    fn object_rows<'a>(
        &'a self,
        dialog: &TaskDialog,
        schemas: &'a [String],
        filter: &str,
    ) -> Vec<Row<'a>> {
        let mut rows = Vec::new();
        for schema in schemas {
            let objects = self
                .explorer
                .objects
                .get(&(dialog.connection, schema.clone()));
            let relations: Vec<&DbObject> = match objects {
                Some(Loadable::Ready(objects)) => objects
                    .iter()
                    .filter(|object| can_pick(object, schema, filter))
                    .collect(),
                _ => Vec::new(),
            };
            let named = filter.is_empty() || schema.to_lowercase().contains(filter);
            if !named && relations.is_empty() {
                continue;
            }
            rows.push(Row::Schema(schema));
            if !dialog.open_schemas.contains(schema) {
                continue;
            }
            match objects {
                Some(Loadable::Ready(_)) if relations.is_empty() => {
                    rows.push(Row::Note("No tables"));
                }
                Some(Loadable::Ready(_)) => {
                    let relations = relations.into_iter();
                    rows.extend(relations.map(|object| Row::Relation(schema, object)));
                }
                Some(Loadable::Failed(error)) => rows.push(Row::Note(error)),
                _ => rows.push(Row::Note("Loading…")),
            }
        }
        rows
    }

    /// Shows or hides a schema's relations, listing them if need be.
    pub(super) fn open_task_schema(&mut self, id: ConnectionId, schema: &str) {
        let Some(dialog) = &mut self.task_dialog else {
            return;
        };
        if dialog.open_schemas.remove(schema) {
            return;
        }
        dialog.open_schemas.insert(schema.to_owned());
        if matches!(
            self.explorer.objects.get(&(id, schema.to_owned())),
            None | Some(Loadable::Idle | Loadable::Failed(_))
        ) {
            self.load_objects(id, schema.to_owned());
        }
    }

    // ---- settings -----------------------------------------------------

    /// The provider's fields, by section.
    pub(super) fn task_settings(
        &self,
        cx: &mut RenderCx<'_, Self>,
        dialog: &TaskDialog,
        task: &Task,
    ) -> Element<Self> {
        let ui = &self.task_ui;
        let mut form = Form::new("task-settings-form", &ui.form, |shell: &mut Self| {
            &mut shell.task_ui.form
        });
        let index = |id: &str| task.fields.iter().position(|f| f.id == id).unwrap_or(0);
        for (at, (name, fields)) in sections(task, &dialog.settings).into_iter().enumerate() {
            let mut section = FormSection::new(("task-section", at), name.to_owned());
            for field in fields {
                let key = field.id.clone();
                let control_id = ("task-setting", index(&field.id));
                let value = dialog.settings.get(&field.id).unwrap_or(&field.default);
                let control = match &field.kind {
                    FieldKind::Flag => Checkbox::new(control_id, value == "true")
                        .label(field.label.clone())
                        .on_change(move |shell: &mut Self, on, cx| {
                            set(shell, &key, on.to_string());
                            cx.notify();
                        })
                        .render(cx),
                    FieldKind::Text => {
                        let Some(state) = ui.texts.get(&field.id) else {
                            continue;
                        };
                        let owner = key.clone();
                        Input::new(control_id, state, move |shell: &mut Self| {
                            shell.task_ui.texts.entry(owner.clone()).or_default()
                        })
                        .on_change(move |shell: &mut Self, typed, cx| {
                            set(shell, &key, typed.to_owned());
                            cx.notify();
                        })
                        .render(cx)
                    }
                    FieldKind::Number { min, max } => {
                        let Some(state) = ui.numbers.get(&field.id) else {
                            continue;
                        };
                        let owner = key.clone();
                        NumberInput::new(control_id, state, move |shell: &mut Self| {
                            shell.task_ui.numbers.entry(owner.clone()).or_default()
                        })
                        .range(*min as f64, *max as f64)
                        .width(180.0)
                        .on_change(move |shell: &mut Self, number, cx| {
                            set(shell, &key, (number as i64).to_string());
                            cx.notify();
                        })
                        .render(cx)
                    }
                    FieldKind::Choice(choices) => {
                        let state = ui.choices.get(&field.id).copied().unwrap_or_default();
                        let owner = key.clone();
                        let values: Vec<String> = choices.iter().map(|c| c.value.clone()).collect();
                        Select::new(control_id, &state, move |shell: &mut Self| {
                            shell.task_ui.choices.entry(owner.clone()).or_default()
                        })
                        .items(choices.iter().map(|c| c.label.clone()))
                        .selected(choices.iter().position(|c| c.value == *value))
                        .placeholder(value.clone())
                        .width(360.0)
                        .on_change(move |shell: &mut Self, index, cx| {
                            if let Some(value) = values.get(index) {
                                set(shell, &key, value.clone());
                            }
                            cx.notify();
                        })
                        .render(cx)
                    }
                };
                // A flag names itself.
                let label = match field.kind {
                    FieldKind::Flag => String::new(),
                    _ => field.label.clone(),
                };
                let mut row = Field::new(label, control).control_id(control_id);
                if !field.help.is_empty() {
                    row = row.description(field.help.clone());
                }
                section = section.field(row);
            }
            form = form.section(section);
        }
        div().w_full().p(2.0).child(form.render(cx))
    }

    // ---- files --------------------------------------------------------

    /// Where the backup goes, or what to restore, and the client programs.
    pub(super) fn task_files(
        &self,
        cx: &mut RenderCx<'_, Self>,
        dialog: &TaskDialog,
        task: &Task,
        profile: &ConnectionProfile,
    ) -> Element<Self> {
        let ui = &self.task_ui;
        let mut form = Form::new("task-form", &ui.form, |shell: &mut Self| {
            &mut shell.task_ui.form
        })
        .section(match dialog.kind {
            TaskKind::Backup => self.task_output(cx, dialog, task, profile),
            TaskKind::Restore => self.task_input(cx, dialog, task, profile),
        });
        if !profile.save_password && !profile.is_file() {
            let password = PasswordInput::new("task-password", &ui.password, |shell: &mut Self| {
                &mut shell.task_ui.password
            })
            .placeholder("The connection's password")
            .width(360.0)
            .render(cx);
            form = form.section(
                FormSection::new("task-connection", "Connection").field(
                    Field::new("Password", password)
                        .control_id("task-password")
                        .description("This connection keeps no password."),
                ),
            );
        }
        form = form.section(self.task_programs(cx, dialog));
        let form = form.on_submit(|shell: &mut Self, cx| {
            shell.task_start_clicked();
            cx.notify();
        });
        div().w_full().p(2.0).child(form.render(cx))
    }

    fn task_output(
        &self,
        cx: &mut RenderCx<'_, Self>,
        dialog: &TaskDialog,
        task: &Task,
        profile: &ConnectionProfile,
    ) -> FormSection<Self> {
        let ui = &self.task_ui;
        let folder = FileField::new("task-folder", &ui.folder, |shell: &mut Self| {
            &mut shell.task_ui.folder
        })
        .folder()
        .placeholder("Folder to write the backup to")
        .button_label("Choose…")
        .on_browse(|shell: &mut Self, cx| {
            let start = PathBuf::from(shell.task_ui.folder.text().trim());
            let mut picker = rfd::AsyncFileDialog::new().set_title("Back up into");
            if start.is_dir() {
                picker = picker.set_directory(start);
            }
            browse(cx, picker.pick_folder(), |ui| &mut ui.folder);
        })
        .render(cx);
        let name = Input::new("task-name", &ui.name, |shell: &mut Self| {
            &mut shell.task_ui.name
        })
        .placeholder(DEFAULT_NAME)
        .on_change(|_: &mut Self, _, cx| cx.notify())
        .render(cx);
        let mut section = FormSection::new("task-output", "Output")
            .field(
                Field::new("Folder", folder)
                    .control_id("task-folder")
                    .required(true),
            )
            .field(
                Field::new("File name", name)
                    .control_id("task-name")
                    .description(NAME_VARIABLES),
            );
        let theme = cx.theme().clone();
        let Some(path) = dialog.path(task, profile) else {
            return section.child(text("Choose a folder.").text_color(theme.muted_foreground));
        };
        let what = if task.target(&dialog.settings).kind == PathKind::Directory {
            "Writes the folder"
        } else {
            "Writes"
        };
        section = section.child(
            text(format!("{what} {}", path.display()))
                .font_family(CODE_FONT)
                .text_size(12.0)
                .text_color(theme.muted_foreground),
        );
        if path.exists() {
            section = section.child(notice(
                cx,
                CalloutKind::Warning,
                "It already exists and will be replaced.",
            ));
        }
        section
    }

    fn task_input(
        &self,
        cx: &mut RenderCx<'_, Self>,
        dialog: &TaskDialog,
        task: &Task,
        profile: &ConnectionProfile,
    ) -> FormSection<Self> {
        let theme = cx.theme().clone();
        let input = FileField::new("task-input", &self.task_ui.input, |shell: &mut Self| {
            &mut shell.task_ui.input
        })
        .placeholder("The backup to restore")
        .button_label("File…")
        .on_change(|_: &mut Self, _, cx| cx.notify())
        .on_browse(|_: &mut Self, cx| {
            let picker = rfd::AsyncFileDialog::new().set_title("Restore from");
            browse(cx, picker.pick_file(), |ui| &mut ui.input);
        })
        .render(cx);
        let folder = Button::new("task-input-folder", "Folder…")
            .variant(Variant::Outline)
            .icon(icon("folder-open"))
            .on_click(|_: &mut Self, _, cx| {
                let picker = rfd::AsyncFileDialog::new().set_title("Restore from folder");
                browse(cx, picker.pick_folder(), |ui| &mut ui.input);
            })
            .render(cx);
        let folder = self.tip(
            cx,
            "task-input-folder-tip",
            "For backups in the directory format",
            folder,
        );
        let row = div()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(div().flex_1().min_w(0.0).child(input))
            .child(folder);
        let path = dialog.input.trim();
        let missing = !path.is_empty() && !Path::new(path).exists();
        let mut section = FormSection::new("task-input-section", "Input").field(
            Field::new("Restore from", row)
                .control_id("task-input")
                .required(true)
                .error(missing.then_some("Not found.")),
        );
        if !path.is_empty()
            && !missing
            && let Some(format) = format_label(task, &dialog.settings)
        {
            section =
                section.child(text(format!("Format: {format}")).text_color(theme.muted_foreground));
        }
        if dialog.plain_sql(task) {
            section = section.child(
                Callout::<Self>::new(CalloutKind::Warning, PLAIN_SQL)
                    .icon("shield-alert")
                    .render(cx),
            );
        }
        section.child(notice(
            cx,
            CalloutKind::Info,
            format!(
                "{} Settings → Input changes the database.",
                dialog.restores_into(profile)
            ),
        ))
    }

    fn task_programs(&self, cx: &mut RenderCx<'_, Self>, dialog: &TaskDialog) -> FormSection<Self> {
        let theme = cx.theme().clone();
        let client = FileField::new("task-client", &self.task_ui.client, |shell: &mut Self| {
            &mut shell.task_ui.client
        })
        .folder()
        .placeholder("Downloaded or found automatically")
        .button_label("Choose…")
        .on_change(|_: &mut Self, _, cx| cx.notify())
        .on_browse(|_: &mut Self, cx| {
            let picker = rfd::AsyncFileDialog::new().set_title("Folder with the client programs");
            browse(cx, picker.pick_folder(), |ui| &mut ui.client);
        })
        .render(cx);
        let mut section = FormSection::new("task-programs", "Client programs")
            .field(Field::new("Folder", client).control_id("task-client"));
        match self.task_ui.tools.get(&dialog.driver) {
            Some(Tools::Downloading { label, size }) => {
                section = section.child(
                    div()
                        .gap(8.0)
                        .items_center()
                        .child(Spinner::new("task-downloading").size(14.0).render(cx))
                        .child(
                            text(format!("Downloading {label} ({})…", bytes(*size)))
                                .text_color(theme.muted_foreground),
                        ),
                );
            }
            Some(Tools::Failed(error)) => {
                let driver = dialog.driver.clone();
                let retry = Button::new("task-tools-retry", "Try again")
                    .variant(Variant::Outline)
                    .size(ComponentSize::Sm)
                    .icon(icon("refresh-cw"))
                    .on_click(move |shell: &mut Self, _, cx| {
                        shell.retry_tools(&driver);
                        cx.notify();
                    })
                    .render(cx);
                section = section.child(
                    Callout::<Self>::new(
                        CalloutKind::Warning,
                        "The client programs could not be downloaded",
                    )
                    .description(error.clone())
                    .action(retry)
                    .render(cx),
                );
            }
            None => {}
        }
        let server = match self.link(dialog.connection) {
            Link::Online(server) => Some(server.version.as_str()),
            _ => None,
        };
        match &dialog.programs {
            None => {
                section.child(text("Looking for the programs…").text_color(theme.muted_foreground))
            }
            Some(programs) => programs.iter().fold(section, |section, program| {
                let older = older_than(program, server);
                let older = older.map(|older| notice(cx, CalloutKind::Warning, older));
                let row = div().w_full().flex_col().gap(6.0);
                section.child(row.child(program_row(&theme, program)).children(older))
            }),
        }
    }

    /// Downloads the client programs again. What the provider offers stays,
    /// so the dialog does too.
    pub(super) fn retry_tools(&mut self, driver: &violet_core::DriverId) {
        self.task_ui.tools.remove(driver);
        self.services.backend.load_tasks(driver.clone());
    }
}

/// Where a program was found, and which version it is.
fn program_row(theme: &higanbana_gpui::Theme, program: &Program) -> Element<Shell> {
    let mark = match program.path {
        Some(_) => icon("circle-check").text_color(theme.success),
        None => icon("circle-alert").text_color(theme.destructive),
    };
    let row = div().gap(8.0).items_center().child(mark.size(14.0)).child(
        text(program.name.clone())
            .font_family(CODE_FONT)
            .text_size(12.5)
            .whitespace_nowrap(),
    );
    let Some(path) = &program.path else {
        return row.child(text("not found").text_color(theme.destructive));
    };
    row.children(program.version.clone().map(|version| {
        text(version)
            .text_color(theme.muted_foreground)
            .whitespace_nowrap()
    }))
    .child(
        text(path.display().to_string())
            .font_family(CODE_FONT)
            .text_size(12.0)
            .text_color(theme.muted_foreground)
            .min_w(0.0)
            .line_clamp(1),
    )
}

fn object_row(
    cx: &mut RenderCx<'_, Shell>,
    dialog: &TaskDialog,
    at: usize,
    row: &Row<'_>,
) -> Element<Shell> {
    let theme = cx.theme().clone();
    let line = div().h(ROW).items_center().gap(6.0);
    let whole = |schema: &str| {
        dialog.objects.contains(&ObjectRef {
            schema: schema.to_owned(),
            name: None,
        })
    };
    match row {
        Row::Note(note) => line.pl(56.0).child(
            text((*note).to_owned())
                .text_color(theme.muted_foreground)
                .whitespace_nowrap(),
        ),
        Row::Schema(schema) => {
            let id = dialog.connection;
            let name = (*schema).to_owned();
            let open = dialog.open_schemas.contains(*schema);
            let chevron = IconButton::new(
                ("task-schema-open", at),
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
            )
            .size(ComponentSize::Sm)
            .on_click(move |shell: &mut Shell, _, cx| {
                shell.open_task_schema(id, &name);
                cx.notify();
            })
            .render(cx);
            let checked = whole(schema);
            let some = dialog
                .objects
                .iter()
                .any(|o| o.schema == *schema && o.name.is_some());
            let (state, label) = match (checked, some) {
                (true, _) => (CheckState::Checked, (*schema).to_owned()),
                (false, true) => (
                    CheckState::Indeterminate,
                    format!("{schema}  (some tables)"),
                ),
                (false, false) => (CheckState::Unchecked, (*schema).to_owned()),
            };
            let name = (*schema).to_owned();
            line.child(chevron).child(
                Checkbox::new(("task-schema", at), state)
                    .label(label)
                    .on_change(move |shell: &mut Shell, on, cx| {
                        if let Some(dialog) = &mut shell.task_dialog {
                            dialog.pick_schema(&name, on);
                        }
                        cx.notify();
                    })
                    .render(cx),
            )
        }
        Row::Relation(schema, object) => {
            let item = ObjectRef {
                schema: (*schema).to_owned(),
                name: Some(object.name.clone()),
            };
            let all = whole(schema);
            line.pl(40.0)
                .child(
                    icon(kind_icon(object.kind))
                        .size(14.0)
                        .text_color(theme.muted_foreground),
                )
                .child(
                    Checkbox::new(("task-relation", at), all || dialog.objects.contains(&item))
                        .label(object.name.clone())
                        .disabled(all)
                        .on_change(move |shell: &mut Shell, on, cx| {
                            if let Some(dialog) = &mut shell.task_dialog {
                                if on {
                                    dialog.objects.insert(item.clone());
                                } else {
                                    dialog.objects.remove(&item);
                                }
                            }
                            cx.notify();
                        })
                        .render(cx),
                )
        }
    }
}
