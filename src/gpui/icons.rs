//! Violet's own icons, added to the Lucide set higanbana-gpui ships. Both
//! are white masks tinted at paint time.

use higanbana_gpui::IconSet;

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        IconSet::new()
            $(.add($name, include_bytes!(concat!("../../assets/icons/", $name, ".svg"))))*
    };
}

pub fn set() -> IconSet {
    icons![
        "database",
        "table",
        "key",
        "layers",
        "file-code",
        "braces",
        "hash",
        "box",
        "server",
        "plug",
        "power",
        "terminal",
        "stop",
        "rows",
        "columns",
        "lock",
        "pencil",
        "trash-2",
        "zap",
        "link",
        "download",
        "folder-open",
        "archive",
        "archive-restore",
        "activity",
        "keyboard",
        "loader",
        "bot",
        "sparkles",
        "save",
        "package",
        "funnel",
        "chevrons-down",
        "type",
        "list",
        "list-ordered",
        "shapes",
        "workflow",
        "code",
        "undo-2",
        "arrow-up-right",
        "globe",
        "clock",
        "monitor",
        "settings",
        "shield-alert",
        "postgresql",
        "mysql",
        "mariadb",
        "sqlite",
        "logo",
    ]
}
