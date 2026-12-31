//! How a grid cell shows its value: as text, booleans as check boxes,
//! geometry as well-known text, and foreign keys as links to the row they
//! point at.

use std::borrow::Cow;

use violet_core::ColumnMeta;

/// How a column's values show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Text,
    /// A check box, for the values that read as true or false.
    Boolean,
    /// Well-known binary (`PostGIS`, MySQL), shown as well-known text.
    Geometry,
}

impl Look {
    pub fn of(column: &ColumnMeta) -> Self {
        let Some(name) = &column.type_name else {
            return Self::Text;
        };
        match name.to_ascii_lowercase().as_str() {
            // MySQL keeps `BOOLEAN` as `tinyint(1)`.
            "bool" | "boolean" | "tinyint(1)" => Self::Boolean,
            "geometry" | "geography" => Self::Geometry,
            _ => Self::Text,
        }
    }
}

/// The value of a boolean cell, as the databases spell it.
pub fn boolean(text: &str) -> Option<bool> {
    match text {
        "t" | "true" | "TRUE" | "1" => Some(true),
        "f" | "false" | "FALSE" | "0" => Some(false),
        _ => None,
    }
}

/// A boolean cell's value flipped, spelt as the database spelt it.
pub fn toggled(text: &str) -> Option<&'static str> {
    Some(match text {
        "t" => "f",
        "f" => "t",
        "true" => "false",
        "false" => "true",
        "TRUE" => "FALSE",
        "FALSE" => "TRUE",
        "1" => "0",
        "0" => "1",
        _ => return None,
    })
}

/// The text a geometry value shows: its well-known text, or the value
/// itself when it does not read as geometry.
pub fn geometry_text(text: &str) -> Cow<'_, str> {
    crate::geometry::wkt(text).map_or(Cow::Borrowed(text), Cow::Owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_follow_the_type() {
        let column = |name: &str| ColumnMeta {
            name: "c".into(),
            type_name: Some(name.into()),
            numeric: false,
        };
        assert_eq!(Look::of(&column("bool")), Look::Boolean);
        assert_eq!(Look::of(&column("BOOLEAN")), Look::Boolean);
        assert_eq!(Look::of(&column("tinyint(1)")), Look::Boolean);
        assert_eq!(Look::of(&column("tinyint")), Look::Text);
        assert_eq!(Look::of(&column("geography")), Look::Geometry);
        assert_eq!(boolean("t"), Some(true));
        assert_eq!(boolean("0"), Some(false));
        assert_eq!(boolean("2"), None);
        assert_eq!(toggled("t"), Some("f"));
        assert_eq!(toggled("FALSE"), Some("TRUE"));
        assert_eq!(toggled("1"), Some("0"));
        assert_eq!(toggled("2"), None);
    }
}
