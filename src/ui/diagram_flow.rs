//! Reading the columns of a whole schema at once, for a diagram: table by
//! table, a thousand of them are a thousand round trips.

use violet_core::driver::string_literal;
use violet_core::{ColumnInfo, ResultSet};

use crate::dialect::Family;

/// The query that lists the columns of `schema`'s tables, those named past
/// `after` when it is given: table, column, type, nullable, default,
/// primary key and comment, as the providers list one table's. `None` when
/// the database has no way Violet knows, or a name cannot be written safely.
pub fn columns_sql(family: Family, schema: &str, after: Option<&str>) -> Option<String> {
    let name = schema;
    let schema = string_literal(schema)?;
    let after = match after {
        Some(after) => Some(string_literal(after)?),
        None => None,
    };
    let past = |column: &str| {
        (after.as_ref()).map_or_else(String::new, |after| format!("AND {column} > {after} "))
    };
    Some(match family {
        Family::Postgres => format!(
            "SELECT c.relname, a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod), \
             CASE WHEN a.attnotnull THEN 0 ELSE 1 END, \
             pg_catalog.pg_get_expr(d.adbin, d.adrelid), \
             CASE WHEN a.attnum = ANY (i.indkey) THEN 1 ELSE 0 END, \
             pg_catalog.col_description(a.attrelid, a.attnum) \
             FROM pg_catalog.pg_attribute a \
             JOIN pg_catalog.pg_class c ON c.oid = a.attrelid \
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
             LEFT JOIN pg_catalog.pg_index i ON i.indrelid = a.attrelid AND i.indisprimary \
             WHERE n.nspname = {schema} AND c.relkind IN ('r', 'p', 'f') \
             AND a.attnum > 0 AND NOT a.attisdropped {}\
             ORDER BY c.relname, a.attnum",
            past("c.relname")
        ),
        Family::MySql => format!(
            "SELECT TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE = 'YES', COLUMN_DEFAULT, \
             COLUMN_KEY = 'PRI', NULLIF(COLUMN_COMMENT, '') \
             FROM information_schema.COLUMNS \
             WHERE TABLE_SCHEMA = {schema} {}\
             ORDER BY TABLE_NAME, ORDINAL_POSITION",
            past("TABLE_NAME")
        ),
        Family::Sqlite => format!(
            "SELECT m.name, c.name, c.type, c.\"notnull\" = 0 AND c.pk = 0, c.dflt_value, \
             c.pk > 0, NULL \
             FROM \"{}\".sqlite_schema m JOIN pragma_table_xinfo(m.name, {schema}) c \
             WHERE m.type = 'table' AND c.hidden <> 1 {}\
             ORDER BY m.name, c.cid",
            name.replace('"', "\"\""),
            past("m.name")
        ),
        Family::Other => return None,
    })
}

/// The answer to [`columns_sql`]: each table with its columns, and the name
/// to go on after when the server's rows were cut at the limit. The table it
/// was cut in is left for the next query.
pub fn columns_read(set: &ResultSet) -> (Vec<(String, Vec<ColumnInfo>)>, Option<String>) {
    let mut tables: Vec<(String, Vec<ColumnInfo>)> = Vec::new();
    for row in set.rows.iter() {
        let cell = |at: usize| row.get(at).flatten();
        let (Some(table), Some(name)) = (cell(0), cell(1)) else {
            continue;
        };
        let column = ColumnInfo {
            name: name.to_owned(),
            data_type: cell(2).unwrap_or_default().to_owned(),
            nullable: cell(3) == Some("1"),
            default: cell(4).map(str::to_owned),
            primary_key: cell(5) == Some("1"),
            comment: cell(6).map(str::to_owned),
        };
        match tables.last_mut() {
            Some((last, columns)) if last == table => columns.push(column),
            _ => tables.push((table.to_owned(), vec![column])),
        }
    }
    let next = if set.truncated && tables.len() > 1 {
        tables.pop();
        tables.last().map(|(name, _)| name.clone())
    } else {
        None
    };
    (tables, next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(rows: &[[Option<&str>; 7]], truncated: bool) -> ResultSet {
        let mut set = ResultSet {
            rows: violet_core::Rows::new(7),
            truncated,
            ..ResultSet::default()
        };
        for row in rows {
            set.rows.push(*row);
        }
        set
    }

    #[test]
    fn names_are_quoted_or_refused() {
        let sql = columns_sql(Family::Postgres, "o'k", Some("t'1")).expect("a query");
        assert!(sql.contains("= 'o''k'") && sql.contains("c.relname > 't''1' ORDER"));
        let sql = columns_sql(Family::Sqlite, "a\"b", None).expect("a query");
        assert!(sql.contains("\"a\"\"b\".sqlite_schema"));
        assert!(columns_sql(Family::MySql, "a\\", None).is_none());
        assert!(columns_sql(Family::Other, "public", None).is_none());
    }

    #[test]
    fn rows_group_by_table_and_a_cut_table_waits() {
        let row = |table, name, pk| {
            [
                Some(table),
                Some(name),
                Some("int"),
                Some("0"),
                None,
                Some(pk),
                None,
            ]
        };
        let rows = [row("a", "id", "1"), row("a", "x", "0"), row("b", "id", "1")];
        let (tables, next) = columns_read(&answer(&rows, false));
        assert_eq!((tables.len(), next), (2, None));
        assert!(tables[0].1[0].primary_key && !tables[0].1[1].primary_key);
        let (tables, next) = columns_read(&answer(&rows, true));
        assert_eq!((tables.len(), next.as_deref()), (1, Some("a")));
    }
}
