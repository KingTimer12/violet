//! Changing rows in the grid, and asking before statements that change
//! every row of a table.
//!
//! Rows can be edited when they map back to one table with a primary key:
//! a data tab, or a `SELECT` of one table's plain columns. Cells can be
//! changed, rows added and rows deleted; the changes stay in the grid until
//! the user reviews the `DELETE`s, `UPDATE`s and `INSERT`s they make and
//! applies them. They run as one transaction, each row updated or deleted
//! picked by its primary key. Key columns are only typed in added rows.

use std::collections::{BTreeMap, BTreeSet};

use violet_core::{ColumnInfo, ConnectionId, ObjectKind, Result};

use super::state::{Explorer, Loadable};
use crate::sql::TableRef;

/// Whether an editor's rows can be changed.
pub enum Editing {
    /// Not editable; the reason is shown when there is one.
    Off(String),
    /// The table's columns are being read.
    Loading,
    On(EditTarget),
}

/// Why rows cannot change.
pub const NOT_ONE_TABLE: &str = "Only rows of one table can be edited: a data tab, or a SELECT of \
     one table's columns, without joins, grouping or computed columns.";
pub const NOT_TABLE: &str = "Only tables can be edited, not views.";
pub const NOT_FOUND: &str = "The table was not found in the catalog.";

impl Default for Editing {
    fn default() -> Self {
        Self::Off(String::new())
    }
}

impl Editing {
    pub fn off(reason: &str) -> Self {
        Self::Off(reason.to_owned())
    }
}

/// The table rows are written back to.
pub struct EditTarget {
    pub schema: String,
    pub relation: String,
    /// The result columns of the primary key.
    pub keys: Vec<usize>,
    /// Per result column: whether it can be changed.
    pub editable: Vec<bool>,
    /// Per result column: whether an added row can set it, keys included.
    pub insertable: Vec<bool>,
}

impl EditTarget {
    /// Whether rows can be added and deleted: a table's, each picked by
    /// its primary key; not the entries of a key-value store's key.
    pub const fn rows_change(&self) -> bool {
        !self.keys.is_empty()
    }
}

/// The schema and name the catalog has for `source`, looked for in `path`
/// when it names no schema; and the schemas to list before that is known.
pub fn find_table(
    explorer: &Explorer,
    connection: ConnectionId,
    path: Vec<String>,
    source: &TableRef,
) -> (Found, Vec<String>) {
    let mut lacking = Vec::new();
    let schemas: Vec<String> = match &source.schema {
        Some(schema) => match explorer.schemas.get(&connection) {
            Some(Loadable::Ready(all)) => all
                .iter()
                .filter(|name| schema.matches(name))
                .cloned()
                .collect(),
            Some(Loadable::Loading | Loadable::Idle) | None => return (Found::Loading, lacking),
            Some(Loadable::Failed(_)) => return (Found::Missing, lacking),
        },
        None => path,
    };
    let mut loading = false;
    for schema in schemas {
        match explorer.objects.get(&(connection, schema.clone())) {
            Some(Loadable::Ready(objects)) => {
                let found = objects
                    .iter()
                    .filter(|object| object.kind.is_relation())
                    .find(|object| source.name.matches(&object.name));
                if let Some(object) = found {
                    // An earlier schema still loading could hold the same
                    // name first.
                    let found = if loading {
                        Found::Loading
                    } else if object.kind == ObjectKind::Table {
                        Found::Table(schema, object.name.clone())
                    } else {
                        Found::NotTable
                    };
                    return (found, lacking);
                }
            }
            Some(Loadable::Loading) => loading = true,
            Some(Loadable::Failed(_)) => {}
            Some(Loadable::Idle) | None => {
                lacking.push(schema);
                loading = true;
            }
        }
    }
    let found = if loading {
        Found::Loading
    } else {
        Found::Missing
    };
    (found, lacking)
}

pub(crate) enum Found {
    Table(String, String),
    NotTable,
    Missing,
    Loading,
}

/// Which columns of the rows of key `key` can change.
pub fn key_target(schema: &str, key: &str, subtype: &str, set: &violet_core::ResultSet) -> Editing {
    let editable: Vec<bool> = set
        .columns
        .iter()
        .map(|column| violet_lang::redis::editable(subtype, &column.name))
        .collect();
    if !editable.contains(&true) {
        return Editing::off("Entries of a stream cannot be changed here.");
    }
    Editing::On(EditTarget {
        schema: schema.to_owned(),
        relation: key.to_owned(),
        keys: Vec::new(),
        insertable: vec![false; editable.len()],
        editable,
    })
}

/// Which result columns are the key and which can change: columns of the
/// table, named once in the result, outside the key.
pub fn target(
    schema: String,
    relation: String,
    columns: &[ColumnInfo],
    names: &[String],
) -> Editing {
    let keys: Vec<&ColumnInfo> = columns.iter().filter(|c| c.primary_key).collect();
    if keys.is_empty() {
        return Editing::off(
            "The table has no primary key, so its rows cannot be told apart safely.",
        );
    }
    let once = |name: &str| names.iter().filter(|n| *n == name).count() == 1;
    let mut key_columns = Vec::new();
    for key in keys {
        match names.iter().position(|name| *name == key.name) {
            Some(index) if once(&key.name) => key_columns.push(index),
            _ => {
                return Editing::Off(format!(
                    "Add the primary key column {} to the query to edit its rows.",
                    key.name
                ));
            }
        }
    }
    let insertable: Vec<bool> = names
        .iter()
        .map(|name| once(name) && columns.iter().any(|column| column.name == *name))
        .collect();
    let editable = insertable
        .iter()
        .enumerate()
        .map(|(index, insertable)| *insertable && !key_columns.contains(&index))
        .collect();
    Editing::On(EditTarget {
        schema,
        relation,
        keys: key_columns,
        editable,
        insertable,
    })
}

/// The commands that write a key's changed cells, row by row, in one
/// `MULTI`, and how many they are. A row's value or score is written before
/// its field or member is renamed, so the rename carries the new one along.
pub fn key_script(
    set: &violet_core::ResultSet,
    edits: &BTreeMap<(usize, usize), Option<String>>,
    key: &str,
    subtype: &str,
) -> Result<(String, String)> {
    let refuse = |message: &str| violet_core::DbError::new(violet_core::ErrorKind::Other, message);
    let mut rows: BTreeMap<usize, Vec<(usize, &str)>> = BTreeMap::new();
    for ((row, column), value) in edits {
        let value = value
            .as_deref()
            .ok_or_else(|| refuse("Redis has no NULL: type a value, or delete the key."))?;
        rows.entry(*row).or_default().push((*column, value));
    }
    if rows.is_empty() {
        return Err(refuse("Nothing changed."));
    }
    let mut lines = Vec::new();
    for (row, mut changes) in rows {
        changes.sort_by_key(|change| std::cmp::Reverse(change.0));
        let mut cells: Vec<Option<String>> = (0..set.columns.len())
            .map(|column| set.rows.get(row, column).flatten().map(str::to_owned))
            .collect();
        for (column, value) in changes {
            let change = violet_lang::redis::CellChange {
                row: cells.iter().map(Option::as_deref).collect(),
                column,
                value,
            };
            lines.push(violet_lang::redis::edit(subtype, key, &[change]).map_err(|e| refuse(&e))?);
            if let Some(cell) = cells.get_mut(column) {
                *cell = Some(value.to_owned());
            }
        }
    }
    let count = lines.len();
    Ok((
        format!("MULTI\n{}\nEXEC", lines.join("\n")),
        format!(
            "{count} {}",
            if count == 1 { "command" } else { "commands" }
        ),
    ))
}

/// A grid's changes not written yet.
pub struct Changes<'a> {
    pub edits: &'a BTreeMap<(usize, usize), Option<String>>,
    pub added: usize,
    pub deleted: &'a BTreeSet<usize>,
}

/// The statements that write a grid's changes, and how many rows each
/// kind touches.
pub struct Plan {
    pub statements: Vec<String>,
    updated: usize,
    inserted: usize,
    deleted: usize,
}

impl Plan {
    /// "3 rows (1 updated, 2 inserted)".
    pub fn summary(&self) -> String {
        let parts: Vec<String> = [
            (self.updated, "updated"),
            (self.inserted, "inserted"),
            (self.deleted, "deleted"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, verb)| format!("{count} {verb}"))
        .collect();
        let total = self.updated + self.inserted + self.deleted;
        format!(
            "{total} {} ({})",
            if total == 1 { "row" } else { "rows" },
            parts.join(", ")
        )
    }
}

/// Deletes first, then updates of the rows kept, then inserts. A row
/// without values is inserted with its defaults alone, which MySQL
/// writes `() VALUES ()`.
pub fn plan(
    target: &EditTarget,
    set: &violet_core::ResultSet,
    changes: &Changes<'_>,
    quote: &dyn Fn(&str) -> String,
    mysql: bool,
) -> Result<Plan> {
    let refuse = |message: &str| violet_core::DbError::new(violet_core::ErrorKind::Other, message);
    let column_name = |column: usize| {
        set.columns
            .get(column)
            .map_or_else(String::new, |c| c.name.clone())
    };
    let value = |column: usize, value: &Option<String>| match value {
        Some(text) => literal(text).ok_or_else(|| {
            refuse(&format!(
                "The value of {} has a backslash or a control character, which the grid does \
                 not write. Write it with a statement in the SQL editor.",
                column_name(column)
            ))
        }),
        None => Ok("NULL".to_owned()),
    };
    let picked = |row: usize| -> Result<String> {
        let mut keys = Vec::new();
        for key in &target.keys {
            let value = set
                .rows
                .get(row, *key)
                .flatten()
                .ok_or_else(|| refuse("A row has no primary key value."))?;
            let value = literal(value).ok_or_else(|| {
                refuse("A row's primary key has characters the grid does not write.")
            })?;
            keys.push(format!("{} = {value}", quote(&column_name(*key))));
        }
        Ok(keys.join(" AND "))
    };
    let table = format!("{}.{}", quote(&target.schema), quote(&target.relation));
    let server_rows = set.rows.len();
    let mut plan = Plan {
        statements: Vec::new(),
        updated: 0,
        inserted: 0,
        deleted: 0,
    };

    for row in changes.deleted.iter().filter(|row| **row < server_rows) {
        plan.statements
            .push(format!("DELETE FROM {table}\nWHERE {};", picked(*row)?));
        plan.deleted += 1;
    }

    let mut rows: BTreeMap<usize, Vec<(usize, &Option<String>)>> = BTreeMap::new();
    for ((row, column), change) in changes.edits {
        if *row >= server_rows || changes.deleted.contains(row) {
            continue;
        }
        if !target.editable.get(*column).copied().unwrap_or(false) {
            return Err(refuse(&format!(
                "{} cannot be changed here.",
                column_name(*column)
            )));
        }
        rows.entry(*row).or_default().push((*column, change));
    }
    for (row, cells) in &rows {
        let mut sets = Vec::new();
        for (column, change) in cells {
            sets.push(format!(
                "{} = {}",
                quote(&column_name(*column)),
                value(*column, change)?
            ));
        }
        plan.statements.push(format!(
            "UPDATE {table}\nSET {}\nWHERE {};",
            sets.join(",\n    "),
            picked(*row)?
        ));
        plan.updated += 1;
    }

    for row in server_rows..server_rows + changes.added {
        let mut names = Vec::new();
        let mut values = Vec::new();
        for ((_, column), change) in changes.edits.range((row, 0)..(row + 1, 0)) {
            if !target.insertable.get(*column).copied().unwrap_or(false) {
                return Err(refuse(&format!(
                    "{} is not a column of the table.",
                    column_name(*column)
                )));
            }
            names.push(quote(&column_name(*column)));
            values.push(value(*column, change)?);
        }
        plan.statements.push(if names.is_empty() && mysql {
            format!("INSERT INTO {table} () VALUES ();")
        } else if names.is_empty() {
            format!("INSERT INTO {table} DEFAULT VALUES;")
        } else {
            format!(
                "INSERT INTO {table} ({})\nVALUES ({});",
                names.join(", "),
                values.join(", ")
            )
        });
        plan.inserted += 1;
    }

    if plan.statements.is_empty() {
        return Err(refuse("Nothing changed."));
    }
    Ok(plan)
}

/// `text` as a string literal the grid may send: quotes doubled, and
/// nothing a database might read as an escape (a backslash, NUL or a
/// control character other than line breaks and tabs).
fn literal(text: &str) -> Option<String> {
    let safe = text
        .chars()
        .all(|c| c != '\\' && (!c.is_control() || matches!(c, '\n' | '\r' | '\t')));
    safe.then(|| format!("'{}'", text.replace('\'', "''")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, primary_key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.to_owned(),
            data_type: "text".to_owned(),
            nullable: true,
            default: None,
            primary_key,
            comment: None,
        }
    }

    #[test]
    fn only_safe_literals_are_written() {
        assert_eq!(literal("O'Brien"), Some("'O''Brien'".to_owned()));
        assert_eq!(
            literal("two\nlines\tok"),
            Some("'two\nlines\tok'".to_owned())
        );
        assert_eq!(literal("C:\\temp"), None);
        assert_eq!(literal("nul\0"), None);
    }

    #[test]
    fn keys_must_be_in_the_result_and_are_not_editable() {
        let columns = [column("id", true), column("nome", false)];
        let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
        let Editing::On(target) = target(
            "public".into(),
            "t".into(),
            &columns,
            &names(&["id", "nome", "extra"]),
        ) else {
            panic!("editable");
        };
        assert_eq!(target.keys, [0]);
        assert_eq!(target.editable, [false, true, false]);
        // Added rows set the key too.
        assert_eq!(target.insertable, [true, true, false]);

        assert!(matches!(
            target_of(&columns, &names(&["nome"])),
            Editing::Off(_)
        ));
        assert!(matches!(
            target_of(&[column("nome", false)], &names(&["nome"])),
            Editing::Off(_)
        ));
        // A column named twice could be either.
        let Editing::On(twice) = target_of(&columns, &names(&["id", "nome", "nome"])) else {
            panic!("editable");
        };
        assert_eq!(twice.editable, [false, false, false]);
    }

    /// Rows `(1, 'a')`, `(2, 'b')`, `(3, 'c')` of `t (id, nome)`.
    fn rows() -> (EditTarget, violet_core::ResultSet) {
        let Editing::On(target) = target_of(
            &[column("id", true), column("nome", false)],
            &["id".to_owned(), "nome".to_owned()],
        ) else {
            panic!("editable");
        };
        let meta = |name: &str| violet_core::ColumnMeta {
            name: name.into(),
            type_name: None,
            numeric: false,
        };
        let mut set = violet_core::ResultSet {
            columns: vec![meta("id"), meta("nome")],
            ..violet_core::ResultSet::default()
        };
        set.rows.push([Some("1"), Some("a")]);
        set.rows.push([Some("2"), Some("b")]);
        set.rows.push([Some("3"), Some("c")]);
        (target, set)
    }

    fn quote(name: &str) -> String {
        format!("\"{name}\"")
    }

    #[test]
    fn deletes_then_updates_then_inserts() {
        let (target, set) = rows();
        let mut edits = BTreeMap::new();
        edits.insert((0, 1), Some("x".to_owned()));
        // A deleted row's change is not written.
        edits.insert((1, 1), Some("y".to_owned()));
        edits.insert((3, 0), Some("9".to_owned()));
        edits.insert((3, 1), None);
        let deleted = BTreeSet::from([1]);
        let changes = Changes {
            edits: &edits,
            added: 2,
            deleted: &deleted,
        };
        let plan = plan(&target, &set, &changes, &quote, false).expect("plan");
        assert_eq!(
            plan.statements,
            [
                "DELETE FROM \"public\".\"t\"\nWHERE \"id\" = '2';",
                "UPDATE \"public\".\"t\"\nSET \"nome\" = 'x'\nWHERE \"id\" = '1';",
                "INSERT INTO \"public\".\"t\" (\"id\", \"nome\")\nVALUES ('9', NULL);",
                "INSERT INTO \"public\".\"t\" DEFAULT VALUES;",
            ]
        );
        assert_eq!(plan.summary(), "4 rows (1 updated, 2 inserted, 1 deleted)");
        let mysql = plan_of(&target, &set, &changes, true);
        assert_eq!(
            mysql.last().map(String::as_str),
            Some("INSERT INTO \"public\".\"t\" () VALUES ();")
        );
    }

    #[test]
    fn nothing_to_write_is_refused() {
        let (target, set) = rows();
        let edits = BTreeMap::new();
        let deleted = BTreeSet::new();
        let changes = Changes {
            edits: &edits,
            added: 0,
            deleted: &deleted,
        };
        assert!(plan(&target, &set, &changes, &quote, false).is_err());
    }

    fn plan_of(
        target: &EditTarget,
        set: &violet_core::ResultSet,
        changes: &Changes<'_>,
        mysql: bool,
    ) -> Vec<String> {
        plan(target, set, changes, &quote, mysql)
            .expect("plan")
            .statements
    }

    fn target_of(columns: &[ColumnInfo], names: &[String]) -> Editing {
        target("public".into(), "t".into(), columns, names)
    }
}
