//! The results grid: a header and the rows, virtualised, scrolling sideways
//! together.

use std::sync::Arc;
use std::time::Duration;

use higanbana_gpui::components::VirtualList;
use higanbana_gpui::prelude::*;
use violet_core::{ColumnMeta, ResultSet, Rows};

use super::Shell;

const ROW_HEIGHT: f32 = 24.0;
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
    heights: Arc<[f32]>,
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
                let chars = sampled.max(meta.name.chars().count());
                (chars as f32 * CHAR_WIDTH + 20.0).clamp(MIN_WIDTH, MAX_WIDTH)
            })
            .collect();
        let heights = vec![ROW_HEIGHT; set.rows.len()].into();
        Self {
            columns: set.columns,
            rows: set.rows,
            widths,
            heights,
            elapsed,
            truncated: set.truncated,
        }
    }

    pub fn render(&self, cx: &mut RenderCx<'_, Shell>, tab: u64) -> Element<Shell> {
        let theme = &cx.theme().clone();
        let total: f32 = self.widths.iter().sum::<f32>() + 48.0;
        let header = div()
            .h(ROW_HEIGHT + 4.0)
            .w(total)
            .flex_shrink_0()
            .bg(theme.sidebar)
            .font_bold()
            .child(cell(theme, "#".to_owned(), 48.0, true, theme.muted_foreground))
            .children(self.columns.iter().zip(&self.widths).map(|(column, width)| {
                cell(theme, column.name.clone(), *width, column.numeric, theme.foreground)
            }));

        let rows = self.rows_element(cx, theme, tab, total);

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
            .child(
                scroll_x(format!("grid-x-{tab}"))
                    .flex_1()
                    .min_h(0.0)
                    .child(div().flex_col().w(total).h_full().child(header).child(rows)),
            )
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

    fn rows_element(
        &self,
        cx: &mut RenderCx<'_, Shell>,
        theme: &Theme,
        tab: u64,
        total: f32,
    ) -> Element<Shell> {
        let stripe = theme.muted.alpha(0.35);
        let null = theme.muted_foreground.alpha(0.6);
        let hover = theme.list_hover;
        VirtualList::new(format!("rows-{tab}"), Arc::clone(&self.heights))
            .render(cx, |index, _| {
                let mut row = div()
                    .h(ROW_HEIGHT)
                    .w(total)
                    .flex_shrink_0()
                    .when(index % 2 == 1, |e| e.bg(stripe))
                    .hover(move |s| s.bg(hover))
                    .child(cell(
                        theme,
                        (index + 1).to_string(),
                        48.0,
                        true,
                        theme.muted_foreground,
                    ));
                for (column, width) in self.widths.iter().enumerate() {
                    let numeric = self.columns.get(column).is_some_and(|c| c.numeric);
                    row = row.child(match self.rows.get(index, column).flatten() {
                        Some(value) => {
                            cell(theme, one_line(value), *width, numeric, theme.foreground)
                        }
                        None => cell(theme, "NULL".to_owned(), *width, numeric, null).italic(),
                    });
                }
                row
            })
            .flex_1()
            .min_h(0.0)
    }
}

fn cell(theme: &Theme, value: String, width: f32, numeric: bool, color: Color) -> Element<Shell> {
    div()
        .w(width)
        .h_full()
        .px(8.0)
        .items_center()
        .flex_shrink_0()
        .overflow_hidden()
        .border(0.5, theme.border.alpha(0.5))
        .text_color(color)
        .when(numeric, |e| e.justify_end())
        .child(text(value).whitespace_nowrap())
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
