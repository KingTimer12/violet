//! The results grid, on higanbana-gpui's `DataGrid`: resizable columns, sort
//! by header, cell and row selection, copy as TSV and HTML, `NULL` styled.

use std::cmp::Ordering;
use std::time::Duration;

use higanbana_gpui::Theme;
use higanbana_gpui::components::{
    CellContent, CellPos, CellStyle, Component, DataGrid, DataGridState, GridColumn, RowOrder,
    RowStyle, Selection, SortDir,
};
use higanbana_gpui::prelude::*;
use violet_core::{ResultSet, Rows};

use super::{Shell, Tab};
use crate::ui::cells::{self, Look};

const MIN_WIDTH: f32 = 72.0;
const MAX_WIDTH: f32 = 360.0;
/// About one character of the 12 px monospace text.
const CHAR_WIDTH: f32 = 7.2;
/// Rows sampled to size a column.
const SAMPLE: usize = 100;
/// The room a foreign key's mark takes in the header.
const KEY_WIDTH: f32 = 18.0;
/// Values longer than this show whole under the mouse, up to `TIP_CHARS`.
const LONG: usize = 40;
/// One more than the grid's tip shows, so that it says there is more.
const TIP_CHARS: usize = 2_001;

pub struct ResultGrid {
    set: ResultSet,
    widths: Vec<f32>,
    /// How each column's values show.
    looks: Vec<Look>,
    /// Which row of the data each row on screen shows; by default the order
    /// the server sent.
    order: RowOrder,
    /// The grid's own state: selection, resized widths, sort.
    pub state: DataGridState,
    pub elapsed: Duration,
}

impl ResultGrid {
    pub fn new(set: ResultSet, elapsed: Duration) -> Self {
        let widths = set
            .columns
            .iter()
            .enumerate()
            .map(|(column, meta)| {
                let sampled = (0..set.rows.len().min(SAMPLE))
                    .filter_map(|row| set.rows.get(row, column).flatten())
                    .map(|cell| cell.chars().take(200).count())
                    .max()
                    .unwrap_or(4);
                // The header carries the sort arrow, so it needs room too.
                let kind = meta
                    .type_name
                    .as_deref()
                    .map_or(0, |kind| kind.chars().count() + 3);
                let chars = sampled.max(meta.name.chars().count() + kind + 2);
                (chars as f32 * CHAR_WIDTH + 20.0).clamp(MIN_WIDTH, MAX_WIDTH)
            })
            .collect();
        Self {
            looks: set.columns.iter().map(Look::of).collect(),
            set,
            widths,
            order: RowOrder::default(),
            state: DataGridState::new(),
            elapsed,
        }
    }

    pub const fn set(&self) -> &ResultSet {
        &self.set
    }

    pub fn names(&self) -> Vec<String> {
        self.set.columns.iter().map(|c| c.name.clone()).collect()
    }

    pub fn look(&self, column: usize) -> Look {
        self.looks.get(column).copied().unwrap_or(Look::Text)
    }

    /// A cell of the data, by its row as the server sent it; `None` is
    /// `NULL`.
    pub fn cell(&self, row: usize, column: usize) -> Option<&str> {
        self.set.rows.get(row, column).flatten()
    }

    /// Adds the next page's rows after the ones held.
    pub fn append(&mut self, next: &ResultSet, elapsed: Duration) {
        self.set.rows.append(&next.rows);
        self.set.truncated |= next.truncated;
        self.elapsed = elapsed;
    }

    /// Sorts by `sort` (a column and direction) or restores the server's
    /// order. Sorting reads only the rows held here.
    pub fn sort(&mut self, sort: Option<(usize, SortDir)>) {
        self.state.selection = Selection::default();
        self.order = sort.map_or_else(RowOrder::default, |(column, dir)| {
            let numeric = self.set.columns.get(column).is_some_and(|c| c.numeric);
            RowOrder::new(sort_order(
                &self.set.rows,
                column,
                numeric,
                dir == SortDir::Desc,
            ))
        });
    }

    pub const fn order(&self) -> &RowOrder {
        &self.order
    }

    /// The rows of the data with a cell picked.
    pub fn picked_rows(&self) -> Vec<usize> {
        let rows = self.state.selection.rows();
        rows.into_iter().map(|row| self.order.source(row)).collect()
    }
}

/// Opens the dialog when a value cannot be typed in one line.
fn long(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.contains('\n'))
}

impl Tab {
    /// Whether a cell can change: rows to delete change no more, and added
    /// ones set their key too.
    pub(super) fn can_edit(&self, (row, column): CellPos) -> bool {
        let (Some(target), Some(grid)) = (self.reading.target(), self.grid()) else {
            return false;
        };
        let columns = if row >= grid.set.rows.len() {
            &target.insertable
        } else {
            &target.editable
        };
        !self.reading.deleted.contains(&row) && columns.get(column).copied().unwrap_or(false)
    }

    /// Whether a cell is typed over in the grid: a value of several lines
    /// has a dialog.
    pub(super) fn edits_in_place(&self, cell: CellPos) -> bool {
        self.can_edit(cell) && !long(self.shown(cell.0, cell.1))
    }

    /// The whole of a value the grid cuts, for the tip under the mouse.
    pub(super) fn whole_value(&self, (row, column): CellPos) -> Option<String> {
        let value = self.shown(row, column)?;
        let value = match self.grid()?.look(column) {
            Look::Geometry => cells::geometry_text(value),
            Look::Text | Look::Boolean => value.into(),
        };
        let hidden = long(Some(&value)) || value.chars().nth(LONG).is_some();
        hidden.then(|| value.chars().take(TIP_CHARS).collect())
    }

    /// What the check box of a boolean cell says.
    fn checked(&self, (row, column): CellPos) -> Option<bool> {
        (self.grid()?.look(column) == Look::Boolean)
            .then(|| self.shown(row, column).and_then(cells::boolean))
            .flatten()
    }

    fn content(&self, theme: &Theme, (row, column): CellPos) -> CellContent<Shell> {
        let id = self.id;
        let added = self.grid().is_some_and(|grid| row >= grid.set.rows.len());
        let Some(value) = self.shown(row, column) else {
            // An added row's column with no value takes its default.
            return if added && !self.reading.edits.contains_key(&(row, column)) {
                CellContent::Custom(
                    text("DEFAULT")
                        .italic()
                        .text_color(theme.muted_foreground.alpha(0.7)),
                )
            } else {
                CellContent::Null
            };
        };
        if let Some(on) = self.checked((row, column)) {
            if !self.can_edit((row, column)) {
                return CellContent::Bool(on);
            }
            let frame = div()
                .id(("check", row * 4096 + column))
                .size(14.0)
                .rounded(3.0)
                .items_center()
                .justify_center()
                .cursor_pointer()
                .border(
                    1.0,
                    if on {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    },
                )
                .on_click(move |shell: &mut Shell, event, cx| {
                    // With Ctrl or Shift the click only picks the cell.
                    if event.mods != higanbana_gpui::Modifiers::default() {
                        return;
                    }
                    shell.flip_cell(id, (row, column));
                    cx.notify();
                });
            return CellContent::Custom(if on {
                frame.bg(theme.primary).child(
                    icon("check")
                        .size(10.0)
                        .text_color(theme.primary_foreground),
                )
            } else {
                frame
            });
        }
        let look = self.grid().map_or(Look::Text, |grid| grid.look(column));
        let shown = match look {
            Look::Geometry => one_line(&cells::geometry_text(value)),
            Look::Text | Look::Boolean => one_line(value),
        };
        let link = self.reading.links.get(column).copied().unwrap_or(false);
        // Rows not saved yet point at nothing.
        if link && !added && !self.reading.deleted.contains(&row) {
            return CellContent::Custom(
                text(shown)
                    .id(("follow", row * 4096 + column))
                    .line_clamp(1)
                    .min_w(0.0)
                    .cursor_pointer()
                    .text_color(theme.link)
                    .on_click(move |shell: &mut Shell, event, cx| {
                        if event.mods != higanbana_gpui::Modifiers::default() {
                            return;
                        }
                        shell.follow_key(id, row, column);
                        cx.notify();
                    }),
            );
        }
        if long(Some(value)) && self.can_edit((row, column)) {
            return CellContent::Custom(
                text(shown)
                    .id(("long", row * 4096 + column))
                    .line_clamp(1)
                    .flex_1()
                    .min_w(0.0)
                    .on_double_click(move |shell: &mut Shell, _, cx| {
                        shell.edit_cell(id, (row, column));
                        cx.notify();
                    }),
            );
        }
        CellContent::text(shown)
    }

    pub(super) fn render_grid(
        &self,
        grid: &ResultGrid,
        // The extra row a followed key opens: the row of the data it goes
        // under, and its height.
        extra: Option<(usize, f32, Element<Shell>)>,
        cx: &mut RenderCx<'_, Shell>,
    ) -> Element<Shell> {
        let theme = cx.theme().clone();
        let tab = self.id;
        let reading = &self.reading;
        // Redis returns a key's elements in its own order.
        let sortable = reading
            .view
            .as_ref()
            .is_none_or(|view| view.subtype.is_none());
        let columns = grid
            .set
            .columns
            .iter()
            .zip(&grid.widths)
            .enumerate()
            .map(|(index, (meta, width))| {
                let mut column = GridColumn::new(meta.name.clone())
                    .width(*width)
                    .sortable(sortable);
                if let Some(kind) = &meta.type_name {
                    column = column.detail(kind.clone());
                }
                // A foreign key: its values open the row they point at.
                if reading.links.get(index).copied().unwrap_or(false) {
                    column = column
                        .width(*width + KEY_WIDTH)
                        .icon("key")
                        .icon_color(theme.link);
                }
                if meta.numeric {
                    column.numeric()
                } else {
                    column
                }
            })
            .collect();
        let held = grid.set.rows.len();
        let mut view = DataGrid::new(
            ("results", tab as usize),
            &grid.state,
            move |shell: &mut Shell| shell.grid_state(tab),
            columns,
            held + reading.added,
            |row, column| self.content(&theme, (row, column)),
        )
        .row_style(move |row| {
            if row >= held {
                RowStyle::Inserted
            } else if reading.deleted.contains(&row) {
                RowStyle::Deleted
            } else {
                RowStyle::Normal
            }
        })
        .cell_style(|row, column| {
            if reading.edits.contains_key(&(row, column)) {
                CellStyle::Edited
            } else {
                CellStyle::Normal
            }
        })
        .cell_text(move |shell: &Shell, (row, column)| {
            shell.tab(tab)?.shown(row, column).map(str::to_owned)
        })
        .editable(move |shell: &Shell, cell| {
            shell.tab(tab).is_some_and(|tab| tab.edits_in_place(cell))
        })
        .on_edit(move |shell: &mut Shell, cell, value, _| shell.type_cell(tab, cell, value))
        .on_sort(move |shell: &mut Shell, sort, _| shell.sort_results(tab, sort))
        .row_order(grid.order.clone())
        .loading(reading.append)
        .on_copy(move |shell: &mut Shell, selection, cx| {
            shell.copy_results(tab, selection, false, cx);
        })
        .on_copy_advanced(move |shell: &mut Shell, _, cx| {
            shell.open_copy_dialog(tab);
            cx.notify();
        })
        .cell_tooltip(|row, column| self.whole_value((row, column)).map(Into::into))
        .on_menu(move |shell: &mut Shell, target, selection, point, _| {
            shell.open_grid_menu(tab, target, selection, point);
        });
        if let Some((row, height, element)) = extra {
            view = view.detail(row, height, element);
        }
        // Scrolling to the end reads the next page.
        if reading
            .paging
            .as_ref()
            .is_some_and(|paging| paging.has_more)
            && self.running.is_none()
            && reading.added == 0
        {
            view = view.on_reach_end(move |shell: &mut Shell, cx| {
                shell.fetch_more(tab, false);
                cx.notify();
            });
        }
        let grid = view.render(cx);
        div()
            .size_full()
            // What the grid leaves alone comes here.
            .on_key_down(move |shell: &mut Shell, event, cx| {
                if std::mem::take(&mut shell.reference_key) {
                    return;
                }
                if shell.grid_key(tab, event, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            })
            .child(grid)
    }
}

/// A value to sort by: the number it reads as, and its text.
type Cell<'a> = (Option<f64>, &'a str);

/// The rows' order sorted by `column`: numbers by value when the column is
/// numeric, those that read as none after the ones that do; else text.
/// `NULL` goes after everything.
/// Descending is the exact reverse, so `NULL` comes first, as in PostgreSQL.
fn sort_order(rows: &Rows, column: usize, numeric: bool, descending: bool) -> Vec<usize> {
    // Read once per row, not once per comparison.
    let mut order: Vec<(usize, Option<Cell<'_>>)> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let value = row.get(column).flatten().map(|text| {
                let number = numeric.then(|| text.trim().parse().ok()).flatten();
                (number, text)
            });
            (index, value)
        })
        .collect();
    order.sort_by(|(_, a), (_, b)| {
        let ordering = match (a, b) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some((Some(a), _)), Some((Some(b), _))) => a.total_cmp(b),
            // A number the grid cannot read goes past those it can, so that
            // the order is one.
            (Some((Some(_), _)), Some((None, _))) => Ordering::Less,
            (Some((None, _)), Some((Some(_), _))) => Ordering::Greater,
            (Some((None, a)), Some((None, b))) => a.cmp(b),
        };
        if descending {
            ordering.reverse()
        } else {
            ordering
        }
    });
    order.into_iter().map(|(index, _)| index).collect()
}

/// A cell's first line, cut short: the grid shows one line per row.
pub fn one_line(value: &str) -> String {
    let line = value.lines().next().unwrap_or("");
    let mut out: String = line.chars().take(200).collect();
    if out.len() < value.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use violet_core::ColumnMeta;

    use super::*;

    fn rows(cells: &[Option<&str>]) -> Rows {
        let mut rows = Rows::new(1);
        for cell in cells {
            rows.push([*cell]);
        }
        rows
    }

    #[test]
    fn values_that_are_no_numbers_keep_an_order() {
        // By text "10" < "9" < "x" < "y", by value 9 < 10: comparing pairs
        // one way or the other has no order at all.
        let mixed: Vec<String> = (0..200)
            .map(|n| match n % 3 {
                0 => format!("{}", (n * 37) % 101),
                1 => format!("{}x", (n * 53) % 97),
                _ => format!("-{n}"),
            })
            .collect();
        let cells: Vec<Option<&str>> = mixed.iter().map(|text| Some(text.as_str())).collect();
        let order = sort_order(&rows(&cells), 0, true, false);
        let numbers: Vec<Option<f64>> = order.iter().map(|at| mixed[*at].parse().ok()).collect();
        let (read, rest) = numbers.split_at(numbers.iter().flatten().count());
        assert!(read.is_sorted() && read.iter().all(Option::is_some));
        assert!(rest.iter().all(Option::is_none));
    }

    #[test]
    fn sorting_moves_the_rows_on_screen() {
        let column = ColumnMeta {
            name: "n".into(),
            type_name: None,
            numeric: true,
        };
        let set = ResultSet {
            columns: vec![column],
            rows: rows(&[Some("10"), Some("9")]),
            affected: None,
            command: None,
            truncated: false,
        };
        let mut grid = ResultGrid::new(set, Duration::ZERO);
        assert_eq!(grid.order().source(0), 0);
        grid.sort(Some((0, SortDir::Asc)));
        assert_eq!(grid.order().source(0), 1);
    }

    #[test]
    fn numbers_sort_by_value() {
        let rows = rows(&[Some("10"), Some("9"), Some("100")]);
        assert_eq!(sort_order(&rows, 0, true, false), vec![1, 0, 2]);
        assert_eq!(sort_order(&rows, 0, false, false), vec![0, 2, 1]);
    }

    #[test]
    fn null_goes_last_ascending_and_first_descending() {
        let rows = rows(&[None, Some("b"), Some("a")]);
        assert_eq!(sort_order(&rows, 0, false, false), vec![2, 1, 0]);
        assert_eq!(sort_order(&rows, 0, false, true), vec![0, 1, 2]);
    }

    #[test]
    fn equal_cells_keep_the_server_order() {
        let rows = rows(&[Some("x"), Some("a"), Some("x")]);
        assert_eq!(sort_order(&rows, 0, false, false), vec![1, 0, 2]);
    }

    #[test]
    fn a_cell_is_cut_to_its_first_line() {
        assert_eq!(one_line("a\nb"), "a…");
        assert_eq!(one_line("ab"), "ab");
    }
}
