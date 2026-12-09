//! The results grid, on higanbana-gpui's `DataGrid`: resizable columns, sort
//! by header, cell and row selection, copy as TSV and HTML, `NULL` styled.

use std::cmp::Ordering;
use std::time::Duration;

use higanbana_gpui::ClipboardItem;
use higanbana_gpui::components::{
    CellContent, Component, DataGrid, DataGridState, GridColumn, Selection, SortDir, grid_html,
};
use higanbana_gpui::prelude::*;
use violet_core::{ColumnMeta, ResultSet, Rows};

use super::Shell;

const MIN_WIDTH: f32 = 72.0;
const MAX_WIDTH: f32 = 360.0;
/// About one character of the 12 px monospace text.
const CHAR_WIDTH: f32 = 7.2;
/// Rows sampled to size a column.
const SAMPLE: usize = 100;

pub struct ResultGrid {
    columns: Vec<ColumnMeta>,
    rows: Rows,
    widths: Vec<f32>,
    /// Source row of each row on screen once sorted; `None` is the order the
    /// server sent.
    order: Option<Vec<usize>>,
    /// The grid's own state: selection, resized widths, sort.
    pub state: DataGridState,
    elapsed: Duration,
    truncated: bool,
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
                    .map(|cell| cell.chars().count())
                    .max()
                    .unwrap_or(4);
                // The header carries the sort arrow, so it needs room too.
                let chars = sampled.max(meta.name.chars().count() + 2);
                (chars as f32 * CHAR_WIDTH + 20.0).clamp(MIN_WIDTH, MAX_WIDTH)
            })
            .collect();
        Self {
            columns: set.columns,
            rows: set.rows,
            widths,
            order: None,
            state: DataGridState::new(),
            elapsed,
            truncated: set.truncated,
        }
    }

    /// The row of the data shown at screen row `row`.
    fn source(&self, row: usize) -> usize {
        self.order
            .as_ref()
            .and_then(|order| order.get(row).copied())
            .unwrap_or(row)
    }

    /// A cell by its position on screen; `None` is `NULL`.
    pub fn cell(&self, row: usize, column: usize) -> Option<&str> {
        self.rows.get(self.source(row), column).flatten()
    }

    /// Sorts by `sort` (a column and direction) or restores the server's
    /// order. Sorting reads only the rows held here.
    pub fn sort(&mut self, sort: Option<(usize, SortDir)>) {
        self.state.selection = Selection::default();
        self.order = sort.map(|(column, dir)| {
            let numeric = self.columns.get(column).is_some_and(|c| c.numeric);
            sort_order(&self.rows, column, numeric, dir == SortDir::Desc)
        });
    }

    /// The selection as tab-separated text and an HTML table, for the rich
    /// clipboard.
    pub fn copy_item(&self, selection: &Selection, headers: bool) -> ClipboardItem {
        let names: Vec<&str> = self.columns.iter().map(|c| c.name.as_str()).collect();
        let names = headers.then_some(names.as_slice());
        let tsv = selection.to_delimited('\t', names, |(row, column)| self.cell(row, column));
        let html = grid_html(selection, names, |(row, column)| self.cell(row, column));
        ClipboardItem::text(tsv.clone()).tsv(tsv).html(html)
    }

    pub fn render(&self, cx: &mut RenderCx<'_, Shell>, tab: u64) -> Element<Shell> {
        let theme = cx.theme().clone();
        let columns = self
            .columns
            .iter()
            .zip(&self.widths)
            .map(|(meta, width)| {
                let column = GridColumn::new(meta.name.clone()).width(*width);
                if meta.numeric { column.numeric() } else { column }
            })
            .collect();
        let grid = DataGrid::new(
            ("results", tab as usize),
            &self.state,
            move |shell: &mut Shell| shell.grid_state(tab),
            columns,
            self.rows.len(),
            |row, column| match self.cell(row, column) {
                Some(value) => CellContent::text(one_line(value)),
                None => CellContent::Null,
            },
        )
        .cell_text(move |shell: &Shell, (row, column)| shell.result_cell(tab, row, column))
        .on_sort(move |shell: &mut Shell, sort, _| shell.sort_results(tab, sort))
        .on_copy(move |shell: &mut Shell, selection, cx| shell.copy_results(tab, selection, false, cx))
        .on_context_menu(move |shell: &mut Shell, selection, point, _| {
            shell.open_grid_menu(tab, selection, point);
        })
        .render(cx);

        let status = format!(
            "{} row{}{} · {} ms",
            self.rows.len(),
            if self.rows.len() == 1 { "" } else { "s" },
            if self.truncated { " (truncated)" } else { "" },
            self.elapsed.as_millis()
        );
        div()
            .flex_1()
            .flex_col()
            .min_h(0.0)
            .child(div().flex_1().min_h(0.0).child(grid))
            .child(
                div()
                    .h(26.0)
                    .px(10.0)
                    .items_center()
                    .flex_shrink_0()
                    .bg(theme.sidebar)
                    .text_size(11.0)
                    .text_color(theme.muted_foreground)
                    .child(text(status)),
            )
    }
}

/// The rows' order sorted by `column`: numbers by value when the column is
/// numeric and both cells parse, otherwise text; `NULL` after everything.
/// Descending is the exact reverse, so `NULL` comes first, as in PostgreSQL.
fn sort_order(rows: &Rows, column: usize, numeric: bool, descending: bool) -> Vec<usize> {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by(|a, b| {
        let (a, b) = (rows.get(*a, column).flatten(), rows.get(*b, column).flatten());
        let ordering = match (a, b) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => compare(a, b, numeric),
        };
        if descending { ordering.reverse() } else { ordering }
    });
    order
}

fn compare(a: &str, b: &str, numeric: bool) -> Ordering {
    if numeric
        && let (Ok(x), Ok(y)) = (a.trim().parse::<f64>(), b.trim().parse::<f64>())
    {
        return x.total_cmp(&y);
    }
    a.cmp(b)
}

/// A cell's first line, cut short: the grid shows one line per row.
fn one_line(value: &str) -> String {
    let line = value.lines().next().unwrap_or("");
    let mut out: String = line.chars().take(200).collect();
    if out.len() < value.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(cells: &[Option<&str>]) -> Rows {
        let mut rows = Rows::new(1);
        for cell in cells {
            rows.push([*cell]);
        }
        rows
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
