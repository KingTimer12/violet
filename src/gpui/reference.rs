//! The rows foreign keys point at, in an extra row of the grid, under the one
//! clicked: following a key of theirs goes one step further, and the
//! breadcrumb back.

use higanbana_gpui::components::{
    Component, ComponentSize, ContextMenu, IconButton, MenuItem, Spinner,
};
use higanbana_gpui::element::CODE_FONT;
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll_xy;
use violet_app::{CachePolicy, ExecOptions, RequestId};
use violet_core::{ConnectionId, Dialect as _, ForeignKey, Page, QueryOutput, Result, ResultSet};

use super::{Shell, theme};
use crate::ui::cells::Look;
use crate::ui::reference::{self as shared, ROWS, SHOWN, Source, UNSAFE_VALUE, link_columns};
use crate::ui::state::Loadable;

const ROW_HEIGHT: f32 = 24.0;
/// The line with the breadcrumb and the buttons.
const TITLE_HEIGHT: f32 = 28.0;
/// Room above and under what the extra row shows.
const MARGIN: f32 = 8.0;
const GAP: f32 = 6.0;
/// Room for the scroll bar of the rows found.
const BAR: f32 = 10.0;

/// The keys followed from a row of a tab's grid.
pub struct Followed {
    pub tab: u64,
    connection: ConnectionId,
    /// The row of the data it started from, and its values then: when they
    /// change, the extra row closes.
    row: usize,
    cells: Vec<Option<String>>,
    /// Each key followed, in order; the last one shows.
    pub steps: Vec<Step>,
}

/// One key followed: the rows it points at.
pub struct Step {
    key: ForeignKey,
    /// The values of the key's columns, in key order.
    values: Vec<String>,
    pub lookup: Lookup,
    /// Per column of the rows found, whether it links on. Empty until the
    /// referenced table's keys are known.
    links: Vec<bool>,
}

pub enum Lookup {
    Loading(RequestId),
    Found(ResultSet),
    Failed(String),
}

impl Step {
    /// How tall the extra row showing this step is.
    fn height(&self) -> f32 {
        let body = match &self.lookup {
            Lookup::Found(set) if !set.rows.is_empty() => {
                let note = if set.rows.len() > SHOWN {
                    ROW_HEIGHT
                } else {
                    0.0
                };
                rows_height(set) + note
            }
            // Room for two lines of it.
            Lookup::Failed(_) => 2.0 * ROW_HEIGHT,
            Lookup::Loading(_) | Lookup::Found(_) => ROW_HEIGHT,
        };
        2.0 * MARGIN + TITLE_HEIGHT + GAP + body
    }
}

/// The height of the rows shown, their header and their scroll bar.
fn rows_height(set: &ResultSet) -> f32 {
    ROW_HEIGHT * (set.rows.len().min(SHOWN) + 1) as f32 + BAR
}

fn values(set: &ResultSet, row: usize) -> Option<Vec<Option<String>>> {
    let cells = set.rows.row(row)?;
    Some(cells.iter().map(|v| v.map(str::to_owned)).collect())
}

fn names(set: &ResultSet) -> Vec<String> {
    set.columns.iter().map(|c| c.name.clone()).collect()
}

impl Shell {
    /// The foreign keys from `schema.table` whose columns are all among
    /// `names`; `None` while the schema's are loading, or when they failed.
    pub(super) fn keys_from(
        &mut self,
        connection: ConnectionId,
        schema: &str,
        table: &str,
        names: &[String],
    ) -> Option<Vec<ForeignKey>> {
        let entry = (connection, schema.to_owned());
        match self.explorer.foreign_keys.get(&entry) {
            Some(Loadable::Ready(keys)) => Some(shared::keys_of(keys, schema, table, names)),
            Some(Loadable::Idle) | None => {
                self.explorer.foreign_keys.insert(entry, Loadable::Loading);
                self.services
                    .backend
                    .load_foreign_keys(connection, schema.to_owned());
                None
            }
            Some(Loadable::Loading | Loadable::Failed(_)) => None,
        }
    }

    /// Closes the extra row when the row it started from changed, and finds
    /// which columns of the rows it shows link on.
    pub(super) fn sync_reference(&mut self, tab_id: u64) {
        let Some(open) = self.reference.as_ref().filter(|open| open.tab == tab_id) else {
            return;
        };
        let grid = self.tab(tab_id).and_then(|tab| tab.grid());
        if grid.and_then(|grid| values(grid.set(), open.row)).as_ref() != Some(&open.cells) {
            self.reference = None;
            return;
        }
        let connection = open.connection;
        let Some(step) = open.steps.last().filter(|step| step.links.is_empty()) else {
            return;
        };
        let Lookup::Found(set) = &step.lookup else {
            return;
        };
        let (schema, table) = (step.key.ref_schema.clone(), step.key.ref_table.clone());
        let names = names(set);
        let Some(keys) = self.keys_from(connection, &schema, &table, &names) else {
            return;
        };
        if let Some(step) = self
            .reference
            .as_mut()
            .and_then(|open| open.steps.last_mut())
        {
            step.links = link_columns(&keys, &names);
        }
    }

    /// Shows the rows the key at `column` of `row` points at; following the
    /// same key of the same row again closes them.
    pub(super) fn follow_key(&mut self, tab_id: u64, row: usize, column: usize) {
        let Some((connection, keys, names)) = self.foreign_keys(tab_id) else {
            return;
        };
        let open = self.reference.as_ref().is_some_and(|open| {
            open.tab == tab_id
                && open.row == row
                && open
                    .steps
                    .first()
                    .zip(names.get(column))
                    .is_some_and(|(step, name)| step.key.columns.contains(name))
        });
        if open {
            self.reference = None;
            return;
        }
        let Some(set) = self.tab(tab_id).and_then(|tab| Some(tab.grid()?.set())) else {
            return;
        };
        let numeric: Vec<bool> = set.columns.iter().map(|c| c.numeric).collect();
        let Some(cells) = values(set, row) else {
            return;
        };
        let source = Source {
            keys: &keys,
            names: &names,
            numeric: &numeric,
            row: &cells,
        };
        if let Some(step) = self.step(connection, &source, column) {
            self.reference = Some(Followed {
                tab: tab_id,
                connection,
                row,
                cells,
                steps: vec![step],
            });
        }
    }

    /// Follows a key of the rows the extra row shows.
    fn follow_on(&mut self, row: usize, column: usize) {
        let Some(open) = &self.reference else {
            return;
        };
        let connection = open.connection;
        let Some(Step {
            key,
            lookup: Lookup::Found(set),
            ..
        }) = open.steps.last()
        else {
            return;
        };
        let Some(cells) = values(set, row) else {
            return;
        };
        let names = names(set);
        let numeric: Vec<bool> = set.columns.iter().map(|c| c.numeric).collect();
        let (schema, table) = (key.ref_schema.clone(), key.ref_table.clone());
        let Some(keys) = self.keys_from(connection, &schema, &table, &names) else {
            return;
        };
        let source = Source {
            keys: &keys,
            names: &names,
            numeric: &numeric,
            row: &cells,
        };
        if let Some(step) = self.step(connection, &source, column)
            && let Some(open) = &mut self.reference
        {
            open.steps.push(step);
        }
    }

    /// Reads the rows the key `source` has at `column` points at; `None`
    /// when no key takes the column, or the row's key has a NULL.
    fn step(&self, connection: ConnectionId, source: &Source<'_>, column: usize) -> Option<Step> {
        let followed = shared::followed(source, column)?;
        let dialect = self.dialect(connection);
        let lookup = match followed.filter(dialect) {
            Some(filter) => {
                let key = &followed.key;
                let sql = dialect.browse(&key.ref_schema, &key.ref_table, Some(&filter), None);
                let options = ExecOptions {
                    cache: CachePolicy::Use,
                    page: Some(Page {
                        offset: 0,
                        limit: ROWS,
                    }),
                };
                Lookup::Loading(self.services.backend.execute(connection, sql, options))
            }
            None => Lookup::Failed(UNSAFE_VALUE.to_owned()),
        };
        Some(Step {
            key: followed.key,
            values: followed.values,
            lookup,
            links: Vec::new(),
        })
    }

    pub(super) fn awaits_reference(&self, request: RequestId) -> bool {
        self.reference.as_ref().is_some_and(|open| {
            open.steps
                .iter()
                .any(|step| matches!(step.lookup, Lookup::Loading(at) if at == request))
        })
    }

    pub(super) fn reference_read(&mut self, request: RequestId, result: Result<QueryOutput>) {
        let step = self.reference.as_mut().and_then(|open| {
            open.steps
                .iter_mut()
                .find(|step| matches!(step.lookup, Lookup::Loading(at) if at == request))
        });
        if let Some(step) = step {
            step.lookup = match result {
                Ok(mut output) if !output.sets.is_empty() => {
                    Lookup::Found(output.sets.swap_remove(0))
                }
                Ok(_) => Lookup::Failed("The query returned nothing.".to_owned()),
                Err(error) => Lookup::Failed(error.message),
            };
        }
    }

    // ---- view ---------------------------------------------------------

    /// The extra row of tab `tab`'s grid, when a key was followed there: the
    /// row of the data it opens under, its height, and what it shows.
    pub(super) fn reference_panel(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: u64,
    ) -> Option<(usize, f32, Element<Self>)> {
        let open = self.reference.as_ref().filter(|open| open.tab == tab)?;
        let step = open.steps.last()?;
        let theme = cx.theme().clone();
        let dim = theme::dim(&theme);
        let body = match &step.lookup {
            Lookup::Loading(_) => div()
                .gap(8.0)
                .items_center()
                .child(Spinner::new("reference-reading").size(14.0).render(cx))
                .child(text("Reading the referenced row…").text_color(dim)),
            Lookup::Failed(error) => text(error.clone())
                .line_clamp(2)
                .text_color(theme.destructive),
            Lookup::Found(set) if set.rows.is_empty() => {
                text(format!("No row of {} has this key.", step.key.ref_table)).text_color(dim)
            }
            Lookup::Found(set) => rows(open.steps.len() - 1, step, set, &theme),
        };
        let height = step.height();
        let line = || {
            div()
                .absolute()
                .left(0.0)
                .right(0.0)
                .h(1.0)
                .bg(theme.border)
        };
        let shown = div()
            .relative()
            .flex_col()
            .flex_shrink_0()
            .h(height)
            .gap(GAP)
            .px(14.0)
            .py(MARGIN)
            .bg(theme.sidebar)
            // Its keys are not the grid's: Delete would mark rows.
            .on_key_down(|shell: &mut Self, _, _| shell.reference_key = true)
            .child(self.reference_title(cx, open, step))
            .child(body)
            .child(line().top(0.0))
            .child(line().bottom(0.0))
            .child(
                div()
                    .absolute()
                    .left(0.0)
                    .top(0.0)
                    .bottom(0.0)
                    .w(2.0)
                    .bg(theme.primary),
            );
        Some((open.row, height, shown))
    }

    /// The menu of the rows found. It is drawn outside the grid, whose extra
    /// row leaves the window's tree when scrolled out of sight.
    pub(super) fn reference_menu(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        ContextMenu::new(
            "reference-menu",
            &self.reference_menu,
            |shell: &mut Self| &mut shell.reference_menu,
        )
        .items(self.reference_items())
        .render(cx)
    }

    /// `customers › countries`, `id = 1`, the key's name, and the buttons.
    fn reference_title(
        &self,
        cx: &mut RenderCx<'_, Self>,
        open: &Followed,
        step: &Step,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let last = open.steps.len() - 1;
        let mut title = div()
            .h(TITLE_HEIGHT)
            .flex_shrink_0()
            .gap(6.0)
            .items_center()
            .child(icon("key").size(13.0).text_color(theme.link));
        for (depth, followed) in open.steps.iter().enumerate() {
            if depth > 0 {
                title = title.child(icon("chevron-right").size(12.0));
            }
            let name = text(followed.key.ref_table.clone());
            title = title.child(if depth == last {
                name.font_weight(600)
            } else {
                name.id(("reference-crumb", depth))
                    .text_color(theme.link)
                    .cursor_pointer()
                    .on_click(move |shell: &mut Self, _, cx| {
                        if let Some(open) = &mut shell.reference {
                            open.steps.truncate(depth + 1);
                        }
                        cx.notify();
                    })
            });
        }
        let key = &step.key;
        let condition: Vec<String> = key
            .ref_columns
            .iter()
            .zip(&step.values)
            .map(|(column, value)| format!("{column} = {value}"))
            .collect();
        let (connection, schema, table) = (
            open.connection,
            key.ref_schema.clone(),
            key.ref_table.clone(),
        );
        let label = format!("Open {}", key.ref_table);
        let whole = IconButton::new("reference-open", "table")
            .size(ComponentSize::Sm)
            .on_click(move |shell: &mut Self, _, cx| {
                shell.open_data(connection, &schema, &table, None);
                cx.notify();
            });
        let close = IconButton::new("reference-close", "x")
            .size(ComponentSize::Sm)
            .on_click(|shell: &mut Self, _, cx| {
                shell.reference = None;
                cx.notify();
            });
        title
            .child(
                text(condition.join(" AND "))
                    .font_family(CODE_FONT)
                    .text_size(12.0)
                    .text_color(theme.muted_foreground),
            )
            .child(
                text(format!(
                    "via {} ({}) → {}.{} ({})",
                    key.name,
                    key.columns.join(", "),
                    key.ref_schema,
                    key.ref_table,
                    key.ref_columns.join(", ")
                ))
                .line_clamp(1)
                .font_family(CODE_FONT)
                .text_size(10.5)
                .text_color(theme::dim(&theme)),
            )
            .child(div().flex_1())
            .child(self.tipped(whole, "reference-open", label).render(cx))
            .child(self.tipped(close, "reference-close", "Close").render(cx))
    }
}

/// A cell of the rows found, for its menu.
#[derive(Clone)]
pub struct Cell {
    column: String,
    value: Option<String>,
    geometry: bool,
}

impl Shell {
    /// The menu of a cell of the rows a key points at.
    fn reference_items(&self) -> Vec<MenuItem<Self>> {
        let Some(Cell {
            column,
            value,
            geometry,
        }) = self.reference_cell.clone()
        else {
            return Vec::new();
        };
        let copy = |label: &'static str, value: String| {
            MenuItem::action(label, move |shell: &mut Self, cx| {
                shell.copy_text(&value, cx);
            })
            .icon("copy")
        };
        let wkt = value
            .as_deref()
            .filter(|_| geometry)
            .and_then(crate::geometry::wkt);
        value
            .map(|value| copy("Copy value", value))
            .into_iter()
            .chain(wkt.map(|wkt| copy("Copy as WKT", wkt)))
            .chain([copy("Copy column name", column)])
            .collect()
    }
}

/// The rows found, as a small table: the key's columns marked, and the
/// referenced table's own foreign keys as links.
fn rows(
    depth: usize,
    step: &Step,
    set: &ResultSet,
    theme: &higanbana_gpui::Theme,
) -> Element<Shell> {
    let shown = set.rows.len().min(SHOWN);
    let mut table = div();
    for (column, meta) in set.columns.iter().enumerate() {
        let marked = step.key.ref_columns.contains(&meta.name);
        let link = step.links.get(column).copied().unwrap_or(false);
        let cell = || div().h(ROW_HEIGHT).px(8.0).items_center().max_w(320.0);
        let mut cells = div().flex_col().flex_shrink_0().child(
            cell()
                .gap(4.0)
                .children((marked || link).then(|| icon("key").size(11.0).text_color(theme.link)))
                .child(
                    text(meta.name.clone())
                        .font_weight(600)
                        .text_size(12.0)
                        .whitespace_nowrap()
                        .text_color(if marked { theme.link } else { theme.foreground }),
                )
                .children(meta.type_name.clone().map(|kind| {
                    text(kind)
                        .font_family(CODE_FONT)
                        .text_size(10.5)
                        .whitespace_nowrap()
                        .text_color(theme::dim(theme))
                })),
        );
        if marked {
            cells = cells.bg(theme.primary.alpha(0.12));
        }
        for row in 0..shown {
            let value = set.rows.get(row, column).flatten();
            let label = match value {
                Some(value) if Look::of(meta) == Look::Geometry => text(super::grid::one_line(
                    &crate::ui::cells::geometry_text(value),
                )),
                Some(value) => text(super::grid::one_line(value)),
                None => text("NULL")
                    .italic()
                    .text_color(theme.muted_foreground.alpha(0.7)),
            }
            .text_size(12.5)
            .line_clamp(1);
            let held = Cell {
                column: meta.name.clone(),
                value: value.map(str::to_owned),
                geometry: Look::of(meta) == Look::Geometry,
            };
            let cell = cell().on_mouse_down(move |shell: &mut Shell, event, cx| {
                if event.button == higanbana_gpui::gfx::MouseButton::Right {
                    shell.reference_cell = Some(held.clone());
                    shell.reference_menu.open_at(event.position);
                    cx.notify();
                }
            });
            cells = cells.child(cell.child(if link && value.is_some() {
                label
                    .id(("reference-link", row * 4096 + column))
                    .text_color(theme.link)
                    .cursor_pointer()
                    .on_click(move |shell: &mut Shell, _, cx| {
                        shell.follow_on(row, column);
                        cx.notify();
                    })
            } else {
                label
            }));
        }
        table = table.child(cells);
    }
    let more = set.rows.len() - shown;
    let note = (more > 0).then(|| {
        text(format!(
            "{more} more {} — open the table to see them all",
            if more == 1 { "row" } else { "rows" }
        ))
        .text_color(theme::dim(theme))
    });
    div()
        .flex_col()
        .child(
            scroll_xy(("reference-rows", depth))
                .h(rows_height(set))
                .child(table),
        )
        .children(note)
}
