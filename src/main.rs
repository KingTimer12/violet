//! Violet: a modern database client.
//!
//! This is the composition root. It builds the concrete adapters (the
//! provider store, storage), hands them to the application layer, and
//! starts the interface. Violet ships no database driver: each database is
//! a WebAssembly provider installed on demand (`violet-providers`).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod ai;
mod gpui;
mod mcp;
mod metrics;
mod settings;
mod timing;
mod ui;
mod update;

use std::sync::Arc;

use violet_app::{Backend, ProfileService};
use violet_core::ports::{
    ProfileRepository, ProviderStore, QueryHistory, ResultCache, SecretStore,
};
use violet_providers::{DEFAULT_INDEX, Providers, Source};
use violet_query::{
    compare, completion, diagnostics, diagram, dialect, export, format, geometry, health, hints,
    lang, mongo, plan, sql, stats,
};
use violet_storage::{
    AppDirs, JsonFile, JsonLinesHistory, JsonProfileRepository, KeyringSecretStore,
    MemoryResultCache, ScriptStore, VaultSecretStore,
};

use settings::Settings;
use ui::Services;

/// What the interface starts from: the services, the settings, and the
/// errors met on the way, as `(title, detail)`.
pub struct Startup {
    pub services: Services,
    pub settings: Settings,
    pub errors: Vec<(String, String)>,
}

/// Wakes the interface from worker threads.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

#[hotpath::main]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // First: run as the update helper when asked to, and take the update
    // flags off the command line.
    let launch = fastframe_update::intercept(&update::UPDATES);
    // The helper of the previous version checks a download this way
    // before installing it.
    if launch
        .arguments
        .get(1)
        .is_some_and(|arg| arg == "--version")
    {
        #[expect(clippy::print_stdout, reason = "the update helper reads it")]
        {
            println!("violet {}", env!("CARGO_PKG_VERSION"));
        }
        return Ok(());
    }

    // `VIOLET_HOME` keeps everything under one directory: portable installs,
    // and runs that must not touch the user's own connections.
    let dirs = std::env::var_os("VIOLET_HOME")
        .map(AppDirs::at)
        .or_else(AppDirs::discover)
        .unwrap_or_else(|| AppDirs::at(".violet"));
    init_logging(&dirs);

    let result = gpui::run(dirs, launch);

    // The update helper waits for this process to exit before installing,
    // and gives up after a minute: exit now rather than wait on database
    // sessions and worker threads winding down.
    if update::handed_off() {
        log::logger().flush();
        std::process::exit(0);
    }
    result
}

/// Reads the settings, with the theme `VIOLET_THEME` asks for in debug
/// builds.
fn read_settings(dirs: &AppDirs) -> Settings {
    let settings_file: JsonFile<Settings> = JsonFile::new(dirs.settings_file());
    let settings = settings_file.read().unwrap_or_else(|error| {
        log::warn!("settings: {error}");
        None
    });
    #[cfg_attr(not(debug_assertions), allow(unused_mut))]
    let mut settings: Settings = settings.unwrap_or_default();
    #[cfg(debug_assertions)]
    if let Ok(theme) = std::env::var("VIOLET_THEME") {
        settings.theme = if theme == "light" {
            settings::ThemeChoice::Light
        } else {
            settings::ThemeChoice::Dark
        };
    }
    settings
}

/// Builds the services the interface runs on. `wake` is called from worker
/// threads whenever there is something new to show.
fn start(
    dirs: AppDirs,
    launch: fastframe_update::Launch,
    settings: Settings,
    wake: Wake,
) -> Result<Startup, Box<dyn std::error::Error + Send + Sync>> {
    let settings_file: JsonFile<Settings> = JsonFile::new(dirs.settings_file());
    let mut errors: Vec<(String, String)> = Vec::new();

    // Saved passwords, sealed in the vault. Should it not open (its key
    // gone from the keychain, say), the keychain is used as before Violet
    // had a vault, and the vault is left as it is.
    let vault = match VaultSecretStore::open(dirs.vault_file()) {
        Ok(vault) => Some(Arc::new(vault)),
        Err(error) => {
            log::error!("vault: {error}");
            errors.push((
                "The password vault could not be opened".to_owned(),
                format!(
                    "{} Passwords are kept in the keychain instead.",
                    error.message
                ),
            ));
            None
        }
    };
    let secrets: Arc<dyn SecretStore> = match &vault {
        Some(vault) => Arc::clone(vault) as Arc<dyn SecretStore>,
        None => Arc::new(KeyringSecretStore),
    };
    let project = dirs.project(settings.project());
    let repository: Arc<dyn ProfileRepository> =
        Arc::new(JsonProfileRepository::new(&project.profiles_file));
    let (profiles, error) = ProfileService::load(repository, Arc::clone(&secrets));
    if let Some(error) = launch.error {
        errors.push((
            "The update was undone".to_owned(),
            format!("Violet went back to the version it was. {error}"),
        ));
    }
    if let Some(error) = error {
        log::error!("profiles: {error}");
        errors.push((
            "Saved connections could not be read".to_owned(),
            error.to_string(),
        ));
    }

    // `VIOLET_PROVIDER_INDEX` points at another catalogue: a local
    // `providers.json` while developing a provider, or a mirror.
    let index = std::env::var("VIOLET_PROVIDER_INDEX")
        .ok()
        .and_then(|location| match location.parse::<Source>() {
            Ok(source) => Some(source),
            Err(error) => {
                errors.push((
                    "VIOLET_PROVIDER_INDEX ignored".to_owned(),
                    error.to_string(),
                ));
                None
            }
        })
        .map_or_else(|| DEFAULT_INDEX.parse(), Ok)?;
    let wasm = violet_wasm::Runtime::new(Some(&dirs.code_cache_dir()))?;
    let providers_dir = dirs.providers_dir();
    let providers: Arc<dyn ProviderStore> =
        Arc::new(Providers::new(providers_dir.clone(), wasm, index));
    // Read-only results are kept in memory only, never on disk.
    let cache: Arc<dyn ResultCache> = Arc::new(MemoryResultCache::default());
    let notify = Arc::clone(&wake);
    let backend = Backend::start(providers, secrets, cache, move || notify())?;

    let history: Arc<dyn QueryHistory> =
        Arc::new(JsonLinesHistory::new(dirs.history_file(), ui::HISTORY_SIZE));
    let updates = settings
        .updates
        .then(|| update::Updates::start(move || wake()))
        .flatten();
    let services = Services {
        backend,
        profiles,
        settings: settings_file,
        providers_dir,
        history,
        session: JsonFile::new(project.session_file),
        scripts: ScriptStore::new(project.scripts_dir),
        dirs,
        updates,
        update_receipt: launch.receipt,
        vault,
    };
    Ok(Startup {
        services,
        settings,
        errors,
    })
}

fn init_logging(dirs: &AppDirs) {
    let state = dirs.state_dir();
    let mut logging =
        fastframe_log::Logging::new("violet", env!("CARGO_PKG_VERSION")).filter("warn,violet=info");
    if std::fs::create_dir_all(state).is_ok() {
        logging = logging.file(dirs.log_file()).panic_log(dirs.panic_log());
    }
    // Only fails when a logger is already installed, which cannot happen
    // this early.
    let _ = logging.init();
}
