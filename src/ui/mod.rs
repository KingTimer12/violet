//! What the interface decides without drawing: its state, what each dialog
//! says and sends, and what a click does. `gpui` draws it.

pub(crate) mod action;
pub(crate) mod agent_flow;
pub(crate) mod ai_flow;
pub(crate) mod assist;
pub(crate) mod backup_flow;
pub(crate) mod catalog_flow;
pub(crate) mod cells;
pub(crate) mod chrome;
pub(crate) mod copy_flow;
pub(crate) mod definition_flow;
pub(crate) mod diagram_flow;
pub(crate) mod edit_flow;
pub(crate) mod export_flow;
pub(crate) mod health_flow;
pub(crate) mod hints_flow;
pub(crate) mod history;
pub(crate) mod key_flow;
pub(crate) mod mcp_flow;
pub(crate) mod plan_view;
pub(crate) mod providers;
pub(crate) mod reference;
pub(crate) mod rename_flow;
pub(crate) mod results;
pub(crate) mod revisions_flow;
pub(crate) mod script_flow;
pub(crate) mod shortcuts;
pub mod sidebar;
pub(crate) mod state;
pub(crate) mod stats_flow;
pub(crate) mod tasks;
pub(crate) mod workspace;

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;

use violet_app::{Backend, CachePolicy, ExecOptions, ProfileService};
use violet_core::ports::QueryHistory;
use violet_core::{ConnectionId, ConnectionProfile};
use violet_storage::{JsonFile, ScriptStore};

use crate::settings::Settings;
use crate::sql;
use state::Explorer;
use workspace::SavedSession;

/// The most queries the history keeps.
pub const HISTORY_SIZE: usize = 5_000;

/// Everything the interface needs from the rest of the app.
pub struct Services {
    pub backend: Backend,
    pub profiles: ProfileService,
    pub settings: JsonFile<Settings>,
    /// Where providers are installed, to show in their dialog.
    pub providers_dir: PathBuf,
    pub history: Arc<dyn QueryHistory>,
    /// The editors open last time.
    pub session: JsonFile<SavedSession>,
    pub scripts: ScriptStore,
    /// Where each workspace keeps its files.
    pub dirs: violet_storage::AppDirs,
    /// The update worker; `None` when updates are off.
    pub updates: Option<crate::update::Updates>,
    /// Set when this launch is a just-installed update, to confirm once
    /// the window is up.
    pub update_receipt: Option<fastframe_update::Receipt>,
    /// The saved passwords' vault; `None` when it could not be opened and
    /// the keychain is used as before.
    pub vault: Option<Arc<violet_storage::VaultSecretStore>>,
}

/// An analyzed write that failed halfway left its transaction, or the
/// savepoint it ran in, open: closes it.
pub(crate) fn undo_explain(backend: &violet_app::Backend, connection: ConnectionId, sent: &str) {
    let undo =
        if sent.starts_with("BEGIN;\nEXPLAIN") || sent.starts_with("START TRANSACTION;\nEXPLAIN") {
            "ROLLBACK"
        } else if sent.starts_with("SAVEPOINT violet_explain;") {
            "ROLLBACK TO SAVEPOINT violet_explain; RELEASE SAVEPOINT violet_explain"
        } else {
            return;
        };
    let options = ExecOptions {
        cache: CachePolicy::Refresh,
        page: None,
    };
    backend.execute_script(
        connection,
        None,
        undo.to_owned(),
        options,
        sql::transaction_control(undo),
    );
}

pub(crate) fn connection_name(
    profiles: &ProfileService,
    explorer: &Explorer,
    id: ConnectionId,
) -> Option<String> {
    match explorer.opened.get(&id) {
        Some((parent, database)) => profiles
            .get(*parent)
            .map(|profile| format!("{} · {database}", profile.display_name())),
        None => profiles.get(id).map(ConnectionProfile::display_name),
    }
}

/// The profile a session opens with: a saved connection's, or for another
/// of its databases, the connection's on that database. Its id stays the
/// connection's, where the password is kept.
pub(crate) fn session_profile(
    profiles: &ProfileService,
    explorer: &Explorer,
    id: ConnectionId,
) -> Option<ConnectionProfile> {
    match explorer.opened.get(&id) {
        Some((parent, database)) => profiles.get(*parent).map(|profile| {
            let mut profile = profile.clone();
            profile.database.clone_from(database);
            profile
        }),
        None => profiles.get(id).cloned(),
    }
}

/// The saved connections, then the other databases opened, each as a
/// connection of its own: what editors can run on.
pub(crate) fn connections<'a>(
    profiles: &'a ProfileService,
    explorer: &Explorer,
) -> Cow<'a, [ConnectionProfile]> {
    if explorer.opened.is_empty() {
        return Cow::Borrowed(profiles.all());
    }
    let mut opened: Vec<_> = explorer.opened.keys().copied().collect();
    opened.sort_by_key(|id| connection_name(profiles, explorer, *id));
    let mut all = profiles.all().to_vec();
    all.extend(opened.into_iter().filter_map(|id| {
        let mut profile = session_profile(profiles, explorer, id)?;
        profile.name = connection_name(profiles, explorer, id)?;
        profile.id = id;
        Some(profile)
    }));
    Cow::Owned(all)
}

