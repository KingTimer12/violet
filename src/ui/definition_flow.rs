//! Opening the source of a function, procedure or view in an editor.
//!
//! The query that reads it depends on the database: PostgreSQL rebuilds it
//! with `pg_get_functiondef` / `pg_get_viewdef`, MySQL answers `SHOW
//! CREATE`, and anything else is asked through `information_schema`.

use violet_app::{CachePolicy, ExecOptions};
use violet_core::{Dialect as _, ObjectKind, QueryOutput, SqlDialect, string_literal};

pub(super) use crate::dialect::Family;

/// The query that reads `name`'s definition, a second one to try if it
/// fails, and what to append to the text. `None` when the names cannot be
/// written safely as literals.
pub fn definition_sql(
    family: Family,
    dialect: SqlDialect,
    schema: &str,
    name: &str,
    kind: ObjectKind,
) -> Option<(String, Option<String>, &'static str)> {
    let qualified = format!(
        "{}.{}",
        dialect.quote_ident(schema),
        dialect.quote_ident(name)
    );
    let routine = matches!(kind, ObjectKind::Function);
    Some(match family {
        Family::Postgres if routine => {
            // The tree names functions with their arguments, `f(a integer)`,
            // which tells overloads apart.
            let sql = format!(
                "SELECT CASE WHEN p.prokind = 'a' THEN NULL \
                 ELSE pg_catalog.pg_get_functiondef(p.oid) END \
                 FROM pg_catalog.pg_proc p \
                 JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace \
                 WHERE n.nspname = {schema} \
                 AND (p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')' = {name} \
                 OR p.proname = {name}) \
                 LIMIT 1",
                schema = string_literal(schema)?,
                name = string_literal(name)?,
            );
            (sql, None, ";\n")
        }
        Family::Postgres => {
            let create = if kind == ObjectKind::MaterializedView {
                "CREATE MATERIALIZED VIEW"
            } else {
                "CREATE OR REPLACE VIEW"
            };
            let sql = format!(
                "SELECT {prefix} || pg_catalog.pg_get_viewdef(c.oid, true) \
                 FROM pg_catalog.pg_class c \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = {schema} AND c.relname = {name}",
                prefix = string_literal(&format!("{create} {qualified} AS\n"))?,
                schema = string_literal(schema)?,
                name = string_literal(name)?,
            );
            (sql, None, "\n")
        }
        Family::MySql if routine => (
            format!("SHOW CREATE FUNCTION {qualified}"),
            Some(format!("SHOW CREATE PROCEDURE {qualified}")),
            "\n",
        ),
        Family::MySql => (format!("SHOW CREATE VIEW {qualified}"), None, ";\n"),
        // SQLite keeps every object's statement in its schema table.
        Family::Sqlite => (
            format!(
                "SELECT sql FROM {}.sqlite_schema WHERE name = {}",
                dialect.quote_ident(schema),
                string_literal(name)?,
            ),
            None,
            ";\n",
        ),
        Family::Other if routine => (
            format!(
                "SELECT routine_definition FROM information_schema.routines \
                 WHERE routine_schema = {} AND routine_name = {}",
                string_literal(schema)?,
                string_literal(name)?,
            ),
            None,
            "\n",
        ),
        Family::Other => (
            format!(
                "SELECT view_definition FROM information_schema.views \
                 WHERE table_schema = {} AND table_name = {}",
                string_literal(schema)?,
                string_literal(name)?,
            ),
            None,
            "\n",
        ),
    })
}

/// The definition in a result: the `Create …` column of a `SHOW CREATE`,
/// else the first.
pub fn definition_text(output: &QueryOutput) -> Option<String> {
    let set = output.sets.iter().find(|set| set.has_rows())?;
    let column = set
        .columns
        .iter()
        .position(|column| {
            column.name.starts_with("Create ") || column.name == "SQL Original Statement"
        })
        .unwrap_or(0);
    let text = set.rows.get(0, column).flatten()?;
    (!text.trim().is_empty()).then(|| text.to_owned())
}

/// The query that reads a trigger's definition, and what to append to it.
pub fn trigger_sql(
    family: Family,
    dialect: SqlDialect,
    schema: &str,
    table: &str,
    name: &str,
) -> Option<(String, &'static str)> {
    Some(match family {
        Family::Postgres => (
            format!(
                "SELECT pg_catalog.pg_get_triggerdef(t.oid, true) \
                 FROM pg_catalog.pg_trigger t \
                 JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid \
                 JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                 WHERE n.nspname = {} AND c.relname = {} AND t.tgname = {}",
                string_literal(schema)?,
                string_literal(table)?,
                string_literal(name)?,
            ),
            ";\n",
        ),
        Family::MySql => (
            format!(
                "SHOW CREATE TRIGGER {}.{}",
                dialect.quote_ident(schema),
                dialect.quote_ident(name)
            ),
            "\n",
        ),
        Family::Sqlite => (
            format!(
                "SELECT sql FROM {}.sqlite_schema WHERE type = 'trigger' AND name = {}",
                dialect.quote_ident(schema),
                string_literal(name)?,
            ),
            ";\n",
        ),
        Family::Other => (
            format!(
                "SELECT action_statement FROM information_schema.triggers \
                 WHERE trigger_schema = {} AND trigger_name = {}",
                string_literal(schema)?,
                string_literal(name)?,
            ),
            "\n",
        ),
    })
}

/// Why a definition cannot be asked for: [`definition_sql`] had no query.
pub const UNSAFE_NAME: &str = "The name holds characters that cannot be sent safely in a query.";

/// Why a definition read came back empty.
pub fn no_definition(title: &str) -> String {
    format!(
        "The server returned no source for {title}. Aggregates, built-in \
         routines and objects you lack privileges on have none."
    )
}

/// Reads a definition: never from the cache, which may hold an older one.
pub const READ: ExecOptions = ExecOptions {
    cache: CachePolicy::Refresh,
    page: None,
};

/// An editor's title for `name`: without a function's arguments.
pub fn definition_title(name: &str) -> String {
    name.split_once('(')
        .map_or(name, |(name, _)| name)
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families_follow_the_driver() {
        assert_eq!(Family::of("postgres"), Family::Postgres);
        assert_eq!(Family::of("mysql"), Family::MySql);
        assert_eq!(Family::of("mariadb"), Family::MySql);
        assert_eq!(Family::of("sqlite"), Family::Sqlite);
        assert_eq!(Family::of("oracle"), Family::Other);
    }

    #[test]
    fn postgres_functions_match_their_arguments() {
        let (sql, fallback, _) = definition_sql(
            Family::Postgres,
            SqlDialect::ANSI,
            "public",
            "add(a integer, b integer)",
            ObjectKind::Function,
        )
        .expect("query");
        assert!(sql.contains("pg_get_functiondef"));
        assert!(sql.contains("= 'add(a integer, b integer)'"));
        assert!(fallback.is_none());
    }

    #[test]
    fn mysql_tries_functions_then_procedures() {
        let dialect = SqlDialect {
            quote_open: '`',
            quote_close: '`',
            ..SqlDialect::ANSI
        };
        let (sql, fallback, _) = definition_sql(
            Family::MySql,
            dialect,
            "shop",
            "total",
            ObjectKind::Function,
        )
        .expect("query");
        assert_eq!(sql, "SHOW CREATE FUNCTION `shop`.`total`");
        assert_eq!(
            fallback.as_deref(),
            Some("SHOW CREATE PROCEDURE `shop`.`total`")
        );
    }

    #[test]
    fn unsafe_names_are_never_sent() {
        assert!(
            definition_sql(
                Family::Postgres,
                SqlDialect::ANSI,
                "public",
                "f\\'",
                ObjectKind::Function
            )
            .is_none()
        );
    }

    #[test]
    fn triggers_are_read_per_database() {
        let (sql, _) = trigger_sql(
            Family::Postgres,
            SqlDialect::ANSI,
            "public",
            "orders",
            "audit",
        )
        .expect("query");
        assert!(sql.contains("pg_get_triggerdef") && sql.contains("t.tgname = 'audit'"));
        let (sql, _) =
            trigger_sql(Family::MySql, SqlDialect::ANSI, "shop", "orders", "audit").expect("query");
        assert_eq!(sql, "SHOW CREATE TRIGGER \"shop\".\"audit\"");
    }

    #[test]
    fn titles_drop_the_arguments() {
        assert_eq!(definition_title("add(a integer)"), "add");
        assert_eq!(definition_title("orders_view"), "orders_view");
    }
}
