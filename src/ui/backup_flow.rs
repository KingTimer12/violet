//! Workspace backups: the open workspace exported to an encrypted
//! `.dbv2bak` file, or such a file imported into it.
//!
//! Deriving the key (Argon2id) takes a moment and a few dozen megabytes,
//! so the work runs on a thread of its own and the dialog waits for it.

use std::path::PathBuf;

use violet_backup::workspace::{self, Source};
use violet_core::Secret;

/// Shortest export password accepted: the file may travel anywhere, and
/// only the password keeps what it holds.
const MIN_PASSWORD: usize = 12;

/// What the thread hands back.
pub enum Outcome {
    Exported(PathBuf),
    Opened(violet_backup::Bundle),
    Failed(String),
}

/// Why `password` cannot be used, if it cannot: to export, or to open a
/// backup.
pub fn password_problem(export: bool, password: &str, confirm: &str) -> Option<&'static str> {
    if export && password.chars().count() < MIN_PASSWORD {
        Some("Use at least 12 characters.")
    } else if export && password != confirm {
        Some("The passwords differ.")
    } else if password.is_empty() {
        Some("Enter the backup's password.")
    } else {
        None
    }
}

/// Seals a workspace into the file at `path`. Slow: not for the interface's
/// thread.
pub fn export_to(
    path: PathBuf,
    saved: &violet_core::ports::SavedProfiles,
    secrets: &dyn violet_core::ports::SecretStore,
    scripts: &std::path::Path,
    password: &Secret,
) -> Outcome {
    let source = Source {
        profiles: saved,
        secrets,
        scripts_dir: scripts,
        app_version: env!("CARGO_PKG_VERSION"),
    };
    workspace::export(&source, password)
        .and_then(|file| workspace::write_file(&path, &file))
        .map_or_else(
            |error| Outcome::Failed(error.to_string()),
            |()| Outcome::Exported(path),
        )
}

/// Opens the backup at `path`. Slow too.
pub fn open_file(path: &std::path::Path, password: &Secret) -> Outcome {
    workspace::read_file(path)
        .and_then(|file| workspace::open(&file, password))
        .map_or_else(|error| Outcome::Failed(error.to_string()), Outcome::Opened)
}
