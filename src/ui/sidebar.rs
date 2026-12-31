//! The connections tree: connections, schemas, object groups, objects and
//! columns, loaded as they are expanded.

use violet_core::ConnectionId;

use super::state::{Explorer, Link};

/// The databases of a connection the user picked to see, all when none
/// were. The connection's own is always among them.
pub fn picked_databases<'a>(
    explorer: &Explorer,
    id: ConnectionId,
    all: &'a [String],
) -> Vec<&'a String> {
    let picked = explorer.database_filters.get(&Explorer::database_scope(id));
    let own = match explorer.link(id) {
        Link::Online(server) => Some(server.database.as_str()),
        _ => None,
    };
    all.iter()
        .filter(|name| {
            picked.is_none_or(|picked| picked.contains(*name)) || own == Some(name.as_str())
        })
        .collect()
}

/// `1234567` as `1.2M`.
pub fn compact_count(count: i64) -> String {
    #[expect(clippy::cast_precision_loss, reason = "counts are shown rounded")]
    let value = count as f64;
    if count >= 1_000_000_000 {
        format!("{:.1}B", value / 1e9)
    } else if count >= 1_000_000 {
        format!("{:.1}M", value / 1e6)
    } else if count >= 1_000 {
        format!("{:.1}k", value / 1e3)
    } else {
        count.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_are_compact() {
        assert_eq!(compact_count(999), "999");
        assert_eq!(compact_count(1_250), "1.2k");
        assert_eq!(compact_count(3_400_000), "3.4M");
    }
}
