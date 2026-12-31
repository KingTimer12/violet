//! Rows out of the grid: copied, copied in another format, or written to a
//! file.

use std::path::{Path, PathBuf};

use higanbana_gpui::components::{
    Button, Checkbox, Component, Dialog, DialogSize, SegmentedControl, Selection, Toast, ToastTone,
    Variant, grid_clipboard, rows_to_delimited,
};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll_xy;
use violet_app::ExecOptions;
use violet_core::{Dialect as _, Page, QueryOutput, Result, ResultSet, SqlDialect};

use super::{Shell, Tab, answer_picker, error_toast};
use crate::export::{self, Format};
use crate::ui::copy_flow;
use crate::ui::export_flow::{Export, PendingExport, file_stem, save};
use crate::ui::workspace::thousands;

/// The picked cells on their way to the clipboard in some format.
pub struct CopyDialog {
    set: ResultSet,
    table: String,
    title: String,
    dialect: SqlDialect,
    pub format: Format,
    pub headers: bool,
    /// The text in that format, made when either changes.
    pub text: std::result::Result<String, String>,
}

impl CopyDialog {
    fn write(&mut self) {
        let dialect = self.dialect;
        let quote = move |name: &str| dialect.quote_ident(name);
        let options = export::Options {
            table: &self.table,
            quote: &quote,
            title: &self.title,
            headers: self.headers,
        };
        self.text = export::render(&self.set, self.format, &options)
            .map_err(|error| error.to_string())
            .and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()));
    }
}

fn text_formats() -> Vec<Format> {
    Format::ALL.into_iter().filter(|f| f.is_text()).collect()
}

impl Shell {
    /// Copies the picked cells as they show, changes included.
    pub(super) fn copy_results(
        &mut self,
        tab: u64,
        selection: &Selection,
        headers: bool,
        cx: &mut EventCx,
    ) {
        let Some((tab, grid)) = self.tab(tab).and_then(|tab| Some((tab, tab.grid()?))) else {
            return;
        };
        if selection.is_empty() {
            return;
        }
        let names = grid.names();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let names = headers.then_some(names.as_slice());
        let item = grid_clipboard(selection, grid.order(), names, |(row, column)| {
            tab.shown(row, column)
        });
        cx.clipboard_write(&item);
        let cells = selection.len();
        self.toasts.push_success(format!(
            "Copied {cells} cell{}",
            if cells == 1 { "" } else { "s" }
        ));
    }

    /// Copies whole rows of the data, tab-separated.
    pub(super) fn copy_rows(&mut self, tab: u64, rows: &[usize], headers: bool, cx: &mut EventCx) {
        let Some((tab, grid)) = self.tab(tab).and_then(|tab| Some((tab, tab.grid()?))) else {
            return;
        };
        let names = grid.names();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let text = rows_to_delimited(
            rows,
            names.len(),
            '\t',
            headers.then_some(names.as_slice()),
            |(row, column)| tab.shown(row, column),
        );
        cx.clipboard_set_text(&text);
        self.toasts.push_success(format!(
            "Copied {} row{}",
            thousands(rows.len()),
            if rows.len() == 1 { "" } else { "s" }
        ));
    }

    pub(super) fn copy_csv(&mut self, tab: u64, cx: &mut EventCx) {
        let Some(grid) = self.tab(tab).and_then(Tab::grid) else {
            return;
        };
        cx.clipboard_set_text(&export::to_delimited(grid.set(), ','));
        let rows = thousands(grid.set().rows.len());
        self.toasts
            .push_success(format!("Copied {rows} rows as CSV"));
    }

    /// For a tab's rows: the table `INSERT`s go into (quoted), a title, and
    /// the connection's dialect.
    fn export_target(&self, tab: &Tab) -> (String, String, SqlDialect) {
        let dialect = tab
            .connection
            .map_or(SqlDialect::ANSI, |id| self.dialect(id));
        let table = match &tab.reading.source {
            Some(source) => {
                let name = dialect.quote_ident(&source.name.text);
                match &source.schema {
                    Some(schema) => format!("{}.{name}", dialect.quote_ident(&schema.text)),
                    None => name,
                }
            }
            None => dialect.quote_ident("exported_rows"),
        };
        let title = tab.title.trim_end_matches(".sql").to_owned();
        (table, title, dialect)
    }

    /// Asks where to write a tab's rows, then writes them.
    pub(super) fn export(&mut self, tab_id: u64, format: Format, cx: &mut EventCx) {
        let Some(tab) = self.tab(tab_id).filter(|tab| tab.grid().is_some()) else {
            return;
        };
        let (table, title, dialect) = self.export_target(tab);
        let mut picker = rfd::AsyncFileDialog::new()
            .set_title(format!("Export rows as {}", format.label()))
            .add_filter(format.label(), &[format.extension()])
            .set_file_name(format!("{}.{}", file_stem(&title), format.extension()));
        let last = PathBuf::from(&self.settings.export_folder);
        if !self.settings.export_folder.is_empty() && last.is_dir() {
            picker = picker.set_directory(last);
        }
        let reply = cx.responder(move |shell: &mut Self, picked: Option<PathBuf>, cx| {
            if let Some(path) = picked {
                shell.export_to(
                    tab_id,
                    PendingExport {
                        path,
                        format,
                        title: title.clone(),
                        table: table.clone(),
                        dialect,
                    },
                );
                shell.write_exports(cx);
            }
            cx.notify();
        });
        answer_picker(picker.save_file(), reply);
    }

    /// Writes a tab's rows, reading first the ones not fetched yet.
    pub(super) fn export_to(&mut self, tab_id: u64, mut pending: PendingExport) {
        if pending.path.extension().is_none() {
            pending.path.set_extension(pending.format.extension());
        }
        if let Some(folder) = pending.path.parent().and_then(Path::to_str) {
            folder.clone_into(&mut self.settings.export_folder);
            self.save_settings();
        }
        let Some(tab) = self.tab(tab_id) else {
            return;
        };
        if let (Some(connection), Some(paging)) = (tab.connection, &tab.reading.paging)
            && paging.has_more
        {
            let options = ExecOptions {
                page: Some(Page {
                    offset: 0,
                    limit: self.services.backend.max_rows() as u64,
                }),
                ..paging.options
            };
            let request = self.services.backend.execute_in(
                connection,
                tab.schema(),
                tab.sent.clone(),
                options,
            );
            self.exports.insert(request, pending);
            self.info("Reading every row to export…");
            return;
        }
        if let Some(grid) = tab.grid() {
            let set = grid.set().clone();
            self.to_write.push(Export {
                pending,
                set,
                more: false,
            });
        }
    }

    /// Writes the exports that have their rows, away from the interface: a
    /// large workbook takes a while to pack.
    pub(super) fn write_exports(&mut self, cx: &mut EventCx) {
        for export in std::mem::take(&mut self.to_write) {
            self.writing += 1;
            cx.spawn(
                move || save(&export.pending, &export.set, export.more),
                |shell: &mut Self, saved, cx| {
                    shell.writing -= 1;
                    shell.toasts.push(match saved {
                        Ok(message) => Toast::new(message).tone(ToastTone::Success),
                        Err(error) => error_toast("Could not export the rows", error),
                    });
                    cx.notify();
                },
            );
        }
    }

    /// The rows of an export were read: [`Self::write_exports`] writes them.
    pub(super) fn export_read(&mut self, pending: PendingExport, result: Result<QueryOutput>) {
        let toast = match result {
            Ok(output) => {
                let more = output.page.is_some_and(|page| page.has_more);
                match output.sets.into_iter().find(ResultSet::has_rows) {
                    Some(set) => {
                        self.to_write.push(Export { pending, set, more });
                        return;
                    }
                    None => error_toast("Could not export the rows", "The query returned no rows."),
                }
            }
            Err(error) => error_toast("Could not read the rows to export", error.message),
        };
        self.toasts.push(toast);
    }

    // ---- advanced copy ------------------------------------------------

    /// Opens advanced copy for what is picked, or all of the rows.
    pub(super) fn open_copy_dialog(&mut self, tab_id: u64) {
        let Some((tab, grid)) = self.tab(tab_id).and_then(|tab| Some((tab, tab.grid()?))) else {
            return;
        };
        let (selection, order, edits) = (&grid.state.selection, grid.order(), &tab.reading.edits);
        let set = if selection.is_empty() {
            let columns: Vec<usize> = (0..grid.set().columns.len()).collect();
            let rows = (0..grid.set().rows.len()).map(|row| order.source(row));
            copy_flow::block(grid.set(), edits, rows.collect(), &columns, |_| true)
        } else {
            copy_flow::block(
                grid.set(),
                edits,
                grid.picked_rows(),
                &selection.columns(),
                |(row, column)| {
                    order
                        .screen(row)
                        .is_some_and(|row| selection.contains((row, column)))
                },
            )
        };
        let (table, title, dialect) = self.export_target(tab);
        let (format, headers) = self.copy_choice;
        let mut dialog = CopyDialog {
            set,
            table,
            title,
            dialect,
            format,
            headers,
            text: Ok(String::new()),
        };
        dialog.write();
        self.copy_dialog = Some(dialog);
    }

    pub(super) fn set_copy_format(&mut self, format: Format, headers: bool) {
        if let Some(dialog) = &mut self.copy_dialog {
            (dialog.format, dialog.headers) = (format, headers);
            dialog.write();
        }
    }

    pub(super) fn submit_copy(&mut self, cx: &mut EventCx) {
        let Some(dialog) = self.copy_dialog.take_if(|dialog| dialog.text.is_ok()) else {
            return;
        };
        self.copy_choice = (dialog.format, dialog.headers);
        cx.clipboard_set_text(&dialog.text.unwrap_or_default());
        self.toasts
            .push_success(format!("Copied as {}", dialog.format.short()));
    }

    pub(super) fn copy_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("advanced-copy", self.copy_dialog.is_some())
            .size(DialogSize::Lg)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.copy_dialog = None;
                }
                cx.notify();
            });
        let Some(copy) = &self.copy_dialog else {
            return dialog.render(cx);
        };
        let theme = cx.theme().clone();
        let formats = text_formats();
        let selected = formats.iter().position(|f| *f == copy.format).unwrap_or(0);
        let headers = copy.headers;
        let picker = SegmentedControl::new("copy-format", selected)
            .items(formats.iter().map(|format| format.short()))
            .on_change(move |shell: &mut Self, index, cx| {
                if let Some(format) = text_formats().get(index) {
                    shell.set_copy_format(*format, headers);
                }
                cx.notify();
            })
            .render(cx);
        let format = copy.format;
        let names = Checkbox::new("copy-headers", headers)
            .label("Include column names")
            .disabled(!matches!(format, Format::Csv | Format::Tsv))
            .on_change(move |shell: &mut Self, on, cx| {
                shell.set_copy_format(format, on);
                cx.notify();
            })
            .render(cx);
        let (shown, color) = match &copy.text {
            Ok(text) => (copy_flow::preview(text), theme.foreground),
            Err(error) => (error.clone(), theme.destructive),
        };
        let lines = shown.lines().map(|line| {
            text(line.to_owned())
                .font_family(CODE_FONT)
                .text_size(12.0)
                .text_color(color)
                .whitespace_nowrap()
        });
        let preview = div()
            .p(10.0)
            .rounded(8.0)
            .border(1.0, theme.border)
            .bg(theme.background)
            .child(
                scroll_xy("copy-preview")
                    .h(300.0)
                    .flex_1()
                    .child(div().flex_col().children(lines)),
            );
        let count = |count: usize, noun: &str| {
            format!(
                "{} {noun}{}",
                thousands(count),
                if count == 1 { "" } else { "s" }
            )
        };
        dialog
            .initial_focus("copy-format")
            .title("Advanced copy")
            .description(format!(
                "{} × {}",
                count(copy.set.rows.len(), "row"),
                count(copy.set.columns.len(), "column")
            ))
            .child(
                div()
                    .flex_col()
                    .gap(12.0)
                    .on_key_down(|shell: &mut Self, event, cx| {
                        if event.key == higanbana_gpui::Key::Enter {
                            shell.submit_copy(cx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    })
                    .child(picker)
                    .child(names)
                    .child(preview)
                    .child(
                        text("← and → change the format, Enter copies")
                            .text_size(11.5)
                            .text_color(super::theme::dim(&theme)),
                    ),
            )
            .cancel(
                Button::new("copy-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.copy_dialog = None;
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("copy-submit", format!("Copy as {}", format.short()))
                    .icon(icon("copy"))
                    .disabled(copy.text.is_err())
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.submit_copy(cx);
                        cx.notify();
                    }),
            )
            .render(cx)
    }
}
