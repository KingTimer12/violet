//! Keyboard shortcuts. `COMMAND` is ⌘ on macOS and Ctrl elsewhere.
//!
//! Each command has a default the user can change; the changes are kept in
//! the settings by command name, as text such as `Command+Shift+F`.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;
use std::sync::RwLock;

/// A key, by the name the settings keep it under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key(&'static str);

/// The keys whose name is not how a keystroke spells them.
const NAMED: [(&str, &str); 26] = [
    ("Enter", "enter"),
    ("Escape", "escape"),
    ("Tab", "tab"),
    ("Space", "space"),
    ("Backspace", "backspace"),
    ("Delete", "delete"),
    ("Insert", "insert"),
    ("Up", "up"),
    ("Down", "down"),
    ("Left", "left"),
    ("Right", "right"),
    ("Home", "home"),
    ("End", "end"),
    ("PageUp", "pageup"),
    ("PageDown", "pagedown"),
    ("Period", "."),
    ("Slash", "/"),
    ("Comma", ","),
    ("Semicolon", ";"),
    ("Minus", "-"),
    ("Equals", "="),
    ("Backtick", "`"),
    ("OpenBracket", "["),
    ("CloseBracket", "]"),
    ("Backslash", "\\"),
    ("Quote", "'"),
];

/// Letters, digits and function keys: a keystroke spells them in lower
/// case.
const PLAIN: [&str; 60] = [
    "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S",
    "T", "U", "V", "W", "X", "Y", "Z", "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "F1",
    "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
    "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23", "F24",
];

impl Key {
    pub fn all() -> impl Iterator<Item = Self> {
        let named = NAMED.iter().map(|(name, _)| *name);
        named.chain(PLAIN).map(Self)
    }

    /// How a keystroke spells it: `enter`, `.`, `f5`.
    pub fn token(self) -> String {
        NAMED.iter().find(|(name, _)| *name == self.0).map_or_else(
            || self.0.to_ascii_lowercase(),
            |(_, token)| (*token).to_owned(),
        )
    }

    fn from_name(name: &str) -> Option<Self> {
        Self::all().find(|key| key.0.eq_ignore_ascii_case(name))
    }
}

/// The keys held with another; `command` is ⌘ on macOS and Ctrl elsewhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub command: bool,
    pub alt: bool,
    pub shift: bool,
}

impl Modifiers {
    const NONE: Self = Self {
        command: false,
        alt: false,
        shift: false,
    };
    pub const COMMAND: Self = Self {
        command: true,
        ..Self::NONE
    };
    const COMMAND_SHIFT: Self = Self {
        shift: true,
        ..Self::COMMAND
    };
}

/// A key and what is held with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    pub modifiers: Modifiers,
    pub key: Key,
}

impl Shortcut {
    pub const fn new(modifiers: Modifiers, key: Key) -> Self {
        Self { modifiers, key }
    }
}

/// What a shortcut does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    RunStatement,
    RunScript,
    Cancel,
    Explain,
    ExplainAnalyze,
    NewEditor,
    CloseTab,
    NewConnection,
    ToggleSidebar,
    Save,
    SaveAs,
    Open,
    History,
    Find,
    Replace,
    Format,
    Comment,
    Refresh,
    Rename,
    EditConnection,
    AskAi,
    ToggleAgent,
}

impl Command {
    /// Every command, in the order the shortcuts dialog lists them.
    pub const ALL: [Self; 22] = [
        Self::RunStatement,
        Self::RunScript,
        Self::Cancel,
        Self::Explain,
        Self::ExplainAnalyze,
        Self::NewEditor,
        Self::CloseTab,
        Self::NewConnection,
        Self::ToggleSidebar,
        Self::Save,
        Self::SaveAs,
        Self::Open,
        Self::History,
        Self::Find,
        Self::Replace,
        Self::Format,
        Self::Comment,
        Self::Refresh,
        Self::Rename,
        Self::EditConnection,
        Self::AskAi,
        Self::ToggleAgent,
    ];

    /// The name its shortcut is kept under in the settings.
    pub const fn key(self) -> &'static str {
        match self {
            Self::RunStatement => "run-statement",
            Self::RunScript => "run-script",
            Self::Cancel => "cancel",
            Self::Explain => "explain",
            Self::ExplainAnalyze => "explain-analyze",
            Self::NewEditor => "new-editor",
            Self::CloseTab => "close-tab",
            Self::NewConnection => "new-connection",
            Self::ToggleSidebar => "toggle-sidebar",
            Self::Save => "save",
            Self::SaveAs => "save-as",
            Self::Open => "open",
            Self::History => "history",
            Self::Find => "find",
            Self::Replace => "replace",
            Self::Format => "format",
            Self::Comment => "comment",
            Self::Refresh => "refresh",
            Self::Rename => "rename",
            Self::EditConnection => "edit-connection",
            Self::AskAi => "ask-ai",
            Self::ToggleAgent => "toggle-agent",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::RunStatement => "Run statement under cursor",
            Self::RunScript => "Run whole script",
            Self::Cancel => "Cancel running query",
            Self::Explain => "Explain plan",
            Self::ExplainAnalyze => "Explain analyze",
            Self::NewEditor => "New SQL editor",
            Self::CloseTab => "Close tab",
            Self::NewConnection => "New connection",
            Self::ToggleSidebar => "Toggle sidebar",
            Self::Save => "Save script",
            Self::SaveAs => "Save script as",
            Self::Open => "Open script",
            Self::History => "Query history",
            Self::Find => "Find",
            Self::Replace => "Replace",
            Self::Format => "Format SQL",
            Self::Comment => "Comment lines out",
            Self::Refresh => "Refresh",
            Self::Rename => "Rename",
            Self::EditConnection => "Edit connection",
            Self::AskAi => "Ask AI for a query",
            Self::ToggleAgent => "Toggle agent panel",
        }
    }

    pub const fn default_shortcut(self) -> Shortcut {
        let (modifiers, key) = match self {
            Self::RunStatement => (Modifiers::COMMAND, Key("Enter")),
            Self::RunScript => (Modifiers::COMMAND_SHIFT, Key("Enter")),
            Self::Cancel => (Modifiers::COMMAND, Key("Period")),
            Self::Explain => (Modifiers::COMMAND, Key("E")),
            Self::ExplainAnalyze => (Modifiers::COMMAND_SHIFT, Key("E")),
            Self::NewEditor => (Modifiers::COMMAND, Key("T")),
            Self::CloseTab => (Modifiers::COMMAND, Key("W")),
            Self::NewConnection => (Modifiers::COMMAND, Key("N")),
            Self::ToggleSidebar => (Modifiers::COMMAND, Key("B")),
            Self::Save => (Modifiers::COMMAND, Key("S")),
            Self::SaveAs => (Modifiers::COMMAND_SHIFT, Key("S")),
            Self::Open => (Modifiers::COMMAND, Key("O")),
            Self::History => (Modifiers::COMMAND, Key("Y")),
            Self::Find => (Modifiers::COMMAND, Key("F")),
            Self::Replace => (Modifiers::COMMAND, Key("H")),
            Self::Format => (Modifiers::COMMAND_SHIFT, Key("F")),
            Self::Comment => (Modifiers::COMMAND, Key("Slash")),
            Self::Refresh => (Modifiers::NONE, Key("F5")),
            Self::Rename => (Modifiers::NONE, Key("F2")),
            Self::EditConnection => (Modifiers::NONE, Key("F4")),
            Self::AskAi => (Modifiers::COMMAND, Key("K")),
            Self::ToggleAgent => (Modifiers::COMMAND, Key("I")),
        };
        Shortcut::new(modifiers, key)
    }
}

type Keymap = [Shortcut; Command::ALL.len()];

const DEFAULTS: Keymap = {
    let mut keymap = [Shortcut::new(Modifiers::NONE, Key("A")); Command::ALL.len()];
    let mut index = 0;
    while index < keymap.len() {
        keymap[index] = Command::ALL[index].default_shortcut();
        index += 1;
    }
    keymap
};

/// The shortcuts in force. Global, as every view reads them.
static KEYMAP: RwLock<Keymap> = RwLock::new(DEFAULTS);

/// `command`'s shortcut.
pub fn get(command: Command) -> Shortcut {
    KEYMAP.read().map_or_else(
        |_| command.default_shortcut(),
        |keymap| keymap[command as usize],
    )
}

/// Puts the user's shortcuts, by command name, over the defaults. Names
/// or shortcuts not understood are left out.
pub fn apply(changed: &BTreeMap<String, String>) {
    let mut keymap = DEFAULTS;
    for command in Command::ALL {
        if let Some(shortcut) = changed
            .get(command.key())
            .and_then(|text| text.parse().ok())
        {
            keymap[command as usize] = shortcut;
        }
    }
    if let Ok(mut current) = KEYMAP.write() {
        *current = keymap;
    }
}

/// The command `shortcut` is taken by, if any.
pub fn taken_by(shortcut: Shortcut) -> Option<Command> {
    Command::ALL
        .into_iter()
        .find(|command| get(*command) == shortcut)
}

/// As the settings keep it: `Command+Shift+F`.
impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let modifiers = self.modifiers;
        for (on, name) in [
            (modifiers.command, "Command+"),
            (modifiers.alt, "Alt+"),
            (modifiers.shift, "Shift+"),
        ] {
            if on {
                f.write_str(name)?;
            }
        }
        f.write_str(self.key.0)
    }
}

/// Whether `shortcut` is one text fields need: copying, pasting, undoing.
pub fn reserved(shortcut: Shortcut) -> bool {
    let modifiers = shortcut.modifiers;
    modifiers.command
        && !modifiers.alt
        && matches!(
            (shortcut.key.0, modifiers.shift),
            ("A" | "C" | "V" | "X" | "Z" | "Space", false) | ("Z" | "C", true)
        )
}

/// A text that is no shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotAShortcut;

impl fmt::Display for NotAShortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a shortcut: a key after any of Command, Alt and Shift")
    }
}

impl std::error::Error for NotAShortcut {}

/// Reads what [`Display`](fmt::Display) writes; `Ctrl` and `Cmd` stand for
/// `Command`.
impl FromStr for Shortcut {
    type Err = NotAShortcut;

    fn from_str(text: &str) -> Result<Self, NotAShortcut> {
        let (names, key) = match text.rsplit_once('+') {
            Some((names, key)) => (Some(names), key),
            None => (None, text),
        };
        let key = Key::from_name(key.trim()).ok_or(NotAShortcut)?;
        let mut modifiers = Modifiers::NONE;
        for name in names.into_iter().flat_map(|names| names.split('+')) {
            match name.trim().to_ascii_lowercase().as_str() {
                "command" | "ctrl" | "cmd" => modifiers.command = true,
                "alt" | "option" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                _ => return Err(NotAShortcut),
            }
        }
        Ok(Self::new(modifiers, key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_read_back_as_written() {
        for command in Command::ALL {
            let shortcut = command.default_shortcut();
            assert_eq!(shortcut.to_string().parse(), Ok(shortcut));
        }
        assert_eq!(
            "Ctrl+Alt+K".parse(),
            Ok(Shortcut::new(
                Modifiers {
                    alt: true,
                    ..Modifiers::COMMAND
                },
                Key("K")
            ))
        );
        for wrong in ["Hyper+K", "Alt+AltLeft", "Command+Nope", "", "+"] {
            assert_eq!(wrong.parse::<Shortcut>(), Err(NotAShortcut), "{wrong}");
        }
    }

    #[test]
    fn defaults_are_all_different() {
        for (index, a) in DEFAULTS.iter().enumerate() {
            for b in &DEFAULTS[index + 1..] {
                assert_ne!(a, b);
            }
        }
        assert!(
            Command::ALL
                .iter()
                .enumerate()
                .all(|(index, command)| *command as usize == index)
        );
    }
}
