//! A key-value database's keys in the tree: listing them a page at a time,
//! and changing one from its menu (TTL, name, delete).

use violet_core::{ConnectionId, QueryOutput};
use violet_lang::redis::actions;

/// What the key's menu asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyOp {
    Ttl,
    Rename,
    Delete,
}

/// The dialog changing one key.
pub struct KeyDialog {
    pub connection: ConnectionId,
    pub schema: String,
    pub key: String,
    pub op: KeyOp,
    /// Seconds to live, or the new name.
    pub text: String,
}

/// Commands run for the tree, waiting for their answer.
pub struct Pending {
    pub connection: ConnectionId,
    pub schema: String,
    pub done: String,
}

impl KeyDialog {
    /// The commands the dialog's answer runs, or why it cannot.
    pub fn script(&self) -> std::result::Result<String, String> {
        match self.op {
            KeyOp::Delete => Ok(actions::delete(&[self.key.as_str()])),
            KeyOp::Rename => {
                let to = self.text.trim();
                if to.is_empty() || to == self.key {
                    return Err("Type the key's new name".into());
                }
                Ok(actions::rename(&self.key, to))
            }
            KeyOp::Ttl => {
                let text = self.text.trim();
                if text.is_empty() {
                    return Ok(actions::expire(&self.key, None));
                }
                match text.parse::<u64>() {
                    Ok(0) | Err(_) => Err(
                        "Type a number of seconds, or leave it empty to keep the key for ever"
                            .into(),
                    ),
                    Ok(seconds) => Ok(actions::expire(&self.key, Some(seconds))),
                }
            }
        }
    }

    pub fn done(&self) -> String {
        match self.op {
            KeyOp::Delete => format!("Deleted {}", self.key),
            KeyOp::Rename => format!("Renamed {} to {}", self.key, self.text.trim()),
            KeyOp::Ttl if self.text.trim().is_empty() => format!("{} no longer expires", self.key),
            KeyOp::Ttl => format!("{} expires in {} s", self.key, self.text.trim()),
        }
    }
}

/// Why a command answered that it changed nothing.
pub const REFUSED: &str =
    "The key does not exist any more, had no expiry to remove, or the new name is taken.";

/// Whether the server changed nothing: a rename onto an existing key
/// answers 0 rather than fail.
pub fn refused(output: &QueryOutput) -> bool {
    output.sets.iter().any(|set| {
        set.columns.first().is_some_and(|c| c.name == "integer")
            && set.rows.get(0, 0).flatten() == Some("0")
    })
}

/// The title of the dialog for `op`, what it says, and its button.
pub const fn wording(op: KeyOp) -> (&'static str, &'static str, &'static str) {
    match op {
        KeyOp::Ttl => (
            "Time to live",
            "Seconds until the key expires. Leave it empty to keep it for ever.",
            "Set TTL",
        ),
        KeyOp::Rename => (
            "Rename key",
            "The new name. Violet will not overwrite a key that already has it.",
            "Rename",
        ),
        KeyOp::Delete => (
            "Delete key?",
            "The key and its value are removed from the server. This cannot be undone.",
            "Delete",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dialog(op: KeyOp, text: &str) -> KeyDialog {
        KeyDialog {
            connection: ConnectionId::new(),
            schema: "db0".into(),
            key: "user:1".into(),
            op,
            text: text.into(),
        }
    }

    #[test]
    fn answers_become_commands() {
        assert_eq!(
            dialog(KeyOp::Ttl, " 60 ").script().as_deref(),
            Ok("EXPIRE user:1 60")
        );
        assert_eq!(
            dialog(KeyOp::Ttl, "").script().as_deref(),
            Ok("PERSIST user:1")
        );
        assert!(dialog(KeyOp::Ttl, "soon").script().is_err());
        assert_eq!(
            dialog(KeyOp::Rename, "user 2").script().as_deref(),
            Ok("RENAMENX user:1 \"user 2\"")
        );
        assert!(dialog(KeyOp::Rename, "user:1").script().is_err());
        assert_eq!(
            dialog(KeyOp::Delete, "").script().as_deref(),
            Ok("UNLINK user:1")
        );
    }
}
