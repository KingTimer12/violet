//! Hints on a query's performance: refreshed as the text or the catalog
//! changes, and the indexes they need read on demand.

use violet_app::{Backend, CachePolicy, ExecOptions, RequestId};
use violet_core::{ConnectionId, Language, QueryOutput, Result};

use super::VioletApp;
use super::action::Action;
use super::state::{ConnectionFacts, Explorer, Loadable, RelationKey};
use super::workspace::QueryTab;
use crate::dialect::Family;
use crate::hints::{self, Hint};

/// A text's hints, and what they were made from.
#[derive(Default)]
pub struct Hints {
    connection: Option<ConnectionId>,
    text: String,
    revision: u64,
    pub list: Vec<Hint>,
}

impl Hints {
    /// Makes the hints again when the text, its connection or the catalog
    /// changed. Returns the tables whose indexes and columns would tell
    /// more, loaded or not.
    pub fn refresh(
        &mut self,
        text: &str,
        connection: ConnectionId,
        explorer: &Explorer,
        family: Family,
    ) -> Vec<RelationKey> {
        let revision = explorer.hint_rev;
        if !explorer.link(connection).is_online()
            || (self.connection == Some(connection)
                && self.text == text
                && self.revision == revision)
        {
            return Vec::new();
        }
        let facts = ConnectionFacts {
            explorer,
            id: connection,
            family,
        };
        let analysis = hints::analyze(text, &facts);
        *self = Self {
            connection: Some(connection),
            text: text.to_owned(),
            revision,
            list: analysis.hints,
        };
        analysis
            .missing
            .iter()
            .map(|table| {
                let (schema, name) = facts.resolve(table);
                (connection, schema, name)
            })
            .collect()
    }

    /// The hints on `text`; none when they were made from another.
    #[cfg(feature = "gpui")]
    pub fn on(&self, text: &str) -> &[Hint] {
        if self.text == text { &self.list } else { &[] }
    }
}

/// Asks for a table's indexes, unless they are read or on their way.
pub fn request_indexes(
    backend: &Backend,
    explorer: &mut Explorer,
    family: Family,
    table: &RelationKey,
) -> Option<RequestId> {
    if explorer.indexes.contains_key(table) {
        return None;
    }
    let (connection, schema, name) = table;
    let sql = family.index_query(schema, name)?;
    explorer.indexes.insert(table.clone(), Loadable::Loading);
    let options = ExecOptions {
        cache: CachePolicy::Refresh,
        page: None,
    };
    Some(backend.execute(*connection, sql, options))
}

/// Keeps a table's indexes as they arrive, unless the connection was
/// forgotten meanwhile.
pub fn store_indexes(explorer: &mut Explorer, table: RelationKey, result: &Result<QueryOutput>) {
    let Some(indexes) = explorer.indexes.get_mut(&table) else {
        return;
    };
    *indexes = match result {
        Ok(output) => Loadable::Ready(
            output
                .sets
                .first()
                .map(hints::parse_indexes)
                .unwrap_or_default()
                .into(),
        ),
        Err(error) => Loadable::Failed(error.message.clone()),
    };
    explorer.hint_rev += 1;
}

/// Makes `tab`'s hints again when its text or the catalog changed, and asks
/// for the indexes they lack.
pub fn refresh(
    tab: &mut QueryTab,
    explorer: &Explorer,
    language: Language,
    family: Family,
    actions: &mut Vec<Action>,
) {
    let Some(connection) = tab.connection.filter(|_| language == Language::Sql) else {
        tab.hints.list.clear();
        return;
    };
    for key in tab.hints.refresh(&tab.sql, connection, explorer, family) {
        let (_, schema, name) = key.clone();
        if !explorer.indexes.contains_key(&key) {
            actions.push(Action::LoadIndexes(
                connection,
                schema.clone(),
                name.clone(),
            ));
        }
        if !explorer.columns.contains_key(&key) {
            actions.push(Action::LoadColumns(connection, schema, name));
        }
    }
}

impl VioletApp {
    /// Reads a table's indexes, unless they are read or on their way.
    pub(super) fn load_indexes(&mut self, connection: ConnectionId, schema: String, table: String) {
        let key = (connection, schema, table);
        let family = self.family(connection);
        if let Some(request) = request_indexes(&self.backend, &mut self.explorer, family, &key) {
            self.index_requests.insert(request, key);
        }
    }
}
