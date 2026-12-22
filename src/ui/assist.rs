//! What an editor knows about its connection, and what it offers from that:
//! completion, tooltips and signatures, in the connection's language. Both
//! interfaces ask here; each draws the answers its own way.

use violet_core::{ConnectionId, Dialect as _, Language, SqlDialect};

use super::state::{ConnectionCatalog, Explorer, Link, Loadable};
use crate::completion::{self, Catalog, Completion};
use crate::dialect::Family;
use crate::settings::KeywordCase;

/// What completion knows about the editor's connection.
pub struct Assist<'a> {
    pub connection: Option<ConnectionId>,
    pub language: Language,
    pub catalog: &'a dyn Catalog,
    pub options: completion::Options<'a>,
    /// For a key-value store: the database the editor is on, and its keys
    /// known so far.
    pub keys: Option<completion::Keyspace<'a>>,
}

impl Assist<'_> {
    /// Suggestions for the cursor at byte `cursor`.
    pub fn complete(&self, text: &str, cursor: usize) -> Option<Completion> {
        match self.language {
            Language::Redis => {
                completion::complete_redis(text, cursor, self.keys.as_ref(), self.options.history)
            }
            Language::Mongodb => {
                let schema = self.options.search.first().map(String::as_str);
                let collections = schema.and_then(|schema| self.catalog.objects(schema));
                completion::complete_mongo(text, cursor, schema, collections)
            }
            Language::Sql => completion::complete(text, cursor, self.catalog, &self.options),
        }
    }

    /// What the word at byte `offset` is.
    pub fn hover(&self, text: &str, offset: usize) -> Option<completion::Hover> {
        match self.language {
            Language::Redis => completion::redis_hover(text, offset),
            Language::Sql => completion::hover(text, offset, self.catalog, &self.options),
            Language::Mongodb => completion::mongo_hover(text, offset),
        }
    }

    /// The syntax of the command or function being written at `cursor`.
    pub fn signature(&self, text: &str, cursor: usize) -> Option<completion::Signature> {
        match self.language {
            Language::Redis => completion::redis_signature(text, cursor),
            Language::Sql => completion::sql_signature(text, cursor, self.options.family),
            Language::Mongodb => None,
        }
    }
}

/// Whether the list opens, or stays open, once an edit left the cursor at
/// `cursor`: after a name or a dot, and in SQL where a table or column is
/// sure to follow.
pub fn lists_after_edit(language: Language, text: &str, cursor: usize) -> bool {
    let typed = text[..cursor.min(text.len())].chars().next_back();
    // Redis words go on through `:`, `-` and `.`, as in `user:1:name`.
    let word = |c: char| {
        if language == Language::Redis {
            completion::redis_word(c)
        } else {
            c.is_alphanumeric() || c == '_' || c == '.'
        }
    };
    typed.is_some_and(word)
        || (language == Language::Sql && completion::opens_by_itself(text, cursor))
}

/// Where an [`Assist`] comes from.
pub struct Source<'a> {
    pub explorer: &'a Explorer,
    pub connection: Option<ConnectionId>,
    pub language: Language,
    pub family: Family,
    /// Completion quotes names the way the connection's database does.
    pub dialect: SqlDialect,
    pub case: KeywordCase,
    pub history: Option<&'a completion::History>,
}

impl Source<'_> {
    /// Gives `f` what is known of the connection now.
    pub fn with<R>(&self, f: impl FnOnce(&Assist<'_>) -> R) -> R {
        let explorer = self.explorer;
        let search = self
            .connection
            .map(|id| explorer.search_path(id, self.family))
            .unwrap_or_default();
        let quote = |name: &str| self.dialect.quote_ident(name);
        let connected = match self.connection.map(|id| explorer.link(id)) {
            Some(Link::Online(server)) => Some(server.database.as_str()),
            _ => None,
        };
        // A key-value store's editor completes the keys of its database.
        let database = connected.filter(|_| self.language == Language::Redis);
        let found: Vec<(&str, Option<&[violet_core::DbObject]>)> = match (self.connection, database)
        {
            (Some(id), Some(database)) => explorer
                .key_matches
                .iter()
                .filter(|((owner, schema, _), _)| *owner == id && schema == database)
                .map(|((_, _, prefix), keys)| {
                    let keys = match keys {
                        Loadable::Ready(keys) => Some(&**keys),
                        _ => None,
                    };
                    (prefix.as_str(), keys)
                })
                .collect(),
            _ => Vec::new(),
        };
        let keys = database.map(|database| {
            let tree = self
                .connection
                .and_then(|id| explorer.keys.get(&(id, database.to_owned())))
                .filter(|keys| keys.listed);
            completion::Keyspace {
                schema: database,
                listed: tree.map(|keys| &*keys.list),
                whole: tree.is_some_and(|keys| keys.next.is_none() && keys.applied == "*"),
                found: &found,
            }
        });
        let no_history = completion::History::default();
        f(&Assist {
            connection: self.connection,
            language: self.language,
            catalog: &ConnectionCatalog {
                explorer,
                id: self.connection,
            },
            options: completion::Options {
                search: &search,
                database: connected,
                quote: &quote,
                family: self.family,
                case: self.case,
                history: self.history.unwrap_or(&no_history),
            },
            keys,
        })
    }
}
