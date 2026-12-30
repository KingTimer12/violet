//! Renaming with F2: a tab, the script file behind it, or a table or view.

use violet_core::ObjectKind;

use super::definition_flow::Family;

fn double(ident: &str) -> String {
    format!("\"{}\"", ident.replace('"', "\"\""))
}

fn tick(ident: &str) -> String {
    format!("`{}`", ident.replace('`', "``"))
}

/// The statement that renames the `kind` `schema.name` to `to`, when this
/// database and kind of object have one.
pub fn relation_rename_sql(
    family: Family,
    kind: ObjectKind,
    schema: &str,
    name: &str,
    to: &str,
) -> Option<String> {
    match family {
        Family::Postgres => {
            let what = match kind {
                ObjectKind::Table => "TABLE",
                ObjectKind::View => "VIEW",
                ObjectKind::MaterializedView => "MATERIALIZED VIEW",
                ObjectKind::ForeignTable => "FOREIGN TABLE",
                ObjectKind::Sequence => "SEQUENCE",
                ObjectKind::Function | ObjectKind::Key => return None,
            };
            Some(format!(
                "ALTER {what} {}.{} RENAME TO {}",
                double(schema),
                double(name),
                double(to)
            ))
        }
        Family::MySql => matches!(kind, ObjectKind::Table | ObjectKind::View).then(|| {
            format!(
                "RENAME TABLE {}.{} TO {}.{}",
                tick(schema),
                tick(name),
                tick(schema),
                tick(to)
            )
        }),
        Family::Sqlite => matches!(kind, ObjectKind::Table).then(|| {
            format!(
                "ALTER TABLE {}.{} RENAME TO {}",
                double(schema),
                double(name),
                double(to)
            )
        }),
        Family::Other => None,
    }
}

/// PostgreSQL's alone.
pub fn rename_schema_sql(from: &str, to: &str) -> String {
    format!("ALTER SCHEMA {} RENAME TO {}", double(from), double(to))
}

/// PostgreSQL's alone.
pub fn rename_database_sql(from: &str, to: &str) -> String {
    format!("ALTER DATABASE {} RENAME TO {}", double(from), double(to))
}

pub fn create_database_sql(family: Family, name: &str) -> String {
    format!("CREATE DATABASE {}", database_ident(family, name))
}

pub fn drop_database_sql(family: Family, name: &str) -> String {
    format!("DROP DATABASE {}", database_ident(family, name))
}

fn database_ident(family: Family, name: &str) -> String {
    match family {
        Family::MySql => tick(name),
        _ => double(name),
    }
}

/// What must be typed to delete database `name`: a number too, so that it
/// never happens by a slip.
pub fn drop_phrase(name: &str) -> String {
    let number =
        std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), name)
            % 900_000
            + 100_000;
    format!("{name}-{number}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_quoted_in_what_changes_the_server() {
        assert_eq!(
            relation_rename_sql(Family::Postgres, ObjectKind::View, "a", "b\"c", "d").as_deref(),
            Some("ALTER VIEW \"a\".\"b\"\"c\" RENAME TO \"d\"")
        );
        assert_eq!(
            relation_rename_sql(Family::MySql, ObjectKind::Table, "s", "a", "b`c").as_deref(),
            Some("RENAME TABLE `s`.`a` TO `s`.`b``c`")
        );
        assert!(
            relation_rename_sql(Family::Postgres, ObjectKind::Function, "s", "f", "g").is_none()
        );
        assert_eq!(
            drop_database_sql(Family::MySql, "a`b"),
            "DROP DATABASE `a``b`"
        );
        assert_eq!(
            create_database_sql(Family::Postgres, "a\"b"),
            "CREATE DATABASE \"a\"\"b\""
        );
        let phrase = drop_phrase("shop");
        let number = phrase.strip_prefix("shop-").expect("the name first");
        assert_eq!(number.len(), 6);
    }
}
