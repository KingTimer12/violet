//! Running an editor: the statement under the cursor or the whole script,
//! explained or not, after a look at writes that touch every row.

use higanbana_gpui::components::{Component, ConfirmDialog, Toast, ToastTone};
use higanbana_gpui::prelude::*;
use violet_app::{CachePolicy, ExecOptions};
use violet_core::{ConnectionId, Language, ResultSet};

use super::{Link, Shell, error_toast};
use crate::dialect::Family;
use crate::plan::Plan;
use crate::sql;
use crate::ui::action::RunScope;
use crate::ui::plan_view::View as PlanView;
use crate::ui::workspace::PlanRun;

/// Plans kept per tab, to compare.
const PLAN_RUNS: usize = 8;

/// Writes without a `WHERE` waiting for the user's word.
pub struct RunReview {
    tab: u64,
    scope: RunScope,
    writes: Vec<String>,
    language: Language,
}

impl Shell {
    pub(super) fn info(&mut self, message: impl Into<String>) {
        self.toasts
            .push(Toast::new(message.into()).tone(ToastTone::Info));
    }

    /// Puts `text` on the clipboard, and says so.
    pub(super) fn copy_text(&mut self, text: &str, cx: &mut EventCx) {
        cx.clipboard_set_text(text);
        self.toasts.push_success("Copied to clipboard");
    }

    /// The connection of the tab in front, else the one last picked.
    pub(super) fn front_connection(&self) -> Option<ConnectionId> {
        self.tabs
            .get(self.active)
            .and_then(|tab| tab.connection)
            .or(self.selected)
    }

    pub(super) fn language(&self, id: ConnectionId) -> Language {
        self.services.backend.language(id).unwrap_or_else(|| {
            // Not connected: what its driver is known to speak.
            self.profile(id)
                .and_then(|profile| self.services.backend.registry().get(&profile.driver))
                .map_or(Language::Sql, |driver| driver.info().language)
        })
    }

    pub(super) fn family(&self, id: ConnectionId) -> Family {
        // A session on another database has its connection's driver.
        let saved = self
            .explorer
            .opened
            .get(&id)
            .map_or(id, |(parent, _)| *parent);
        (self.services.profiles.get(saved)).map_or_else(Family::default, |profile| {
            Family::of(profile.driver.as_str())
        })
    }

    pub(super) fn run_active(&mut self, scope: RunScope) {
        if let Some(id) = self.tabs.get(self.active).map(|tab| tab.id) {
            self.run_tab(id, scope, false);
        }
    }

    /// Runs tab `tab_id`: its selection, else what `scope` says.
    /// `confirmed` skips the look at writes that touch every row.
    pub(super) fn run_tab(&mut self, tab_id: u64, scope: RunScope, confirmed: bool) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        // Rows asked for before the connection opened are read all the same,
        // whichever face of the table shows by then.
        if tab.shows_diagram() && (scope != RunScope::Data || tab.reading.view.is_none()) {
            return;
        }
        if tab.reading.view.is_some() {
            // A data tab has no statement of its own to explain.
            if matches!(scope, RunScope::Explain | RunScope::ExplainAnalyze) {
                self.info("Open the query in an editor to explain it");
            } else {
                self.run_data(tab_id, CachePolicy::Use);
            }
            return;
        }
        if tab.running.is_some() {
            return;
        }
        if tab.editor.text().trim().is_empty() {
            self.info("Nothing to run");
            return;
        }
        // Its rows would go, and the changes made to them.
        if self.keeps_edits(tab_id) {
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        let Some(connection) = tab.connection.or(self.selected) else {
            self.toasts.push(error_toast(
                "No connection",
                "Pick a connection in the sidebar first.",
            ));
            return;
        };
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.connection = Some(connection);
        }
        if !matches!(self.link(connection), Link::Online { .. }) {
            self.queued.insert(tab_id, scope);
            self.connect(connection);
            return;
        }
        let language = self.language(connection);
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        let source = tab.editor.text();
        let range = match scope {
            RunScope::Script | RunScope::Data => 0..source.len(),
            _ if tab.editor.has_selection() => tab.editor.selection(),
            _ => crate::lang::statement_at(language, source, tab.editor.caret()).unwrap_or(0..0),
        };
        let picked = source.get(range.clone()).unwrap_or_default();
        let at = range.start + (picked.len() - picked.trim_start().len());
        let text = picked.trim().to_owned();
        if text.is_empty() {
            self.info("Nothing to run");
            return;
        }
        if matches!(scope, RunScope::Explain | RunScope::ExplainAnalyze) {
            let analyze = scope == RunScope::ExplainAnalyze;
            if language == Language::Sql {
                self.explain(tab_id, connection, &text, at, analyze);
            } else {
                self.explain_other(tab_id, connection, language, (at, &text), analyze);
            }
            return;
        }
        if !confirmed {
            let writes = crate::lang::dangers(language, &text);
            if !writes.is_empty() {
                self.run_review = Some(RunReview {
                    tab: tab_id,
                    scope,
                    writes,
                    language,
                });
                return;
            }
        }
        // A new run starts unsorted.
        if let Some(tab) = self.tab_mut(tab_id) {
            tab.reading.sort = None;
            tab.reading.unsorted = None;
        }
        // Commands run as written; SQL reads may come from the cache, and a
        // single query is read a page at a time.
        let (sent, options) = if language == Language::Sql {
            let plan = sql::plan(&text);
            let cache = if plan.cacheable {
                CachePolicy::Use
            } else {
                CachePolicy::Off
            };
            let page = plan.pageable.is_some().then(|| self.first_page());
            let sent = plan.pageable.unwrap_or_else(|| text.clone());
            (sent, ExecOptions { cache, page })
        } else {
            (text.clone(), ExecOptions::WRITE)
        };
        self.send(tab_id, connection, sent, options, (at, text));
    }

    /// Runs one statement under `EXPLAIN`, or `EXPLAIN ANALYZE` when it only
    /// reads or what it writes can be rolled back: analysing runs it.
    fn explain(
        &mut self,
        tab_id: u64,
        connection: ConnectionId,
        text: &str,
        at: usize,
        analyze: bool,
    ) {
        if sql::statements(text).len() != 1 {
            self.info("Explain one statement at a time: select it, or put the cursor in it");
            return;
        }
        let statement = text.trim_end().trim_end_matches(';').trim_end();
        let family = self.family(connection);
        let mut options = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.explain)
            .unwrap_or_default();
        options.analyze = analyze;
        let reads_only = sql::plan(text).reads_only;
        let rolled_back = analyze
            && !reads_only
            && sql::is_row_write(text)
            && family
                .explain_rolled_back(statement, &options, false)
                .is_some();
        if analyze && !rolled_back && !reads_only {
            self.toasts.push(error_toast(
                "EXPLAIN ANALYZE runs the statement",
                "Violet only analyses statements that read, or writes it can roll back (Postgres and MySQL). Use Explain to see the plan of one that writes.",
            ));
            return;
        }
        if analyze && family == Family::Sqlite {
            self.info("SQLite has no EXPLAIN ANALYZE; Explain shows its query plan");
            return;
        }
        let sent = if rolled_back {
            let open = self.explorer.transaction(connection).open;
            family.explain_rolled_back(statement, &options, open)
        } else {
            family.explain_tree(statement, &options)
        }
        .or_else(|| {
            self.services
                .backend
                .explain_sql(connection, statement, analyze)
        });
        match sent {
            Some(sent) => self.send(tab_id, connection, sent, REREAD, (at, text.to_owned())),
            None => self.info("This database has no EXPLAIN that Violet knows"),
        }
    }

    /// MongoDB's `explain()`, or what a Redis command's key weighs.
    fn explain_other(
        &mut self,
        tab_id: u64,
        connection: ConnectionId,
        language: Language,
        (at, text): (usize, &str),
        analyze: bool,
    ) {
        match crate::lang::explain_script(language, text, analyze) {
            Ok(sent) => {
                if analyze && language == Language::Mongodb && crate::mongo::plans_only(text) {
                    self.info("MongoDB analyzes reads only; this shows the planner's choice");
                }
                self.send(
                    tab_id,
                    connection,
                    sent,
                    ExecOptions::WRITE,
                    (at, text.to_owned()),
                );
            }
            Err(reason) => self.info(reason),
        }
    }

    /// Sends `sql`, made from the editor's text at `origin`.
    pub(super) fn send(
        &mut self,
        tab_id: u64,
        connection: ConnectionId,
        sql: String,
        options: ExecOptions,
        origin: (usize, String),
    ) {
        // Transaction statements the user wrote are followed, not doubled.
        let control = sql::transaction_control(&sql);
        // A key-value store's data tab reads its own database.
        let schema = self.tab(tab_id).and_then(super::Tab::schema);
        let request =
            self.services
                .backend
                .execute_script(connection, schema, sql.clone(), options, control);
        self.requests.insert(request, tab_id);
        if crate::plan::is_explain(&sql) {
            self.explains.insert(request, (connection, sql.clone()));
        }
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.running = Some(request);
            tab.sent = sql;
            tab.origin = origin;
            tab.measured = None;
            Self::begin_reading(tab, options);
            tab.reading.append = false;
            tab.reading.started = Some(std::time::Instant::now());
            tab.outcome = None;
            tab.results.clear();
            tab.active_result = 0;
            tab.plan = None;
            tab.flame_hover = None;
        }
    }

    pub(super) fn cancel_run(&mut self, tab_id: u64) {
        self.queued.remove(&tab_id);
        if let Some(request) = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .and_then(|tab| tab.running)
        {
            self.services.backend.cancel(request);
            if let Some(tab) = self.tab_mut(tab_id) {
                tab.cancelling = Some(request);
            }
        }
    }

    /// Formats the selection, or the whole editor.
    pub(super) fn format_tab(&mut self, tab_id: u64) {
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        let connection = tab.connection.or(self.selected);
        if connection.is_some_and(|id| self.language(id) != Language::Sql) {
            self.info("Only SQL can be formatted");
            return;
        }
        let family = connection.map_or_else(Family::default, |id| self.family(id));
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return;
        };
        let selected = tab.editor.has_selection();
        let range = if selected {
            tab.editor.selection()
        } else {
            0..tab.editor.text().len()
        };
        let source = &tab.editor.text()[range.clone()];
        match crate::format::format(source, family) {
            Ok(formatted) if formatted == source => {}
            Ok(formatted) => {
                tab.editor.replace_range(range.clone(), &formatted);
                if selected {
                    tab.editor
                        .set_selection(range.start..range.start + formatted.len());
                } else {
                    tab.editor.set_caret(0, false);
                }
            }
            Err(refused) => {
                let why = match refused {
                    crate::format::Refused::Backslash => {
                        "A string escapes a quote with a backslash, which the formatter does not read."
                    }
                    crate::format::Refused::Changed => {
                        "Formatting would change more than spacing here."
                    }
                };
                self.toasts
                    .push(error_toast("The SQL was not formatted", why));
            }
        }
    }

    pub(super) fn run_review_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let Some(review) = &self.run_review else {
            return ConfirmDialog::new("run-review", false).render(cx);
        };
        let (title, why) = match review.language {
            Language::Redis => (
                "Run these commands?",
                "They can lose data or stall the server for everyone:",
            ),
            _ => (
                "Change every row?",
                "These statements have no WHERE, so they change or delete every row of their table:",
            ),
        };
        ConfirmDialog::new("run-review", true)
            .title(title)
            .text(format!("{why}\n\n{}", review.writes.join("\n")))
            .labels("Run anyway", "Cancel")
            .destructive(true)
            .on_confirm(|shell: &mut Self, _, cx| {
                if let Some(review) = shell.run_review.take() {
                    shell.run_tab(review.tab, review.scope, true);
                }
                cx.notify();
            })
            .on_cancel(|shell: &mut Self, _, cx| {
                shell.run_review = None;
                cx.notify();
            })
            .render(cx)
    }
}

/// Reads again rather than from the cache.
pub const REREAD: ExecOptions = ExecOptions {
    cache: CachePolicy::Refresh,
    page: None,
};

impl super::Tab {
    /// Keeps the plan of an explain that just ran, to show and to compare.
    pub(super) fn keep_plan(&mut self, sets: &[ResultSet]) {
        self.plan = None;
        if !crate::plan::is_explain(&self.sent) {
            return;
        }
        let Some(plan) = sets.iter().rev().find_map(Plan::from_result) else {
            return;
        };
        self.plan_runs.push(PlanRun {
            sql: self.sent.clone(),
            plan: plan.clone(),
        });
        if self.plan_runs.len() > PLAN_RUNS {
            self.plan_runs.remove(0);
        }
        self.plan = Some(plan);
        if self.plan_view == PlanView::Compare && self.previous_plan().is_none() {
            self.plan_view = PlanView::Tree;
        }
    }

    /// The plan of the same statement before the one on show.
    pub(super) fn previous_plan(&self) -> Option<&Plan> {
        crate::ui::workspace::previous_plan(&self.plan_runs)
    }
}
