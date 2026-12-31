//! The folders a database opens into in the tree (schemas, triggers, roles,
//! extensions), and choosing which schemas it shows.

use std::collections::BTreeSet;
use std::sync::Arc;

use violet_core::{Language, QueryOutput, Result, ResultSet};

use super::definition_flow::Family;
use super::state::{Folder, FolderItem, Loadable, TreeFilter};

/// Whether a run of `sql` leaves the loaded catalog behind, so it is loaded
/// again: SQL that may have changed the schema, even if the script failed
/// after some of its statements ran.
pub fn run_reloads_catalog(language: Language, sql: &str, succeeded: bool) -> bool {
    language == Language::Sql && crate::sql::may_have_changed_schema(sql, succeeded)
}

/// The folders a database of `family` shows, in order.
pub const fn folders(family: Family) -> &'static [Folder] {
    match family {
        Family::Postgres => &[
            Folder::Schemas,
            Folder::Triggers,
            Folder::Roles,
            Folder::Extensions,
        ],
        Family::MySql => &[Folder::Schemas, Folder::Triggers, Folder::Roles],
        Family::Sqlite | Family::Other => &[Folder::Schemas, Folder::Triggers],
    }
}

/// The query that lists a folder. Triggers come as name, schema, table;
/// the rest as name and a detail.
pub const fn folder_sql(family: Family, folder: Folder) -> Option<&'static str> {
    Some(match (family, folder) {
        (_, Folder::Schemas) => return None,
        (Family::Postgres, Folder::Triggers) => {
            "SELECT t.tgname, n.nspname, c.relname \
             FROM pg_catalog.pg_trigger t \
             JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             WHERE NOT t.tgisinternal \
             ORDER BY 2, 3, 1"
        }
        (Family::Postgres, Folder::Roles) => {
            "SELECT rolname, CASE WHEN rolsuper THEN 'superuser' \
             WHEN rolcanlogin THEN 'login' END \
             FROM pg_catalog.pg_roles \
             WHERE rolname !~ '^pg_' \
             ORDER BY 1"
        }
        (Family::Postgres, Folder::Extensions) => {
            "SELECT extname, extversion FROM pg_catalog.pg_extension ORDER BY 1"
        }
        // The session's database alone; without one, every user database.
        (Family::MySql, Folder::Triggers) => {
            "SELECT TRIGGER_NAME, TRIGGER_SCHEMA, EVENT_OBJECT_TABLE \
             FROM information_schema.TRIGGERS \
             WHERE COALESCE(TRIGGER_SCHEMA = DATABASE(), \
             TRIGGER_SCHEMA NOT IN ('mysql', 'sys', 'performance_schema', 'information_schema')) \
             ORDER BY 2, 3, 1"
        }
        (Family::MySql, Folder::Roles) => {
            "SELECT CONCAT(User, '@', Host), NULL FROM mysql.user ORDER BY 1"
        }
        (Family::Sqlite, Folder::Triggers) => {
            "SELECT name, 'main', tbl_name FROM main.sqlite_schema \
             WHERE type = 'trigger' \
             ORDER BY 3, 1"
        }
        (Family::Other, Folder::Triggers) => {
            "SELECT DISTINCT trigger_name, trigger_schema, event_object_table \
             FROM information_schema.triggers \
             ORDER BY 2, 3, 1"
        }
        (Family::MySql | Family::Sqlite | Family::Other, Folder::Extensions)
        | (Family::Sqlite | Family::Other, Folder::Roles) => {
            return None;
        }
    })
}

/// A folder's entries as its query answered them.
pub fn folder_loaded(folder: Folder, result: Result<QueryOutput>) -> Loadable<Arc<[FolderItem]>> {
    match result {
        Ok(output) => {
            let items = output
                .sets
                .iter()
                .find(|set| set.has_rows())
                .map(|set| folder_items(folder, set))
                .unwrap_or_default();
            Loadable::Ready(items.into())
        }
        Err(error) => Loadable::Failed(error.message),
    }
}

/// A folder's entries from its query's rows.
fn folder_items(folder: Folder, set: &ResultSet) -> Vec<FolderItem> {
    set.rows
        .iter()
        .filter_map(|row| {
            let name = row.get(0).flatten()?.to_owned();
            let second = row.get(1).flatten().map(str::to_owned);
            Some(if folder == Folder::Triggers {
                let table = row.get(2).flatten().map(str::to_owned);
                FolderItem {
                    detail: table.clone(),
                    name,
                    schema: second,
                    table,
                }
            } else {
                FolderItem {
                    name,
                    detail: second,
                    schema: None,
                    table: None,
                }
            })
        })
        .collect()
}

/// Picking the schemas a database shows, or the databases a connection
/// shows.
pub struct Chooser {
    pub kind: TreeFilter,
    pub scope: String,
    pub all: Vec<String>,
    pub picked: BTreeSet<String>,
    pub filter: String,
}

impl Chooser {
    /// Starts from the names picked before, or all of them.
    pub fn new(
        kind: TreeFilter,
        scope: String,
        all: Vec<String>,
        picked: Option<BTreeSet<String>>,
    ) -> Self {
        let picked = picked.unwrap_or_else(|| all.iter().cloned().collect());
        Self {
            kind,
            scope,
            all,
            picked,
            filter: String::new(),
        }
    }

    /// The title, what is picked, and the button that hides the server's own.
    pub const fn wording(&self) -> (&'static str, &'static str, &'static str) {
        match self.kind {
            TreeFilter::Schemas => ("Schemas to show", "schemas", "Hide system schemas"),
            TreeFilter::Databases => ("Databases to show", "databases", "Hide system databases"),
        }
    }

    /// The names the filter box leaves.
    pub fn shown(&self) -> impl Iterator<Item = &String> {
        let filter = self.filter.trim().to_lowercase();
        self.all
            .iter()
            .filter(move |name| filter.is_empty() || name.to_lowercase().contains(&filter))
    }

    pub fn hide_system(&mut self) {
        self.picked.retain(|name| !is_system_name(name));
    }

    /// The choice to keep: all of them means none at all, so that ones
    /// created later show too.
    pub fn choice(&self) -> Option<BTreeSet<String>> {
        (self.picked.len() != self.all.len()).then(|| self.picked.clone())
    }
}

/// Schemas and databases every PostgreSQL or MySQL server has, which few
/// people browse.
pub fn is_system_name(name: &str) -> bool {
    name.starts_with("pg_")
        || matches!(
            name,
            "information_schema"
                | "mysql"
                | "sys"
                | "performance_schema"
                | "template0"
                | "template1"
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_family_has_schemas_first() {
        for family in [
            Family::Postgres,
            Family::MySql,
            Family::Sqlite,
            Family::Other,
        ] {
            assert_eq!(folders(family).first(), Some(&Folder::Schemas));
            for folder in folders(family).iter().skip(1) {
                assert!(
                    folder_sql(family, *folder).is_some(),
                    "{family:?} {folder:?}"
                );
            }
        }
    }

    #[test]
    fn runs_reload_the_catalog_when_the_schema_may_have_changed() {
        let sql = |language, text, ok| run_reloads_catalog(language, text, ok);
        assert!(sql(Language::Sql, "CREATE TABLE t (a int)", true));
        assert!(!sql(Language::Sql, "SELECT 1", true));
        // Only SQL has a schema to change.
        assert!(!sql(Language::Redis, "CREATE TABLE t (a int)", true));
        assert!(sql(
            Language::Sql,
            "DROP TABLE a; SELECT * FROM nope",
            false
        ));
        assert!(!sql(Language::Sql, "DROP TABLE a", false));
    }

    #[test]
    fn triggers_carry_their_table() {
        let column = |name: &str| violet_core::ColumnMeta {
            name: name.into(),
            type_name: None,
            numeric: false,
        };
        let mut set = ResultSet {
            columns: vec![column("name"), column("schema"), column("table")],
            ..ResultSet::default()
        };
        set.rows
            .push([Some("audit"), Some("public"), Some("orders")]);
        let items = folder_items(Folder::Triggers, &set);
        assert_eq!(items[0].schema.as_deref(), Some("public"));
        assert_eq!(items[0].table.as_deref(), Some("orders"));
        assert!(is_system_name("pg_catalog") && is_system_name("template1"));
        assert!(!is_system_name("public"));
    }
}
