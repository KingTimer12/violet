//! The editor's help: the completion list, tooltips and signatures, and the
//! problems it marks. What to offer and what is wrong are the egui
//! interface's (`ui::assist`, `diagnostics`); this feeds them to the
//! library's `CodeEditor`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

use higanbana_gpui::code::{
    Completion as List, CompletionItem, CompletionKind, CompletionRequest, CompletionTrigger,
    Diagnostic as Mark, HoverInfo, Severity as Level, Signature,
};
use higanbana_gpui::prelude::*;
use violet_app::Event;
use violet_core::{ConnectionId, Language, SqlDialect};

use super::session::Pending;
use super::{Shell, Tab};
use crate::completion::{Completion, History, Item, Kind, Need};
use crate::diagnostics::{self, Diagnostic, Severity};
use crate::hints::Hint;
use crate::ui::assist::{Assist, Source, lists_after_edit};
use crate::ui::hints_flow::request_indexes;
use crate::ui::workspace::error_offset;

/// The list on show, as completion made it.
struct Made {
    tab: u64,
    connection: Option<ConnectionId>,
    cursor: usize,
    completion: Completion,
}

/// What the editors' help keeps between frames.
#[derive(Default)]
pub struct AssistUi {
    /// The editor asks for its list with the shell borrowed to read; what
    /// the list still needs is loaded on the next frame.
    made: RefCell<Option<Made>>,
    /// The items accepted lately, for the ranking.
    history: HashMap<ConnectionId, History>,
    /// The timer that looks at a text once it stands still.
    timer: Pending,
}

/// The characters besides letters that may open or keep the list. Which do
/// is for [`lists_after_edit`] to say.
pub(super) fn triggers(language: Language) -> Vec<char> {
    match language {
        Language::Sql => vec!['.', ' ', '(', ')'],
        Language::Mongodb => vec!['.'],
        Language::Redis => ('!'..='~')
            .filter(|c| !c.is_ascii_alphanumeric() && crate::completion::redis_word(*c))
            .collect(),
    }
}

/// `text` with nothing the library reads as a snippet's stop.
fn literal(text: &str) -> String {
    text.replace('$', "\\$")
}

/// What an item inserts, in the library's snippet syntax: the caret or its
/// placeholder first, then the stops Tab visits.
fn snippet(item: &Item) -> String {
    if item.stops.is_empty() && item.caret_len == 0 && item.caret == item.insert.len() {
        return literal(&item.insert);
    }
    let first = item.caret..item.caret + item.caret_len;
    let visits: Vec<_> = std::iter::once(first)
        .chain(item.stops.iter().cloned())
        .collect();
    // `$0` is the last one visited.
    let last = visits.len() - 1;
    let mut marks: Vec<_> = visits
        .into_iter()
        .enumerate()
        .map(|(at, range)| (range, if at == last { 0 } else { at + 1 }))
        .collect();
    marks.sort_by_key(|(range, number)| (range.start, range.end, *number));
    let mut text = String::new();
    let mut at = 0;
    for (range, number) in marks {
        let Some(before) = item.insert.get(at..range.start) else {
            continue;
        };
        text.push_str(&literal(before));
        let value = &item.insert[range.clone()];
        // A placeholder cannot hold these: the caret goes before it.
        if value.is_empty() || value.contains(['$', '}']) {
            text.push_str(&format!("${{{number}}}{}", literal(value)));
        } else {
            text.push_str(&format!("${{{number}:{value}}}"));
        }
        at = range.end;
    }
    text.push_str(&literal(&item.insert[at..]));
    text
}

fn list_item(item: &Item) -> CompletionItem {
    let kind = match item.kind {
        Kind::Join | Kind::Key => CompletionKind::Key,
        Kind::Column => CompletionKind::Column,
        Kind::Alias => CompletionKind::Variable,
        Kind::Table => CompletionKind::Table,
        Kind::View => CompletionKind::View,
        Kind::Schema => CompletionKind::Schema,
        Kind::Function => CompletionKind::Function,
        Kind::Keyword => CompletionKind::Keyword,
        Kind::Type => CompletionKind::Type,
    };
    CompletionItem::new(item.label.clone(), kind)
        .detail(item.detail.clone())
        .insert(snippet(item))
}

/// The list as the editor shows it; `None` when there is nothing to show.
/// `online` says whether what it lacks can load.
fn list(completion: &Completion, online: bool) -> Option<List> {
    let loading = online && !completion.needs.is_empty();
    if completion.items.is_empty() && !loading {
        return None;
    }
    let mut list = List::new(completion.items.iter().map(list_item).collect());
    // Filtered and ranked already.
    list.filter = false;
    list.range = Some(completion.range.clone());
    list.loading = loading;
    Some(list)
}

/// Where the last run failed, while the text that ran is still in place.
fn run_error(tab: &Tab) -> Option<Mark> {
    let failure = super::ai::failure(tab)?;
    let text = tab.editor.text();
    if !text.get(failure.offset..)?.starts_with(&failure.original) {
        return None;
    }
    let end = failure.offset + failure.original.len();
    let at = error_offset(
        &tab.sent,
        failure.shift,
        failure.offset,
        failure.error.position?,
    )?
    .min(end);
    let rest = text.get(at..end)?;
    let word = rest
        .find(|c: char| !c.is_alphanumeric() && c != '_')
        .unwrap_or(rest.len());
    let range = match rest.chars().next() {
        Some(first) => at..at + word.max(first.len_utf8()),
        // At the end of the statement: its last character.
        None => {
            let last = text[..at].chars().next_back()?;
            at - last.len_utf8()..at
        }
    };
    Some(Mark::error(range, failure.error.message.clone()))
}

impl Shell {
    /// The connection a tab's editor writes for.
    fn assisted(&self, tab: &Tab) -> Option<ConnectionId> {
        tab.connection.or(self.selected)
    }

    pub(super) fn tab_language(&self, tab: &Tab) -> Language {
        self.assisted(tab)
            .map_or(Language::Sql, |id| self.language(id))
    }

    fn with_assist<R>(&self, tab: &Tab, f: impl FnOnce(&Assist<'_>) -> R) -> R {
        let connection = self.assisted(tab);
        Source {
            explorer: &self.explorer,
            connection,
            language: self.tab_language(tab),
            family: connection.map(|id| self.family(id)).unwrap_or_default(),
            dialect: connection
                .and_then(|id| self.profile(id))
                .and_then(|profile| self.services.backend.registry().get(&profile.driver))
                .map_or(SqlDialect::ANSI, |driver| driver.info().dialect),
            case: self.settings.keyword_case,
            history: connection.and_then(|id| self.assist.history.get(&id)),
        }
        .with(f)
    }

    fn online(&self, connection: Option<ConnectionId>) -> bool {
        connection.is_some_and(|id| self.link(id).is_online())
    }

    // ---- what the editor asks -----------------------------------------

    pub(super) fn complete(&self, tab: u64, request: &CompletionRequest<'_>) -> Option<List> {
        self.assist.made.replace(None);
        let tab = self.tab(tab)?;
        if request.trigger != CompletionTrigger::Invoked
            && !lists_after_edit(self.tab_language(tab), request.text, request.cursor)
        {
            return None;
        }
        let connection = self.assisted(tab);
        let completion =
            self.with_assist(tab, |assist| assist.complete(request.text, request.cursor))?;
        let list = list(&completion, self.online(connection))?;
        self.assist.made.replace(Some(Made {
            tab: tab.id,
            connection,
            cursor: request.cursor,
            completion,
        }));
        Some(list)
    }

    pub(super) fn hover(&self, tab: u64, text: &str, offset: usize) -> Option<HoverInfo> {
        let tab = self.tab(tab)?;
        // The problem the cursor is in is not marked, but is still told.
        let problem = self
            .problems(tab)
            .iter()
            .find(|problem| problem.range.contains(&offset))
            .map(|problem| HoverInfo {
                range: problem.range.clone(),
                title: problem.message.clone(),
                detail: String::new(),
            });
        problem.or_else(|| {
            let hover = self.with_assist(tab, |assist| assist.hover(text, offset))?;
            Some(HoverInfo {
                range: hover.range,
                title: hover.title,
                detail: hover.detail,
            })
        })
    }

    pub(super) fn signature(&self, tab: u64, text: &str, cursor: usize) -> Option<Signature> {
        let tab = self.tab(tab)?;
        let found = self.with_assist(tab, |assist| assist.signature(text, cursor))?;
        Some(Signature {
            label: found.label,
            active: found.active,
        })
    }

    /// The text changed: the list starts from its best match again.
    pub(super) fn text_changed(&mut self, tab: u64) {
        if let Some(tab) = self.tab_mut(tab) {
            tab.editor.completion_select(0);
        }
    }

    /// Remembers an accepted item for its connection's ranking.
    pub(super) fn completion_accepted(&mut self, accepted: &CompletionItem) {
        let Some(made) = self.assist.made.take() else {
            return;
        };
        let item = made
            .completion
            .items
            .iter()
            .find(|item| list_item(item) == *accepted);
        if let (Some(connection), Some(item)) = (made.connection, item) {
            self.assist
                .history
                .entry(connection)
                .or_default()
                .accepted(item);
        }
    }

    // ---- problems -----------------------------------------------------

    /// The problems found in a tab's text; only SQL is read for them.
    fn problems<'a>(&self, tab: &'a Tab) -> &'a [Diagnostic] {
        if self.tab_language(tab) == Language::Sql {
            tab.diagnostics.found()
        } else {
            &[]
        }
    }

    /// The problems to mark in a tab: where its last run failed, then what
    /// was found reading it, less what the cursor is in the middle of, then
    /// what may be slow.
    pub(super) fn marks(&self, tab: &Tab) -> Vec<Mark> {
        let caret = tab.editor.caret();
        let found = self
            .problems(tab)
            .iter()
            .filter(|problem| !(problem.range.start <= caret && caret <= problem.range.end))
            .take(200)
            .map(|problem| {
                let level = match problem.severity {
                    Severity::Error => Level::Error,
                    Severity::Warning => Level::Warning,
                };
                Mark::new(problem.range.clone(), level, problem.message.clone())
            });
        let hints = self.hints(tab).iter().take(200).map(|hint| {
            let message = format!("{}: {}", hint.kind.label(), hint.message);
            Mark::new(hint.range.clone(), Level::Info, message)
        });
        run_error(tab)
            .into_iter()
            .chain(found)
            .chain(hints)
            .collect()
    }

    // ---- each frame ---------------------------------------------------

    /// Loads what the list on show lacks, makes it again as that arrives,
    /// and reads the active text for problems once it stands still.
    pub(super) fn assist_step(&mut self) {
        self.follow_language();
        self.refresh_list();
        self.find_problems();
        self.find_hints();
    }

    /// Has the active editor read the language of its connection, which may
    /// have changed or only now be known.
    fn follow_language(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let language = self.tab_language(tab);
        if tab.language != language {
            let tab = &mut self.tabs[self.active];
            tab.language = language;
            let editor = std::mem::take(&mut tab.editor);
            tab.editor = super::lexers::apply(editor, language);
        }
    }

    fn refresh_list(&mut self) {
        let Some(mut made) = self.assist.made.take() else {
            return;
        };
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let (id, cursor) = (tab.id, tab.editor.caret());
        if id != made.tab
            || cursor != made.cursor
            || self.assisted(tab) != made.connection
            || !tab.editor.completion_open()
        {
            if let Some(tab) = self.tab_mut(made.tab) {
                tab.editor.close_completion();
            }
            return;
        }
        let online = self.online(made.connection);
        let again = self.with_assist(tab, |assist| {
            made.completion
                .needs_answered(assist.catalog, assist.keys.as_ref())
                .then(|| assist.complete(tab.editor.text(), cursor))
        });
        if let Some(again) = again {
            let list = again.as_ref().and_then(|again| list(again, online));
            let open = list.is_some();
            if let Some(tab) = self.tab_mut(id) {
                tab.editor.set_completion(list);
            }
            match again {
                Some(again) if open => made.completion = again,
                _ => return,
            }
        }
        if let Some(connection) = made.connection
            && !made.completion.needs.is_empty()
        {
            self.load_needs(connection, made.completion.needs.clone());
        }
        self.assist.made.replace(Some(made));
    }

    fn find_problems(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if self.tab_language(tab) != Language::Sql {
            return;
        }
        let now = Instant::now();
        let tab = &mut self.tabs[self.active];
        if tab.diagnostics.due(tab.editor.text(), now) {
            let tab = &self.tabs[self.active];
            let found = self.with_assist(tab, |assist| {
                diagnostics::diagnose(tab.editor.text(), assist.catalog, &assist.options)
            });
            self.tabs[self.active].diagnostics.store(found, now);
        }
        if self.tabs[self.active].diagnostics.wait(now).is_some()
            && self.assist.timer == Pending::None
        {
            // Only an event can start the timer.
            self.assist.timer = Pending::Asked;
            (self.wake)();
        }
    }

    /// Makes the active text's performance hints again once it stands still,
    /// and loads the indexes and columns they lack.
    fn find_hints(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let Some(connection) = self.assisted(tab) else {
            return;
        };
        if self.tab_language(tab) != Language::Sql || !tab.diagnostics.settled() {
            return;
        }
        let family = self.family(connection);
        let tab = &mut self.tabs[self.active];
        let lacking = tab
            .hints
            .refresh(tab.editor.text(), connection, &self.explorer, family);
        for table in lacking {
            if let Some(request) =
                request_indexes(&self.services.backend, &mut self.explorer, family, &table)
            {
                self.index_requests.insert(request, table.clone());
            }
            let (_, schema, name) = table;
            self.load_needs(connection, vec![Need::Columns(schema, name)]);
        }
    }

    /// The performance hints on a tab's text as it stands.
    fn hints<'a>(&self, tab: &'a Tab) -> &'a [Hint] {
        if self.tab_language(tab) == Language::Sql && self.online(self.assisted(tab)) {
            tab.hints.on(tab.editor.text())
        } else {
            &[]
        }
    }

    /// Starts the timer a frame asked for.
    pub(super) fn schedule_problems(&mut self, cx: &mut EventCx) {
        if self.assist.timer != Pending::Asked {
            return;
        }
        self.assist.timer = Pending::Waiting;
        let wait = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.diagnostics.wait(Instant::now()))
            .unwrap_or_default();
        cx.spawn_timer(wait, |shell: &mut Self, cx| {
            shell.assist.timer = Pending::None;
            cx.notify();
        });
    }

    /// Has the texts read again when `event` changes what the catalog says.
    pub(super) fn catalog_moved(&mut self, event: &Event) {
        if matches!(
            event,
            Event::Connected { .. }
                | Event::Disconnected { .. }
                | Event::Schemas { .. }
                | Event::Objects { .. }
                | Event::Columns { .. }
        ) {
            self.explorer.hint_rev += 1;
            for tab in &mut self.tabs {
                tab.diagnostics.expire();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use higanbana_gpui::code::CodeEditorState;

    use super::*;

    /// What accepting an item leaves in an editor, stop by stop.
    fn insert(item: &Item) -> (String, Vec<String>) {
        let mut editor = CodeEditorState::new();
        let mut list = List::new(vec![list_item(item)]);
        list.filter = false;
        editor.set_completion(Some(list));
        editor.accept_completion().expect("an item");
        let mut stops = vec![editor.selected_text().to_owned()];
        while editor.in_snippet() {
            editor.next_snippet_stop();
            stops.push(editor.selected_text().to_owned());
        }
        stops.push(editor.caret().to_string());
        (editor.text().to_owned(), stops)
    }

    fn offered(sql: &str, label: &str) -> Item {
        let explorer = crate::ui::state::Explorer::default();
        let source = Source {
            explorer: &explorer,
            connection: None,
            language: Language::Sql,
            family: Default::default(),
            dialect: SqlDialect::ANSI,
            case: Default::default(),
            history: None,
        };
        let completion = source.with(|assist| assist.complete(sql, sql.len()));
        let items = completion.expect("a list").items;
        let found = items.into_iter().find(|item| item.label == label);
        found.expect("the item")
    }

    #[test]
    fn stops_survive_the_librarys_syntax() {
        let round = offered("SELECT rou", "round()");
        let (text, stops) = insert(&round);
        assert_eq!(text, "round(number, decimals)");
        assert_eq!(stops, ["number", "decimals", "", "23"]);

        // Text the library would read as stops is kept as it is.
        let mut odd = round;
        odd.insert = "a$1 ${2:x} \\$ end".into();
        (odd.caret, odd.caret_len, odd.stops) = (odd.insert.len(), 0, Vec::new());
        assert_eq!(insert(&odd).0, odd.insert);
        // The caret alone, inside.
        odd.caret = 1;
        let (text, stops) = insert(&odd);
        assert_eq!(
            (text, stops),
            (odd.insert.clone(), vec!["".into(), "1".into()])
        );
    }

    #[test]
    fn a_redis_editor_lists_the_keys_of_its_database() {
        use crate::ui::state::{Explorer, Link};
        let id = ConnectionId::new();
        let mut explorer = Explorer::default();
        let server = violet_core::ServerInfo {
            version: "Redis 7".into(),
            database: "0".into(),
            user: String::new(),
        };
        explorer.links.insert(id, Link::Online(server));
        let complete = |explorer: &Explorer| {
            let source = Source {
                explorer,
                connection: Some(id),
                language: Language::Redis,
                family: Default::default(),
                dialect: SqlDialect::ANSI,
                case: Default::default(),
                history: None,
            };
            source
                .with(|assist| assist.complete("GET user:", 9))
                .expect("a list")
        };
        // Waiting for the keys, the list says so; offline it does not show.
        let waiting = complete(&explorer);
        assert!(list(&waiting, true).is_some_and(|list| list.loading));
        assert!(list(&waiting, false).is_none());
        let key = violet_core::DbObject {
            schema: "0".into(),
            name: "user:1".into(),
            kind: violet_core::ObjectKind::Key,
            comment: None,
            estimated_rows: None,
            subtype: Some("hash".into()),
            detail: None,
        };
        let page = violet_core::EntryPage {
            objects: vec![key],
            next: None,
        };
        explorer.keys_listed(id, "0".into(), "*".into(), false, Ok(page));
        let shown = list(&complete(&explorer), true).expect("a list");
        assert_eq!(
            (shown.items[0].label.as_str(), shown.loading),
            ("user:1", false)
        );

        assert!(triggers(Language::Redis).contains(&':'));
        assert!(lists_after_edit(Language::Redis, "GET user:", 9));
        assert!(!lists_after_edit(Language::Redis, "GET ", 4));
    }
}
