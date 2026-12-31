//! Reading rows: data tabs on one relation, with a filter and a sort; pages
//! of long results; counting them; and reading them again.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use higanbana_gpui::components::{Component, SegmentedControl, SortDir, TooltipState};
use higanbana_gpui::prelude::*;
use violet_app::{CachePolicy, ExecOptions, RequestId};
use violet_core::{
    ConnectionId, DbObject, Dialect as _, ForeignKey, Language, OrderBy, Page, QueryOutput, Result,
};

use super::grid::ResultGrid;
use super::{Link, Outcome, Shell, Tab, error_toast, lexers};
use crate::sql;
use crate::ui::action::RunScope;
use crate::ui::edit_flow::{self, EditTarget, Editing, Found};
use crate::ui::reference;
use crate::ui::state::Loadable;
use crate::ui::workspace::{Count, DataView, Paging, TableView};

/// What Violet puts before a query it sorts.
const SORT_PREFIX: &str = "SELECT * FROM (\n";

/// How a tab reads its rows, and what the user changed in them.
#[derive(Default)]
pub struct Reading {
    /// The relation a data tab shows; `None` for an SQL editor.
    pub view: Option<DataView>,
    /// A data tab's filter as typed.
    pub filter: TextInputState,
    /// Set while the result is read a page at a time.
    pub paging: Option<Paging>,
    /// How the last run was sent, to read it again.
    pub ran: Option<ExecOptions>,
    /// The request running reads the next page: its rows join those shown.
    pub append: bool,
    pub started: Option<Instant>,
    /// How old the rows were when they came from the cache.
    pub cached: Option<Duration>,
    /// The table the rows were read from, when they map back to it.
    pub source: Option<sql::TableRef>,
    /// A query's rows sorted by a column (index, descending), and the query
    /// as written, which the sorted one wraps.
    pub sort: Option<(usize, bool)>,
    pub unsorted: Option<String>,
    /// Cells changed and not written yet, by row and column of the result;
    /// rows past it are the added ones.
    pub edits: BTreeMap<(usize, usize), Option<String>>,
    pub added: usize,
    pub deleted: BTreeSet<usize>,
    /// Reads the rows again on this interval, and when it is next due.
    pub auto_refresh: Option<(Duration, Instant)>,
    /// Whether the rows can change, as of this frame.
    pub editing: Editing,
    /// Per column, whether it is part of a foreign key, as of this frame.
    pub links: Vec<bool>,
    /// Widths the user gave the columns of the last result, by its names.
    widths: Option<(Vec<String>, Vec<f32>)>,
}

impl Reading {
    /// Whether the grid has changes not written yet.
    pub fn has_changes(&self) -> bool {
        !self.edits.is_empty() || self.added > 0 || !self.deleted.is_empty()
    }

    pub fn clear_changes(&mut self) {
        self.edits.clear();
        self.added = 0;
        self.deleted.clear();
    }

    pub const fn target(&self) -> Option<&EditTarget> {
        match &self.editing {
            Editing::On(target) => Some(target),
            Editing::Off(_) | Editing::Loading => None,
        }
    }

    /// Whether the server sorts the rows: those of a relation or of a query
    /// read a page at a time.
    const fn sorted_by_server(&self) -> bool {
        self.view.is_some() || self.paging.is_some()
    }
}

impl Tab {
    pub(super) fn grid(&self) -> Option<&ResultGrid> {
        match &self.outcome {
            Some(Outcome::Rows(grid)) => Some(grid),
            _ => None,
        }
    }

    /// What a cell shows: a change not saved yet, else the server's value.
    pub(super) fn shown(&self, row: usize, column: usize) -> Option<&str> {
        match self.reading.edits.get(&(row, column)) {
            Some(change) => change.as_deref(),
            None => self.grid()?.cell(row, column),
        }
    }

    /// The results the last run gave, the one on show included.
    pub(super) fn result_count(&self) -> usize {
        self.results.len().max(1)
    }

    /// Shows result `index` of the last run.
    pub(super) fn show_result(&mut self, index: usize) {
        if index == self.active_result || index >= self.results.len() {
            return;
        }
        // The one on show leaves its place empty.
        let next = self.results[index].take();
        self.results[self.active_result] = std::mem::replace(&mut self.outcome, next);
        self.active_result = index;
    }
}

/// The answer to a run's statement that returned no rows.
fn answered(set: &violet_core::ResultSet) -> String {
    match (&set.command, set.affected) {
        // A reply such as Redis's `OK`.
        (Some(command), None) => format!("{command} · the command ran"),
        (_, affected) => {
            let affected = usize::try_from(affected.unwrap_or(0)).unwrap_or(usize::MAX);
            format!(
                "Statement executed · {} rows affected",
                crate::ui::workspace::thousands(affected)
            )
        }
    }
}

impl Shell {
    /// Shows a relation's rows, in the tab that already has them if one does.
    pub(super) fn browse(&mut self, id: ConnectionId, object: &DbObject) {
        self.open_data(id, &object.schema, &object.name, object.subtype.as_deref());
    }

    pub(super) fn open_data(
        &mut self,
        id: ConnectionId,
        schema: &str,
        relation: &str,
        subtype: Option<&str>,
    ) {
        let tab = self.table_tab(id, schema, relation, subtype);
        self.show_table(tab, TableView::Data);
    }

    /// Opens what the user picked in the tree: a table on the view they
    /// picked last, anything else on its rows.
    pub(super) fn open_table(&mut self, id: ConnectionId, object: &DbObject) {
        let view = if self.draws(id, &object.schema, &object.name) {
            self.settings.table_view
        } else {
            TableView::Data
        };
        let tab = self.table_tab(id, &object.schema, &object.name, object.subtype.as_deref());
        self.show_table(tab, view);
    }

    /// The tab of a relation, brought forward: the one open, or a new one
    /// with nothing read yet.
    pub(super) fn table_tab(
        &mut self,
        id: ConnectionId,
        schema: &str,
        relation: &str,
        subtype: Option<&str>,
    ) -> u64 {
        let open = self.tabs.iter().find(|tab| {
            tab.connection == Some(id)
                && tab
                    .reading
                    .view
                    .as_ref()
                    .is_some_and(|view| view.schema == schema && view.relation == relation)
        });
        if let Some(tab) = open.map(|tab| tab.id) {
            self.doc_tabs.select(tab);
            self.resync_tabs();
            return tab;
        }
        let mut view = DataView::new(schema.to_owned(), relation.to_owned());
        view.subtype = subtype.map(str::to_owned);
        let id = self.open_tab(Some(id), "");
        // It has no editor to type in.
        self.focus_editor = false;
        if let Some(tab) = self.tab_mut(id) {
            relation.clone_into(&mut tab.title);
            tab.reading.view = Some(view);
        }
        id
    }

    /// Whether `relation` is a table a diagram can show; one of a schema not
    /// listed yet is taken for one.
    fn draws(&self, id: ConnectionId, schema: &str, relation: &str) -> bool {
        self.language(id) == Language::Sql
            && match self.explorer.objects.get(&(id, schema.to_owned())) {
                Some(Loadable::Ready(objects)) => objects
                    .iter()
                    .any(|object| object.name == relation && super::diagram::drawn(object.kind)),
                _ => true,
            }
    }

    /// Shows one face of a table's tab, reading what it needs the first
    /// time: the rows of a table looked at as a diagram are not asked for.
    pub(super) fn show_table(&mut self, tab_id: u64, view: TableView) {
        let waiting = self.queued.contains_key(&tab_id);
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        tab.drawing = view == TableView::Diagram;
        if tab.drawing {
            self.draw_table(tab_id);
        } else if tab.reading.ran.is_none() && tab.running.is_none() && !waiting {
            self.run_data(tab_id, CachePolicy::Use);
        }
    }

    /// Changes between a table's rows and its diagram, where both can show;
    /// the next table opens on the one picked.
    pub(super) fn table_switch(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: &Tab,
        narrow: bool,
    ) -> Option<Element<Self>> {
        let (view, id) = (tab.reading.view.as_ref()?, tab.id);
        if view.subtype.is_some() || !self.draws(tab.connection?, &view.schema, &view.relation) {
            return None;
        }
        let named = |label: &'static str| if narrow { "" } else { label };
        let switch = SegmentedControl::new("table-view", usize::from(tab.shows_diagram()))
            .icon_item("rows", named("Data"))
            .icon_item("workflow", named("Diagram"))
            .on_change(move |shell: &mut Self, index, cx| {
                let view = if index == 1 {
                    TableView::Diagram
                } else {
                    TableView::Data
                };
                shell.show_table(id, view);
                if shell.settings.table_view != view {
                    shell.settings.table_view = view;
                    shell.save_settings();
                }
                cx.notify();
            })
            .render(cx);
        Some(self.tip(
            cx,
            "table-view-tip",
            "The table's rows, or the tables its keys link it to",
            switch,
        ))
    }

    pub(super) fn first_page(&self) -> Page {
        Page {
            offset: 0,
            limit: self.settings.fetch_size.max(1),
        }
    }

    /// Whether the tab has grid changes a new read would drop: the user
    /// saves or discards them first.
    pub(super) fn keeps_edits(&mut self, tab_id: u64) -> bool {
        let pending = self
            .tab(tab_id)
            .is_some_and(|tab| tab.reading.has_changes());
        if pending {
            self.toasts.push(error_toast(
                "The grid's changes are not saved",
                "Save or discard them before reading the rows again.",
            ));
        }
        pending
    }

    /// Reads a data tab's first page with its filter and sort.
    pub(super) fn run_data(&mut self, tab_id: u64, cache: CachePolicy) {
        if self.keeps_edits(tab_id) {
            return;
        }
        let Some(tab) = self.tab(tab_id).filter(|tab| tab.running.is_none()) else {
            return;
        };
        let (Some(connection), Some(view)) = (tab.connection, tab.reading.view.clone()) else {
            return;
        };
        let filter = tab.reading.filter.text().trim().to_owned();
        if !matches!(self.link(connection), Link::Online { .. }) {
            self.queued.insert(tab_id, RunScope::Data);
            self.connect(connection);
            return;
        }
        if view.subtype.is_none() && !sql::is_single_expression(&filter) {
            self.toasts.push(error_toast(
                "The filter must be one condition",
                "Use a WHERE expression such as id > 10 AND name ILIKE 'a%', without ';' or unbalanced brackets.",
            ));
            return;
        }
        let language = self.language(connection);
        let query = match language {
            Language::Redis => {
                violet_lang::redis::browse(view.subtype.as_deref(), &view.relation, Some(&filter))
            }
            _ => self.dialect(connection).browse(
                &view.schema,
                &view.relation,
                Some(&filter),
                view.order.as_ref(),
            ),
        };
        let options = ExecOptions {
            cache,
            page: Some(self.first_page()),
        };
        if let Some(tab) = self.tab_mut(tab_id) {
            if let Some(view) = &mut tab.reading.view {
                view.applied = filter;
            }
            tab.editor = lexers::apply(
                higanbana_gpui::code::CodeEditorState::with_text(&query),
                language,
            );
        }
        self.send(tab_id, connection, query.clone(), options, (0, query));
    }

    /// Empties a data tab's filter and reads all of its rows.
    pub(super) fn clear_filter(&mut self, tab_id: u64) {
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        tab.reading.filter.set_text("");
        if tab
            .reading
            .view
            .as_ref()
            .is_some_and(|view| !view.applied.is_empty())
        {
            self.run_data(tab_id, CachePolicy::Use);
        }
    }

    /// Notes what a run that starts now will show. A run that does not add
    /// to the rows drops the changes made to them.
    pub(super) fn begin_reading(tab: &mut Tab, options: ExecOptions) {
        let widths = tab.grid().and_then(|grid| {
            let widths = grid.state.widths();
            (!widths.is_empty()).then(|| (grid.names(), widths.to_vec()))
        });
        let reading = &mut tab.reading;
        if widths.is_some() {
            reading.widths = widths;
        }
        reading.clear_changes();
        reading.cached = None;
        reading.source = match &reading.view {
            Some(view) => {
                let quoted = |text: &str| sql::Name {
                    text: text.to_owned(),
                    quoted: true,
                };
                Some(sql::TableRef {
                    schema: Some(quoted(&view.schema)),
                    name: quoted(&view.relation),
                })
            }
            // A sorted query wraps the one written, which is the one that
            // tells the table.
            None => sql::single_table_select(reading.unsorted.as_deref().unwrap_or(&tab.sent)),
        };
        reading.paging = options.page.map(|_| Paging {
            base: tab.sent.clone(),
            options,
            loaded: 0,
            has_more: false,
            total: None,
        });
        reading.ran = Some(options);
    }

    /// Reads the next page of a paged result, or all that remains up to the
    /// row limit.
    pub(super) fn fetch_more(&mut self, tab_id: u64, all: bool) {
        let max_rows = self.services.backend.max_rows() as u64;
        let fetch_size = self.settings.fetch_size.max(1);
        let Some(tab) = self.tab(tab_id).filter(|tab| tab.running.is_none()) else {
            return;
        };
        let (Some(connection), Some(paging)) = (tab.connection, &tab.reading.paging) else {
            return;
        };
        if !paging.has_more {
            return;
        }
        // Added rows follow the result's: more rows would land among them.
        if tab.reading.added > 0 {
            self.toasts.push(error_toast(
                "The added rows are not saved",
                "Save or discard them before reading more rows.",
            ));
            return;
        }
        let left = max_rows.saturating_sub(paging.loaded);
        let limit = if all { left } else { fetch_size.min(left) };
        if limit == 0 {
            return;
        }
        let options = ExecOptions {
            page: Some(Page {
                offset: paging.loaded,
                limit,
            }),
            ..paging.options
        };
        let (sent, schema) = (tab.sent.clone(), tab.schema());
        let control = sql::transaction_control(&sent);
        let request = self
            .services
            .backend
            .execute_script(connection, schema, sent, options, control);
        self.requests.insert(request, tab_id);
        if let Some(tab) = self.tab_mut(tab_id) {
            tab.running = Some(request);
            tab.reading.append = true;
            tab.reading.started = Some(Instant::now());
        }
    }

    /// Counts every row of a paged result.
    pub(super) fn count_rows(&mut self, tab_id: u64) {
        let Some(tab) = self.tab(tab_id) else {
            return;
        };
        let (Some(connection), Some(paging)) = (tab.connection, &tab.reading.paging) else {
            return;
        };
        if matches!(paging.total, Some(Count::Running(_))) {
            return;
        }
        let request = self
            .services
            .backend
            .count(connection, tab.schema(), paging.base.clone());
        if let Some(paging) = self
            .tab_mut(tab_id)
            .and_then(|tab| tab.reading.paging.as_mut())
        {
            paging.total = Some(Count::Running(request));
        }
    }

    pub(super) fn counted(&mut self, request: RequestId, result: Result<u64>) {
        let paging = self
            .tabs
            .iter_mut()
            .filter_map(|tab| tab.reading.paging.as_mut())
            .find(|paging| matches!(paging.total, Some(Count::Running(at)) if at == request));
        if let Some(paging) = paging {
            paging.total = Some(match result {
                Ok(count) => Count::Done(count),
                Err(error) => Count::Failed(error.message),
            });
        }
    }

    /// Reads a tab's rows again from the server. What writes runs again
    /// only from the editor.
    pub(super) fn refresh_rows(&mut self, tab_id: u64) {
        if self.keeps_edits(tab_id) {
            return;
        }
        let Some(tab) = self.tab(tab_id) else {
            return;
        };
        if tab.reading.view.is_some() {
            self.run_data(tab_id, CachePolicy::Refresh);
            return;
        }
        let (Some(connection), Some(options)) = (tab.connection, tab.reading.ran) else {
            return;
        };
        if tab.running.is_some() || !self.link(connection).is_online() {
            return;
        }
        let language = self.language(connection);
        let (sent, origin) = (tab.sent.clone(), tab.origin.clone());
        let reads = match language {
            Language::Sql => sql::plan(&sent).reads_only,
            _ => options.cache != CachePolicy::Off,
        };
        if !reads {
            self.info("Not run again: it changes data. Run it from the editor.");
            return;
        }
        if !crate::lang::dangers(language, &sent).is_empty() {
            self.toasts.push(error_toast(
                "Not run again",
                "It changes every row of a table. Run it from the editor to confirm it.",
            ));
            return;
        }
        let options = ExecOptions {
            cache: match options.cache {
                CachePolicy::Off => CachePolicy::Off,
                CachePolicy::Use | CachePolicy::Refresh => CachePolicy::Refresh,
            },
            page: options.page.map(|_| self.first_page()),
        };
        self.send(tab_id, connection, sent, options, origin);
    }

    /// A click on a column's heading. The server sorts what it pages; rows
    /// all read are sorted here.
    pub(super) fn sort_results(&mut self, tab_id: u64, sort: Option<(usize, SortDir)>) {
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        if !tab.reading.sorted_by_server() {
            if let Some(Outcome::Rows(grid)) = &mut tab.outcome {
                grid.sort(sort);
            }
            return;
        }
        // The next frame puts the arrow back when this is refused.
        if self.keeps_edits(tab_id) {
            return;
        }
        let Some(tab) = self.tab_mut(tab_id).filter(|tab| tab.running.is_none()) else {
            return;
        };
        if tab.reading.view.is_some() {
            let name = |column: usize| tab.grid()?.names().into_iter().nth(column);
            let order = sort.and_then(|(column, dir)| {
                Some(OrderBy {
                    column: name(column)?,
                    descending: dir == SortDir::Desc,
                })
            });
            if let Some(view) = &mut tab.reading.view {
                view.order = order;
            }
            self.run_data(tab_id, CachePolicy::Use);
            return;
        }
        let (Some(connection), Some(paging)) = (tab.connection, &tab.reading.paging) else {
            return;
        };
        let base = tab
            .reading
            .unsorted
            .clone()
            .unwrap_or_else(|| paging.base.clone());
        // By position, which holds even when two columns share a name.
        let query = match sort {
            Some((column, dir)) => format!(
                "{SORT_PREFIX}{base}\n) AS violet_sorted\nORDER BY {} {}",
                column + 1,
                if dir == SortDir::Desc { "DESC" } else { "ASC" }
            ),
            None => base.clone(),
        };
        tab.reading.sort = sort.map(|(column, dir)| (column, dir == SortDir::Desc));
        tab.reading.unsorted = sort.is_some().then_some(base);
        let origin = tab.origin.clone();
        let options = ExecOptions {
            cache: CachePolicy::Use,
            page: Some(self.first_page()),
        };
        self.send(tab_id, connection, query, options, origin);
    }

    /// The rows a run read, or the page that joins those shown.
    pub(super) fn run_finished(&mut self, tab_id: u64, result: Result<QueryOutput>) {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return;
        };
        tab.running = None;
        let append = std::mem::take(&mut tab.reading.append);
        if let Ok(output) = &result
            && let Some(page) = output.page
            && let Some(paging) = &mut tab.reading.paging
        {
            let fetched = output.sets.first().map_or(0, |set| set.rows.len());
            paging.loaded = page.offset + fetched as u64;
            paging.has_more = page.has_more;
        }
        if append && tab.grid().is_some() {
            match result {
                Ok(output) => {
                    tab.reading.cached = output.cached;
                    if let (Some(Outcome::Rows(grid)), Some(next)) =
                        (&mut tab.outcome, output.sets.first())
                    {
                        grid.append(next, output.elapsed);
                    }
                }
                // The rows read before stay.
                Err(error) => {
                    self.toasts.push(error_toast(
                        "The next rows could not be read",
                        error.message,
                    ));
                }
            }
            return;
        }
        // Runs from editors go to the history; pages and data tabs do not.
        if tab.reading.view.is_none() {
            let (connection, sql) = (tab.connection, tab.sent.clone());
            let started = tab.reading.started;
            let elapsed = result.as_ref().map_or_else(
                |_| started.map_or(Duration::ZERO, |at| at.elapsed()),
                |output| output.elapsed,
            );
            let language = connection.map_or(Language::Sql, |id| self.language(id));
            self.record(&super::history::Ran {
                connection,
                language,
                sql: &sql,
                elapsed,
                result: result.as_ref(),
            });
        }
        if let Err(error) = &result
            && let Some(id) = self.tab(tab_id).and_then(|tab| tab.connection)
        {
            self.lost(id, error);
        }
        self.time_run(tab_id);
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return;
        };
        tab.measured = result.as_ref().ok().map(|output| {
            let rows = crate::ui::revisions_flow::row_count(output);
            let explain = crate::plan::is_explain(&tab.sent);
            (output.elapsed, rows.filter(|_| !explain))
        });
        tab.results.clear();
        tab.active_result = 0;
        let language = tab
            .connection
            .and_then(|id| self.services.backend.language(id))
            .unwrap_or(Language::Sql);
        let ddl = tab.connection.filter(|_| {
            crate::ui::catalog_flow::run_reloads_catalog(language, &tab.sent, result.is_ok())
        });
        tab.outcome = Some(match result {
            Err(error) => Outcome::Failed(error),
            Ok(mut output) => {
                // A key's profile is four answers: show it as one.
                if tab.sent.starts_with("TYPE ")
                    && language == Language::Redis
                    && let Some(report) = crate::lang::redis_profile_report(&output.sets)
                {
                    output.sets = vec![report];
                }
                tab.keep_plan(&output.sets);
                tab.reading.cached = output.cached;
                // The last result with rows shows: usually what was asked.
                tab.active_result = output
                    .sets
                    .iter()
                    .rposition(violet_core::ResultSet::has_rows)
                    .unwrap_or(0);
                let elapsed = output.elapsed;
                tab.results = output
                    .sets
                    .into_iter()
                    .map(|set| {
                        Some(if set.has_rows() {
                            let mut grid = ResultGrid::new(set, elapsed);
                            if let Some((names, widths)) = &tab.reading.widths
                                && *names == grid.names()
                            {
                                grid.state.set_widths(widths.clone());
                            }
                            Outcome::Rows(Box::new(grid))
                        } else {
                            Outcome::Done(answered(&set))
                        })
                    })
                    .collect();
                tab.results
                    .get_mut(tab.active_result)
                    .and_then(Option::take)
                    .unwrap_or_else(|| Outcome::Done("The statement returned nothing.".into()))
            }
        });
        // DDL that ran leaves the loaded catalog behind.
        if let Some(id) = ddl
            && self.link(id).is_online()
        {
            self.refresh_connection(id);
        }
    }

    // ---- what the rows allow ------------------------------------------

    /// Works out, for the active tab's frame, whether its rows can change,
    /// which columns link to other tables and which one sorts them. Loads
    /// what of the catalog is missing to tell.
    pub(super) fn sync_reading(&mut self) {
        let Some(tab_id) = self.tabs.get(self.active).map(|tab| tab.id) else {
            return;
        };
        let editing = self.editing(tab_id);
        let links = self
            .foreign_keys(tab_id)
            .map(|(_, keys, names)| reference::link_columns(&keys, &names))
            .unwrap_or_default();
        self.sync_reference(tab_id);
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        tab.reading.editing = editing;
        tab.reading.links = links;
        if tab.reading.sorted_by_server()
            && let Some(Outcome::Rows(grid)) = &mut tab.outcome
        {
            let sort = match &tab.reading.view {
                Some(view) => view.order.as_ref().and_then(|order| {
                    let column = grid.names().iter().position(|name| *name == order.column)?;
                    Some((column, order.descending))
                }),
                None => tab.reading.sort,
            };
            grid.state.sort = sort.map(|(column, descending)| {
                (
                    column,
                    if descending {
                        SortDir::Desc
                    } else {
                        SortDir::Asc
                    },
                )
            });
        }
    }

    /// The table a tab's rows map back to, listing what the catalog lacks.
    fn table_of(&mut self, tab_id: u64) -> Option<(ConnectionId, Found)> {
        let tab = self.tab(tab_id)?;
        let (connection, source) = (tab.connection?, tab.reading.source.clone()?);
        let path = self
            .explorer
            .search_path(connection, self.family(connection));
        let (found, lacking) = edit_flow::find_table(&self.explorer, connection, path, &source);
        for schema in lacking {
            self.load_objects(connection, schema);
        }
        Some((connection, found))
    }

    /// Whether the rows on show can be edited.
    fn editing(&mut self, tab_id: u64) -> Editing {
        let Some(tab) = self.tab(tab_id) else {
            return Editing::default();
        };
        let (Some(grid), Some(connection)) = (tab.grid(), tab.connection) else {
            return Editing::default();
        };
        if tab.result_count() > 1 || tab.running.is_some() {
            return Editing::default();
        }
        if self
            .applying
            .values()
            .any(|applying| applying.tab == tab_id)
        {
            return Editing::off("Saving changes…");
        }
        let online = self.link(connection).is_online();
        if let Some(view) = &tab.reading.view
            && let Some(subtype) = &view.subtype
        {
            return if online {
                edit_flow::key_target(&view.schema, &view.relation, subtype, grid.set())
            } else {
                Editing::off("Not connected")
            };
        }
        if tab.reading.source.is_none() {
            return Editing::off(edit_flow::NOT_ONE_TABLE);
        }
        if !online {
            return Editing::off("Not connected");
        }
        let names = grid.names();
        let (schema, relation) = match self.table_of(tab_id) {
            Some((_, Found::Table(schema, relation))) => (schema, relation),
            Some((_, Found::Loading)) => return Editing::Loading,
            Some((_, Found::NotTable)) => return Editing::off(edit_flow::NOT_TABLE),
            Some((_, Found::Missing)) | None => return Editing::off(edit_flow::NOT_FOUND),
        };
        let key = (connection, schema.clone(), relation.clone());
        match self.explorer.columns.get(&key) {
            Some(Loadable::Ready(columns)) => edit_flow::target(schema, relation, columns, &names),
            Some(Loadable::Failed(error)) => Editing::Off(error.clone()),
            Some(Loadable::Loading) => Editing::Loading,
            Some(Loadable::Idle) | None => {
                self.load_columns(connection, &schema, &relation);
                Editing::Loading
            }
        }
    }

    /// The connection, the foreign keys of the tab's rows and their column
    /// names; `None` when they have none, or while the catalog loads.
    pub(super) fn foreign_keys(
        &mut self,
        tab_id: u64,
    ) -> Option<(ConnectionId, Vec<ForeignKey>, Vec<String>)> {
        let tab = self.tab(tab_id)?;
        if tab.running.is_some() && !tab.reading.append {
            return None;
        }
        let names = tab.grid()?.names();
        if !self.link(tab.connection?).is_online() {
            return None;
        }
        let (connection, Found::Table(schema, table)) = self.table_of(tab_id)? else {
            return None;
        };
        let keys = self.keys_from(connection, &schema, &table, &names)?;
        (!keys.is_empty()).then_some((connection, keys, names))
    }

    // ---- again and again ----------------------------------------------

    /// Reads a tab again every `every`, or no more.
    pub(super) fn set_auto_refresh(
        &mut self,
        tab_id: u64,
        every: Option<Duration>,
        cx: &mut EventCx,
    ) {
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        tab.reading.auto_refresh = every.map(|every| (every, Instant::now() + every));
        if let Some(every) = every {
            cx.spawn_timer(every, move |shell: &mut Self, cx| {
                shell.auto_refresh(tab_id, every, cx);
            });
        }
    }

    /// An interval passed: reads the rows again unless it was changed or a
    /// cell was, and waits for the next.
    fn auto_refresh(&mut self, tab_id: u64, every: Duration, cx: &mut EventCx) {
        let now = Instant::now();
        let Some(tab) = self.tab_mut(tab_id) else {
            return;
        };
        let Some((current, due)) = &mut tab.reading.auto_refresh else {
            return;
        };
        // Changed since: the new interval has a timer of its own.
        if *current != every || *due > now + Duration::from_millis(50) {
            return;
        }
        *due = now + every;
        let ready = tab.running.is_none() && !tab.reading.has_changes();
        let connection = tab.connection;
        if ready && connection.is_some_and(|id| self.link(id).is_online()) {
            self.refresh_rows(tab_id);
        }
        cx.spawn_timer(every, move |shell: &mut Self, cx| {
            shell.auto_refresh(tab_id, every, cx);
        });
        cx.notify();
    }
}

impl Tab {
    /// The schema a key-value store's data tab reads in, whatever the
    /// session selected.
    pub(super) fn schema(&self) -> Option<String> {
        self.reading.view.as_ref().map(|view| view.schema.clone())
    }
}

/// The hints of buttons that only have an icon, by button.
pub type Tips = HashMap<(&'static str, usize), TooltipState>;
