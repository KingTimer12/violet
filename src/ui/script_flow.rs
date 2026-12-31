//! Saving editors as scripts and opening them again.
//!
//! A script saved with ⌘/Ctrl + S belongs to its editor's connection and
//! database: it goes to Violet's scripts folder, under them, and the tree
//! lists it under the connection. Opening it puts the editor back on that
//! database. "Save as" and "Open" take `.sql` files from anywhere.

use std::path::{Path, PathBuf};

use violet_app::ProfileService;
use violet_core::ConnectionId;
use violet_storage::{ScriptStore, scripts};

use super::state::{Explorer, Link};

/// The saved connection and database a session runs on, which its scripts
/// are saved for.
pub(crate) fn script_target(
    profiles: &ProfileService,
    explorer: &Explorer,
    session: ConnectionId,
) -> Option<(ConnectionId, String)> {
    if let Some((parent, database)) = explorer.opened.get(&session) {
        return Some((*parent, database.clone()));
    }
    let profile = profiles.get(session)?;
    let database = match explorer.link(session) {
        Link::Online(server) if !server.database.is_empty() => server.database.clone(),
        _ => profile.database.clone(),
    };
    (!database.is_empty()).then_some((session, database))
}

/// The session for `database` of saved connection `parent`: the
/// connection's own when it is its database, else one of its own, made the
/// first time it is asked for.
pub(crate) fn database_session(
    profiles: &ProfileService,
    explorer: &mut Explorer,
    parent: ConnectionId,
    database: &str,
) -> Option<ConnectionId> {
    let profile = profiles.get(parent)?;
    let own = match explorer.link(parent) {
        Link::Online(server) => server.database == database,
        _ => profile.database == database,
    };
    if own {
        return Some(parent);
    }
    Some(explorer.opened(parent, database).unwrap_or_else(|| {
        let id = ConnectionId::new();
        explorer.opened.insert(id, (parent, database.to_owned()));
        id
    }))
}

/// What the file of a restored editor holds, `None` when it is gone, and
/// the session of its database when it is in the scripts folder.
pub(crate) fn reattach(
    store: &ScriptStore,
    profiles: &ProfileService,
    explorer: &mut Explorer,
    path: &Path,
) -> (Option<String>, Option<ConnectionId>) {
    let session = store
        .locate(path)
        .and_then(|saved| database_session(profiles, explorer, saved.connection, &saved.database));
    (scripts::read(path).ok(), session)
}

/// `connection · database`, as the user knows them.
pub(crate) fn target_name(
    profiles: &ProfileService,
    connection: ConnectionId,
    database: &str,
) -> String {
    let name = profiles.get(connection).map_or_else(
        || "connection".to_owned(),
        violet_core::ConnectionProfile::display_name,
    );
    format!("{name} · {database}")
}

/// Where the last script was saved, else the scripts folder.
pub(crate) fn last_folder(last: &str, store: &ScriptStore) -> Option<PathBuf> {
    let folder = PathBuf::from(last);
    if !last.is_empty() && folder.is_dir() {
        return Some(folder);
    }
    store.root().is_dir().then(|| store.root().to_path_buf())
}

/// Moves a script, with its history, to a path nothing is at.
fn relocate(store: &ScriptStore, from: &Path, to: &Path) -> Result<(), String> {
    scripts::rename(from, to).map_err(|error| error.to_string())?;
    store.move_revisions(from, to);
    Ok(())
}

/// Moves a script of the scripts folder to another folder of its database.
/// `None` for a file kept elsewhere.
pub(crate) fn move_to_folder(
    store: &ScriptStore,
    path: &Path,
    folder: &str,
) -> Result<Option<PathBuf>, String> {
    let (Some(saved), Some(file_name)) = (store.locate(path), path.file_name()) else {
        return Ok(None);
    };
    let to = store
        .folder_path(saved.connection, &saved.database, folder)
        .join(file_name);
    if to.exists() {
        return Err(format!(
            "That folder already has a script named {}.",
            saved.name
        ));
    }
    relocate(store, path, &to)?;
    Ok(Some(to))
}

/// Where the script at `path` is saved to now: one of the scripts folder
/// follows its editor to another connection or database, `target`.
pub(crate) fn follow_target(
    store: &ScriptStore,
    path: &Path,
    target: Option<(ConnectionId, String)>,
    target_name: impl FnOnce(ConnectionId, &str) -> String,
) -> Result<PathBuf, String> {
    let (Some(saved), Some((connection, database))) = (store.locate(path), target) else {
        return Ok(path.to_path_buf());
    };
    if (saved.connection, &saved.database) == (connection, &database) {
        return Ok(path.to_path_buf());
    }
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or(scripts::EXTENSION);
    let moved = store.path_in(connection, &database, &saved.folder, &saved.name, extension);
    if moved.exists() {
        return Err(format!(
            "{} already has a script named {}.",
            target_name(connection, &database),
            saved.name
        ));
    }
    relocate(store, path, &moved)?;
    Ok(moved)
}

/// Renames a script's file to `name`, in the folder it is in; its history
/// goes with it. Returns where it is now.
pub(crate) fn rename_file(store: &ScriptStore, path: &Path, name: &str) -> Result<PathBuf, String> {
    if name.contains(['/', '\\']) {
        return Err("A name cannot hold / or \\.".into());
    }
    let extension = path.extension().and_then(|extension| extension.to_str());
    let to = match (store.locate(path), extension) {
        (Some(saved), Some(extension)) => store.path_in(
            saved.connection,
            &saved.database,
            &saved.folder,
            name,
            extension,
        ),
        (_, Some(extension)) => path.with_file_name(format!("{name}.{extension}")),
        (_, None) => path.with_file_name(name),
    };
    if to == path {
        return Ok(to);
    }
    if to.exists() {
        return Err("A script with this name is already saved here.".into());
    }
    if path.exists() {
        relocate(store, path, &to)?;
    }
    Ok(to)
}

/// Writes a script and keeps this version of it, with `note`. Returns its
/// title.
pub(crate) fn write(
    store: &ScriptStore,
    path: &Path,
    text: &str,
    note: &violet_storage::RevisionNote,
) -> violet_core::Result<String> {
    scripts::write(path, text)?;
    if let Err(error) = store.record_revision(path, text, note) {
        log::warn!("script history: {error}");
    }
    Ok(script_title(store, path))
}

/// A tab's title for the script at `path`: its name as saved.
pub(crate) fn script_title(store: &ScriptStore, path: &Path) -> String {
    store.locate(path).map_or_else(
        || {
            path.file_stem()
                .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
        },
        |saved| saved.name,
    )
}

/// The title and text of the question about unsaved scripts.
pub(crate) fn close_question(names: &[String], quit: bool) -> (&'static str, String) {
    let title = if quit {
        "Save changes before closing?"
    } else {
        "Save changes?"
    };
    let text = match names {
        [name] => format!(
            "\u{201C}{name}\u{201D} has changes not saved to its file. They are lost if you don\u{2019}t save them."
        ),
        names => format!(
            "{} scripts have changes not saved to their files: {}. They are lost if you don\u{2019}t save them.",
            names.len(),
            names.join(", ")
        ),
    };
    (title, text)
}
