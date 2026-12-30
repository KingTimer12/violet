//! The rows foreign keys point at, in an extra row of the grid.
//!
//! A foreign key's values show as links. Following one reads the rows of
//! the referenced table it points at and shows them in a row opened under
//! the one clicked, as a small grid whose foreign keys link on in turn:
//! each key followed is a step, and the breadcrumb goes back to any of
//! them. It works where the rows map back to one table (as for editing),
//! whose foreign keys the catalog lists.

use violet_core::{Dialect, ForeignKey};

/// Referenced rows read per step: a key usually points at one.
pub const ROWS: u64 = 50;

/// Referenced rows shown before the rest are left to "Open table".
pub const SHOWN: usize = 5;

/// Rows whose foreign keys can be followed: their columns, and one row.
pub struct Source<'a> {
    pub keys: &'a [ForeignKey],
    pub names: &'a [String],
    pub numeric: &'a [bool],
    pub row: &'a [Option<String>],
}

/// Per column in `names`: whether one of `keys` takes it.
pub fn link_columns(keys: &[ForeignKey], names: &[String]) -> Vec<bool> {
    names
        .iter()
        .map(|name| keys.iter().any(|key| key.columns.contains(name)))
        .collect()
}

/// The keys of `all` from `schema.table` whose columns are all among
/// `names`.
pub fn keys_of(all: &[ForeignKey], schema: &str, table: &str, names: &[String]) -> Vec<ForeignKey> {
    all.iter()
        .filter(|key| key.schema == schema && key.table == table)
        .filter(|key| key.columns.iter().all(|c| names.contains(c)))
        .cloned()
        .collect()
}

/// A key to follow, and its row's values.
pub struct Followed {
    pub key: ForeignKey,
    /// The values of the key's columns, in key order.
    pub values: Vec<String>,
    /// Whether each comes from a numeric column.
    numbers: Vec<bool>,
}

/// The key `source` has at `column`; `None` when no key takes the column,
/// or the row's key has a NULL.
pub fn followed(source: &Source<'_>, column: usize) -> Option<Followed> {
    let name = source.names.get(column)?;
    let key = source.keys.iter().find(|key| key.columns.contains(name))?;
    let mut values = Vec::with_capacity(key.columns.len());
    let mut numbers = Vec::with_capacity(key.columns.len());
    for name in &key.columns {
        let index = source.names.iter().position(|n| n == name)?;
        values.push(source.row.get(index).cloned().flatten()?);
        numbers.push(source.numeric[index]);
    }
    Some(Followed {
        key: key.clone(),
        values,
        numbers,
    })
}

impl Followed {
    /// The condition the referenced rows meet; `None` when a value cannot
    /// be written safely.
    pub fn filter(&self, dialect: violet_core::SqlDialect) -> Option<String> {
        let mut filter = Vec::with_capacity(self.values.len());
        let columns = self.key.ref_columns.iter();
        for ((column, value), numeric) in columns.zip(&self.values).zip(&self.numbers) {
            let literal = if *numeric && value.parse::<f64>().is_ok_and(f64::is_finite) {
                value.clone()
            } else {
                violet_core::string_literal(value)?
            };
            filter.push(format!("{} = {literal}", dialect.quote_ident(column)));
        }
        Some(filter.join(" AND "))
    }
}

/// Said when a value cannot be sent.
pub const UNSAFE_VALUE: &str = "The value holds characters that cannot be sent safely in a query.";
