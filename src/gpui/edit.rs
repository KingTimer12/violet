//! Changing rows in the grid: cells typed over, rows added and deleted, all
//! kept in the tab until the user reviews the statements and applies them.

use higanbana_gpui::components::{
    Button, Checkbox, Component, DataGrid, Dialog, DialogSize, Mode, TextArea, Variant,
};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use higanbana_gpui::{Key, KeyEvent, Modifiers, point};
use violet_app::ExecOptions;
use violet_core::{ConnectionId, DbError, Dialect as _, ErrorKind, Language, QueryOutput, Result};

use super::{Shell, error_toast};
use crate::dialect::Family;
use crate::ui::cells;
use crate::ui::edit_flow::{self, Changes, Editing};

/// A cell whose value has a dialog, by its row in the data.
pub struct CellEditor {
    /// Shows the value and changes nothing.
    read_only: bool,
    pub tab: u64,
    pub cell: (usize, usize),
    name: String,
    pub text: RichTextState,
    pub null: bool,
}

/// Changes waiting for the user to apply them.
pub struct EditReview {
    tab: u64,
    table: String,
    pub sql: String,
    pub summary: String,
    language: Language,
}

/// Changes being written.
pub struct Applying {
    pub tab: u64,
    pub connection: ConnectionId,
    pub review: EditReview,
}

fn refuse(message: &str) -> DbError {
    DbError::new(ErrorKind::Other, message)
}

impl Shell {
    /// A value typed over a cell; left as it was, it changes nothing.
    pub(super) fn type_cell(&mut self, tab: u64, (row, column): (usize, usize), value: String) {
        let same = self
            .tab(tab)
            .is_some_and(|tab| tab.shown(row, column).unwrap_or_default() == value);
        if !same {
            self.set_cell(tab, (row, column), Some(value));
        }
    }

    pub(super) fn set_cell(&mut self, tab: u64, cell: (usize, usize), value: Option<String>) {
        let Some(tab) = self.tab_mut(tab).filter(|tab| tab.can_edit(cell)) else {
            return;
        };
        let held = tab.grid().map_or(0, |grid| grid.set().rows.len());
        let original = tab.grid().and_then(|grid| grid.cell(cell.0, cell.1));
        // Back to what the server has: no change.
        if cell.0 < held && original == value.as_deref() {
            tab.reading.edits.remove(&cell);
        } else {
            tab.reading.edits.insert(cell, value);
        }
    }

    /// Flips a boolean, spelt as the database spells it.
    pub(super) fn flip_cell(&mut self, tab: u64, cell: (usize, usize)) {
        let flipped = self
            .tab(tab)
            .and_then(|tab| cells::toggled(tab.shown(cell.0, cell.1)?));
        if let Some(value) = flipped {
            self.set_cell(tab, cell, Some(value.to_owned()));
        }
    }

    pub(super) fn revert_cell(&mut self, tab: u64, cell: (usize, usize)) {
        if let Some(tab) = self.tab_mut(tab) {
            tab.reading.edits.remove(&cell);
        }
    }

    /// Opens a cell's value in the dialog.
    pub(super) fn edit_cell(&mut self, tab_id: u64, (row, column): (usize, usize)) {
        let Some(tab) = self.tab(tab_id).filter(|tab| tab.can_edit((row, column))) else {
            return;
        };
        let Some(grid) = tab.grid() else {
            return;
        };
        let value = tab.shown(row, column);
        // An added row's cell starts empty, not NULL.
        let unset = row >= grid.set().rows.len() && !tab.reading.edits.contains_key(&(row, column));
        self.cell_editor = Some(CellEditor {
            tab: tab_id,
            cell: (row, column),
            name: grid.names().get(column).cloned().unwrap_or_default(),
            null: value.is_none() && !unset,
            text: RichTextState::with_text(value.unwrap_or_default()),
            read_only: false,
        });
    }

    /// Shows a whole value the grid cuts to its first line.
    pub(super) fn view_cell(&mut self, tab_id: u64, (row, column): (usize, usize)) {
        let Some(tab) = self.tab(tab_id) else {
            return;
        };
        let (Some(grid), Some(value)) = (tab.grid(), tab.shown(row, column)) else {
            return;
        };
        self.cell_editor = Some(CellEditor {
            tab: tab_id,
            cell: (row, column),
            name: grid.names().get(column).cloned().unwrap_or_default(),
            null: false,
            text: RichTextState::with_text(value),
            read_only: true,
        });
    }

    pub(super) fn submit_cell(&mut self) {
        if let Some(editor) = self.cell_editor.take()
            && !editor.read_only
        {
            let value = (!editor.null).then(|| editor.text.text().to_owned());
            self.set_cell(editor.tab, editor.cell, value);
        }
    }

    /// Adds a row after the others and types in its first column with no
    /// default to keep: past the key, when there is one to pass.
    pub(super) fn add_row(&mut self, tab_id: u64, cx: &mut EventCx) {
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        let Some(target) = tab.reading.target().filter(|target| target.rows_change()) else {
            return;
        };
        let column = target
            .editable
            .iter()
            .position(|on| *on)
            .or_else(|| target.insertable.iter().position(|on| *on));
        let Some(held) = tab.grid().map(|grid| grid.set().rows.len()) else {
            return;
        };
        let row = held + tab.reading.added;
        tab.reading.added += 1;
        let cell = (row, column.unwrap_or(0));
        let state = self.grid_state(tab_id);
        state.selection.click(cell, Mode::Replace);
        if column.is_some() {
            state.begin_edit(cell, "");
        }
        let grid = ("results", tab_id as usize);
        cx.focus(grid);
        // Held at the end of what there is to scroll.
        let row_height = 28.0;
        cx.scroll_to_xy(
            DataGrid::<Self>::body_id(grid),
            point(0.0, (row + 1) as f32 * row_height),
        );
    }

    /// Marks rows to delete, and takes back added ones.
    pub(super) fn delete_rows(&mut self, tab_id: u64, mut rows: Vec<usize>) {
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        let Some(held) = tab.grid().map(|grid| grid.set().rows.len()) else {
            return;
        };
        let reading = &mut tab.reading;
        // Last first: removing an added row moves the ones after it.
        rows.sort_unstable_by(|a, b| b.cmp(a));
        rows.dedup();
        for row in rows {
            if row < held {
                reading.deleted.insert(row);
            } else if row < held + reading.added {
                let after = reading.edits.split_off(&(row, 0));
                for ((at, column), value) in after {
                    if at > row {
                        reading.edits.insert((at - 1, column), value);
                    }
                }
                reading.added -= 1;
            }
        }
        let state = self.grid_state(tab_id);
        state.end_edit();
        state.selection.clear();
    }

    pub(super) fn restore_rows(&mut self, tab: u64, rows: &[usize]) {
        if let Some(tab) = self.tab_mut(tab) {
            for row in rows {
                tab.reading.deleted.remove(row);
            }
        }
    }

    pub(super) fn discard_edits(&mut self, tab_id: u64) {
        if let Some(tab) = self.tab_mut(tab_id) {
            tab.reading.clear_changes();
        }
        let state = self.grid_state(tab_id);
        state.end_edit();
        state.selection.clear();
    }

    /// The keys the grid leaves alone. Returns whether one was taken.
    pub(super) fn grid_key(&mut self, tab_id: u64, event: &KeyEvent, cx: &mut EventCx) -> bool {
        if self.dialog_open() {
            return false;
        }
        let Some((tab, grid)) = self.tab(tab_id).and_then(|tab| Some((tab, tab.grid()?))) else {
            return false;
        };
        if grid.state.editing().is_some() {
            return false;
        }
        if event.mods != Modifiers::default() {
            return false;
        }
        match event.key {
            Key::Delete
                if tab
                    .reading
                    .target()
                    .is_some_and(super::super::ui::edit_flow::EditTarget::rows_change) =>
            {
                let rows = grid.picked_rows();
                self.delete_rows(tab_id, rows);
                true
            }
            // Enter on what is not typed over in the grid.
            Key::Enter | Key::F(2) => {
                let Some(cell) = grid.state.selection.focus else {
                    return false;
                };
                let cell = grid.order().cell(cell);
                if !tab.can_edit(cell) {
                    return false;
                }
                self.edit_cell(tab_id, cell);
                cx.notify();
                true
            }
            _ => false,
        }
    }

    // ---- writing ------------------------------------------------------

    /// Shows the statements a tab's changes take.
    pub(super) fn review_edits(&mut self, tab: u64) {
        match self.edit_commands(tab) {
            Ok(review) => self.edit_review = Some(review),
            Err(error) => {
                self.toasts
                    .push(error_toast("These changes cannot be saved", error.message));
            }
        }
    }

    fn edit_commands(&self, tab_id: u64) -> Result<EditReview> {
        let tab = self
            .tab(tab_id)
            .ok_or_else(|| refuse("The editor is gone."))?;
        let set = tab
            .grid()
            .ok_or_else(|| refuse("The rows are gone."))?
            .set();
        let Editing::On(target) = &tab.reading.editing else {
            return Err(refuse("The rows cannot be edited any more."));
        };
        if let Some(view) = &tab.reading.view
            && let Some(subtype) = &view.subtype
        {
            let (sql, summary) =
                edit_flow::key_script(set, &tab.reading.edits, &view.relation, subtype)?;
            return Ok(EditReview {
                tab: tab_id,
                table: view.relation.clone(),
                sql,
                summary,
                language: Language::Redis,
            });
        }
        let connection = tab
            .connection
            .ok_or_else(|| refuse("The connection is gone."))?;
        let dialect = self.dialect(connection);
        let changes = Changes {
            edits: &tab.reading.edits,
            added: tab.reading.added,
            deleted: &tab.reading.deleted,
        };
        let plan = edit_flow::plan(
            target,
            set,
            &changes,
            &|name| dialect.quote_ident(name),
            self.family(connection) == Family::MySql,
        )?;
        Ok(EditReview {
            tab: tab_id,
            table: format!("{}.{}", target.schema, target.relation),
            summary: plan.summary(),
            sql: plan.statements.join("\n\n"),
            language: Language::Sql,
        })
    }

    /// Writes the changes reviewed, all or none.
    pub(super) fn apply_edits(&mut self) {
        let Some(review) = self.edit_review.take() else {
            return;
        };
        let Some(tab) = self.tab(review.tab) else {
            return;
        };
        let Some(connection) = tab.connection else {
            return;
        };
        // A key is written in its own database.
        let schema = tab
            .reading
            .view
            .as_ref()
            .filter(|view| view.subtype.is_some())
            .map(|view| view.schema.clone());
        let request = self.services.backend.execute_in(
            connection,
            schema,
            review.sql.clone(),
            ExecOptions::WRITE,
        );
        let applying = Applying {
            tab: review.tab,
            connection,
            review,
        };
        self.applying.insert(request, applying);
    }

    /// The changes ran, or failed and changed nothing.
    pub(super) fn edits_applied(&mut self, applying: Applying, result: &Result<QueryOutput>) {
        let Applying {
            tab,
            connection,
            review,
        } = applying;
        self.record(&super::history::Ran {
            connection: Some(connection),
            language: review.language,
            sql: &review.sql,
            elapsed: result
                .as_ref()
                .map_or(std::time::Duration::ZERO, |output| output.elapsed),
            result: result.as_ref(),
        });
        let output = match result {
            Ok(output) => output,
            Err(error) => {
                self.toasts.push(error_toast(
                    "The changes were not saved",
                    format!(
                        "{} Nothing was changed; your edits are kept.",
                        error.message
                    ),
                ));
                return;
            }
        };
        let missed = output
            .sets
            .iter()
            .filter(|set| set.affected == Some(0))
            .count();
        self.discard_edits(tab);
        // A key's commands answer with no row count to miss.
        if review.language == Language::Redis || missed == 0 {
            // In manual commit they wait for the transaction's commit.
            let pending = if self.explorer.transaction(connection).open {
                ", not committed yet"
            } else {
                ""
            };
            self.toasts.push_success(format!(
                "Saved {}{pending}: {}",
                review.table, review.summary
            ));
        } else {
            self.toasts.push(error_toast(
                format!(
                    "{missed} {} not found",
                    if missed == 1 { "row was" } else { "rows were" }
                ),
                "They were changed or deleted since they were read. The other changes were saved; the rows are read again.",
            ));
        }
        self.refresh_rows(tab);
    }

    // ---- dialogs ------------------------------------------------------

    pub(super) fn cell_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("cell-editor", self.cell_editor.is_some()).on_open_change(
            |shell: &mut Self, open, cx| {
                if !open {
                    shell.cell_editor = None;
                }
                cx.notify();
            },
        );
        let Some(editor) = &self.cell_editor else {
            return dialog.render(cx);
        };
        if editor.read_only {
            let value = editor.text.text().to_owned();
            return dialog
                .title(editor.name.clone())
                .child(super::ai::code_block(cx, "cell-value", &value, 360.0))
                .primary(
                    Button::new("cell-copy", "Copy")
                        .icon(icon("copy"))
                        .on_click(move |shell: &mut Self, _, cx| {
                            shell.copy_text(&value, cx);
                            cx.notify();
                        }),
                )
                .render(cx);
        }
        let field = TextArea::new("cell-text", &editor.text, |shell: &mut Self| {
            match &mut shell.cell_editor {
                Some(editor) => &mut editor.text,
                // The dialog is closing: nothing keeps what is typed.
                None => &mut shell.spare_area,
            }
        })
        .rows(6)
        .max_rows(14)
        .on_submit(|shell: &mut Self, _, cx| {
            shell.submit_cell();
            cx.notify();
        })
        .render(cx);
        let null = Checkbox::new("cell-null", editor.null)
            .label("NULL")
            .on_change(|shell: &mut Self, on, cx| {
                if let Some(editor) = &mut shell.cell_editor {
                    editor.null = on;
                }
                cx.notify();
            })
            .render(cx);
        let body = div()
            .flex_col()
            .gap(12.0)
            .child(if editor.null {
                field.opacity(0.5).disabled(true)
            } else {
                field
            })
            .child(null);
        dialog
            .initial_focus("cell-text")
            .title(format!("Edit {}", editor.name))
            .description("The change stays in the grid until you save the table's changes.")
            .child(body)
            .cancel(
                Button::new("cell-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.cell_editor = None;
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("cell-apply", "Apply")
                    .icon(icon("check"))
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.submit_cell();
                        cx.notify();
                    }),
            )
            .render(cx)
    }

    pub(super) fn edit_review_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("edit-review", self.edit_review.is_some())
            .size(DialogSize::Lg)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.edit_review = None;
                }
                cx.notify();
            });
        let Some(review) = &self.edit_review else {
            return dialog.render(cx);
        };
        let theme = cx.theme().clone();
        let what = match review.language {
            Language::Redis => format!(
                "{} in one MULTI … EXEC block: they run together, one after the other. Review what will run:",
                review.summary
            ),
            _ => format!(
                "{} change in one transaction: if any statement fails, nothing changes. Rows updated or deleted are each picked by its primary key. Review what will run:",
                review.summary
            ),
        };
        let sql = div()
            .p(10.0)
            .rounded(8.0)
            .border(1.0, theme.border)
            .bg(theme.background)
            .child(
                scroll("edit-review-sql").max_h(280.0).child(
                    super::ai::selectable(cx, "edit-review-text", &review.sql)
                        .font_family(CODE_FONT)
                        .text_size(12.0),
                ),
            );
        dialog
            .title(format!("Save changes to {}?", review.table))
            .description(what)
            .child(sql)
            .cancel(
                Button::new("review-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.edit_review = None;
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("review-apply", "Apply changes")
                    .variant(Variant::Destructive)
                    .icon(icon("save"))
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.apply_edits();
                        cx.notify();
                    }),
            )
            .render(cx)
    }
}
