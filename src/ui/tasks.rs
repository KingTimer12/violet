//! Backup and restore, as DBeaver offers them: what to include, the
//! driver's own settings, where the file goes, the exact command before it
//! runs, and its log while it does.
//!
//! The settings come from the driver (a provider's `tools` export), so
//! every database brings its own; this view only knows how to draw a field.

use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use violet_app::tasks::{Program, TaskSummary};
use violet_app::{Offer, RequestId};
use violet_core::{
    ConnectionId, ConnectionProfile, DriverId, Field, FieldKind, ObjectKind, ObjectRef, PathKind,
    Task, TaskKind, TaskRequest, TaskSettings, ToolCommand,
};

use super::workspace::format_duration;

/// A provider's downloaded client programs.
pub enum Tools {
    Downloading { label: String, size: u64 },
    Failed(String),
}

/// Lines of log kept while a task runs.
pub const LOG_LINES: usize = 20_000;

/// The default backup file name.
pub const DEFAULT_NAME: &str = "${database}-${timestamp}";

/// What a backup of single tables leaves out.
pub const SINGLE_TABLES: &str = "With single tables picked, the backup holds those tables only: \
     not the schemas around them, nor functions or types. Restore it where its schemas exist.";
/// What a file name may hold.
pub const NAME_VARIABLES: &str = "Variables: ${connection}, ${database}, ${host}, ${schema}, \
     ${date}, ${time}, ${timestamp}";
/// Restoring plain SQL.
pub const PLAIN_SQL: &str = "Plain SQL runs in the database's console program, which can also run \
     commands written in the file. Only restore files you trust.";
/// The second paragraph of the consent: what bounds the programs.
pub const CONSENT_LIMITS: &str = "The provider cannot compose commands: it declares them up \
     front, and Violet fills them in, passing the connection and password of this profile only. \
     Shells and interpreters are never run, and each command shows in full before it starts.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Objects,
    Settings,
    Files,
}

/// The dialog's pages, first to last.
pub const fn pages(kind: TaskKind, objects: bool) -> &'static [(Page, &'static str)] {
    match (kind, objects) {
        (TaskKind::Backup, true) => &[
            (Page::Objects, "Objects"),
            (Page::Settings, "Settings"),
            (Page::Files, "Output"),
        ],
        (TaskKind::Backup, false) => &[(Page::Settings, "Settings"), (Page::Files, "Output")],
        (TaskKind::Restore, _) => &[(Page::Files, "Input"), (Page::Settings, "Settings")],
    }
}

/// The key a task's last settings are saved under.
pub fn settings_key(driver: &DriverId, kind: TaskKind) -> String {
    format!("{driver}/{}", kind.label().to_lowercase())
}

/// Where backups go before the user picks: the documents folder.
pub fn default_folder() -> String {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    home.map(PathBuf::from)
        .map(|home| {
            let documents = home.join("Documents");
            if documents.is_dir() { documents } else { home }
        })
        .map(|folder| folder.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// What a dialog's changes ask to be looked up again.
pub struct Stale {
    pub programs: bool,
    pub preview: bool,
}

/// A backup or restore while its dialog is open.
#[derive(Clone)]
pub struct TaskDialog {
    pub connection: ConnectionId,
    pub driver: DriverId,
    pub kind: TaskKind,
    pub page: Page,
    /// Field values; filled from the task's defaults (and what was used
    /// last) once it loads.
    pub settings: TaskSettings,
    initialized: bool,
    /// What to back up; empty for everything.
    pub objects: BTreeSet<ObjectRef>,
    pub open_schemas: HashSet<String>,
    pub filter: String,
    /// The folder a backup goes to, and its name with `${...}` variables.
    pub folder: String,
    pub name: String,
    /// When the dialog opened, for `${timestamp}`.
    stamp: jiff::Zoned,
    /// The file or folder to restore.
    pub input: String,
    inspected: Option<String>,
    /// The client programs' folder; empty to look in the usual places.
    pub client: String,
    programs_for: Option<String>,
    pub programs: Option<Vec<Program>>,
    preview_key: String,
    pub preview_request: Option<RequestId>,
    pub preview: Option<Result<(PathBuf, ToolCommand), String>>,
}

impl TaskDialog {
    pub fn new(
        connection: ConnectionId,
        driver: DriverId,
        kind: TaskKind,
        objects: Vec<ObjectRef>,
    ) -> Self {
        Self {
            connection,
            driver,
            kind,
            page: match kind {
                TaskKind::Backup => Page::Objects,
                TaskKind::Restore => Page::Files,
            },
            settings: TaskSettings::new(),
            initialized: false,
            open_schemas: objects
                .iter()
                .filter(|o| o.name.is_some())
                .map(|o| o.schema.clone())
                .collect(),
            objects: objects.into_iter().collect(),
            filter: String::new(),
            folder: String::new(),
            name: DEFAULT_NAME.to_owned(),
            stamp: jiff::Zoned::now(),
            input: String::new(),
            inspected: None,
            client: String::new(),
            programs_for: None,
            programs: None,
            preview_key: String::new(),
            preview_request: None,
            preview: None,
        }
    }

    /// Fills the settings once the task is known: what was used last,
    /// within what the task accepts.
    pub fn initialize(&mut self, task: &Task, last: Option<&TaskSettings>) {
        if self.initialized {
            return;
        }
        self.settings = match last {
            Some(last) => task.normalize(last),
            None => task.normalize(&task.defaults()),
        };
        self.initialized = true;
    }

    /// The file or folder the task writes or reads.
    pub fn path(&self, task: &Task, profile: &ConnectionProfile) -> Option<PathBuf> {
        match self.kind {
            TaskKind::Restore => {
                let input = self.input.trim();
                (!input.is_empty()).then(|| PathBuf::from(input))
            }
            TaskKind::Backup => {
                let folder = self.folder.trim();
                if folder.is_empty() {
                    return None;
                }
                let mut name = expand_name(&self.name, profile, &self.objects, &self.stamp);
                if name.is_empty() {
                    name = expand_name(DEFAULT_NAME, profile, &self.objects, &self.stamp);
                }
                let target = task.target(&self.settings);
                if target.kind == PathKind::File && !target.extension.is_empty() {
                    name = format!("{name}.{}", target.extension);
                }
                Some(Path::new(folder).join(name))
            }
        }
    }

    /// The request as it would run now.
    pub fn request(&self, task: &Task, profile: &ConnectionProfile) -> Option<TaskRequest> {
        let path = self.path(task, profile)?;
        Some(TaskRequest {
            kind: self.kind,
            settings: task.normalize(&self.settings),
            objects: if task.objects {
                self.objects.iter().cloned().collect()
            } else {
                Vec::new()
            },
            path: path.to_string_lossy().into_owned(),
        })
    }

    pub fn client_folder(&self) -> Option<PathBuf> {
        let client = self.client.trim();
        (!client.is_empty()).then(|| PathBuf::from(client))
    }

    /// Looks for the programs and builds the command again.
    pub fn refresh(&mut self) {
        self.programs_for = None;
        self.preview_key.clear();
    }

    /// A fresh timestamp, to run the same task again.
    pub fn reset(&mut self) {
        self.stamp = jiff::Zoned::now();
        self.preview_key.clear();
    }

    /// Shows a page the task has.
    pub fn settle_page(&mut self, task: &Task) {
        let pages = pages(self.kind, task.objects);
        if !pages.iter().any(|(page, _)| *page == self.page) {
            self.page = pages[0].0;
        }
    }

    /// Notes what the command and the program lookup depend on; says which
    /// of them it changed for.
    pub fn stale(&mut self, task: &Task, profile: &ConnectionProfile) -> Stale {
        let client = self.client.trim().to_owned();
        let programs = self.programs_for.as_deref() != Some(client.as_str());
        if programs {
            self.programs_for = Some(client);
            self.programs = None;
        }
        let path = self.path(task, profile);
        let key = format!("{:?}", (&self.settings, &self.objects, &path, &self.client));
        let changed = key != self.preview_key;
        if changed {
            self.preview_key = key;
            if path.is_none() {
                self.preview = None;
                self.preview_request = None;
            }
        }
        Stale {
            programs,
            preview: changed && path.is_some(),
        }
    }

    /// The restore input, the first time it is seen and there.
    pub fn uninspected(&mut self) -> Option<PathBuf> {
        let input = self.input.trim();
        if self.kind != TaskKind::Restore
            || input.is_empty()
            || self.inspected.as_deref() == Some(input)
            || !Path::new(input).exists()
        {
            return None;
        }
        self.inspected = Some(input.to_owned());
        Some(PathBuf::from(input))
    }

    /// Picks a whole schema or none of it; tables picked in it give way.
    pub fn pick_schema(&mut self, schema: &str, on: bool) {
        self.objects.retain(|o| o.schema != schema);
        if on {
            self.objects.insert(ObjectRef {
                schema: schema.to_owned(),
                name: None,
            });
        }
    }

    /// Where a restore goes, and how to change it.
    pub fn restores_into(&self, profile: &ConnectionProfile) -> String {
        let database = self
            .settings
            .get("database")
            .map(|d| d.trim())
            .filter(|d| !d.is_empty())
            .unwrap_or(&profile.database);
        format!(
            "Restores into {} on {}.",
            if database.is_empty() {
                "the default database"
            } else {
                database
            },
            profile.host
        )
    }

    /// Whether what is restored is plain SQL.
    pub fn plain_sql(&self, task: &Task) -> bool {
        self.kind == TaskKind::Restore
            && task.fields.iter().any(|f| f.id == "format")
            && self.settings.get("format").map(String::as_str) == Some("plain")
    }

    /// Takes the settings a restore file suggests, such as its format.
    pub fn apply_inspection(&mut self, path: &Path, settings: TaskSettings) {
        if self.input.trim() == path.to_string_lossy() {
            self.settings.extend(settings);
        }
    }
}

/// `${connection}`, `${database}`, `${host}`, `${schema}`, `${date}`,
/// `${time}` and `${timestamp}` filled in, and characters file systems
/// refuse replaced.
pub fn expand_name(
    template: &str,
    profile: &ConnectionProfile,
    objects: &BTreeSet<ObjectRef>,
    at: &jiff::Zoned,
) -> String {
    let schemas: BTreeSet<&str> = objects.iter().map(|o| o.schema.as_str()).collect();
    let schema = match schemas.len() {
        0 => "all".to_owned(),
        1 => schemas
            .iter()
            .next()
            .copied()
            .unwrap_or_default()
            .to_owned(),
        n => format!("{n}-schemas"),
    };
    let database = if profile.database.is_empty() {
        profile.username.as_str()
    } else {
        profile.database.as_str()
    };
    let name = template
        .replace("${connection}", &profile.name)
        .replace("${database}", database)
        .replace("${host}", &profile.host)
        .replace("${schema}", &schema)
        .replace("${date}", &at.strftime("%Y-%m-%d").to_string())
        .replace("${time}", &at.strftime("%H%M%S").to_string())
        .replace("${timestamp}", &at.strftime("%Y%m%d-%H%M%S").to_string());
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned.trim().trim_start_matches('.').to_owned()
}

/// The driver, database and server a task is about.
pub fn whereabouts(driver_name: &str, profile: &ConnectionProfile) -> String {
    let database = if profile.database.is_empty() {
        String::new()
    } else {
        format!("{} on ", profile.database)
    };
    format!("{driver_name} · {database}{}", profile.address())
}

/// The first paragraph of the consent: what runs, and as whom.
pub fn consent_programs(driver_name: &str, offer: Option<&Offer>) -> String {
    let programs = offer.map_or_else(
        || "its client programs".to_owned(),
        |offer| {
            let mut names: Vec<&str> = offer
                .tasks
                .iter()
                .flat_map(|task| task.programs.iter().map(String::as_str))
                .collect();
            names.dedup();
            names.join(", ")
        },
    );
    format!(
        "Backups and restores run {driver_name}'s own tools ({programs}) on this computer. \
         Unlike the provider itself, which runs in a sandbox, they run as you: they read and \
         write files and reach the server directly, with the connection's password."
    )
}

/// What the driver downloads to run its tasks, if it does.
pub fn consent_download(offer: &Offer) -> Option<String> {
    let download = offer.download.as_ref()?;
    let host = download
        .url
        .trim_start_matches("https://")
        .split('/')
        .next()
        .unwrap_or_default();
    Some(format!(
        "It downloads its own {} ({}) from {host}, checked against the digest the provider \
         declares.",
        download.label,
        bytes(download.size)
    ))
}

/// Whether a backup may take `object` alone and `filter`, in lower case,
/// shows it under `schema`.
pub fn can_pick(object: &violet_core::DbObject, schema: &str, filter: &str) -> bool {
    matches!(
        object.kind,
        ObjectKind::Table
            | ObjectKind::View
            | ObjectKind::MaterializedView
            | ObjectKind::ForeignTable
            | ObjectKind::Sequence
    ) && (filter.is_empty()
        || schema.to_lowercase().contains(filter)
        || object.name.to_lowercase().contains(filter))
}

pub fn summary(objects: &BTreeSet<ObjectRef>) -> String {
    if objects.is_empty() {
        return "Whole database".to_owned();
    }
    let schemas = objects.iter().filter(|o| o.name.is_none()).count();
    let tables = objects.len() - schemas;
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    match (schemas, tables) {
        (0, t) => plural(t, "table", "tables"),
        (s, 0) => plural(s, "schema", "schemas"),
        (s, t) => format!(
            "{} and {}",
            plural(s, "schema", "schemas"),
            plural(t, "table", "tables")
        ),
    }
}

/// The fields that apply with `settings`, by section.
pub fn sections<'a>(task: &'a Task, settings: &TaskSettings) -> Vec<(&'a str, Vec<&'a Field>)> {
    let mut sections: Vec<(&str, Vec<&Field>)> = Vec::new();
    for field in &task.fields {
        let at = sections
            .iter()
            .position(|(name, _)| *name == field.section)
            .unwrap_or_else(|| {
                sections.push((&field.section, Vec::new()));
                sections.len() - 1
            });
        if field.visible(settings) {
            sections[at].1.push(field);
        }
    }
    sections.retain(|(_, fields)| !fields.is_empty());
    sections
}

/// The label of the format a restore file was found to be in.
pub fn format_label(task: &Task, settings: &TaskSettings) -> Option<String> {
    let field = task.fields.iter().find(|f| f.id == "format")?;
    let value = settings.get("format")?;
    match &field.kind {
        FieldKind::Choice(choices) => choices
            .iter()
            .find(|c| c.value == *value)
            .map(|c| c.label.clone()),
        _ => Some(value.clone()),
    }
}

/// Says so when a program is older than the server it is for.
pub fn older_than(program: &Program, server: Option<&str>) -> Option<String> {
    let client = program.version.as_deref().and_then(major)?;
    let server = server.and_then(major)?;
    (client < server).then(|| {
        format!(
            "{} is version {client}, older than the server ({server}); it may refuse to work. \
             Pick a newer client folder.",
            program.name
        )
    })
}

/// The first whole number in a version string.
fn major(version: &str) -> Option<u32> {
    let start = version.find(|c: char| c.is_ascii_digit())?;
    let digits: String = version[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// Why there is no command to show yet.
pub const fn no_command(kind: TaskKind, path: bool) -> &'static str {
    match (path, kind) {
        (true, _) => "Preparing the command…",
        (false, TaskKind::Backup) => "Choose where the backup goes in Output.",
        (false, TaskKind::Restore) => "Choose the backup to restore in Input.",
    }
}

/// What a task that ended well did.
pub fn finished(kind: TaskKind, summary: &TaskSummary) -> String {
    let mut text = format!(
        "{} finished in {}",
        kind.label(),
        format_duration(summary.elapsed)
    );
    if let Some(size) = summary.bytes.filter(|_| kind == TaskKind::Backup) {
        let _ = write!(text, " · {}", bytes(size));
    }
    text
}

/// What a task stopped halfway leaves behind.
pub const fn stopped(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Backup => "Stopped. What was written so far is left in place.",
        TaskKind::Restore => {
            "Stopped. What was restored so far stays, unless it ran in a single transaction."
        }
    }
}

/// How bad a line of a program's output reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Plain,
    Warning,
    Error,
}

pub fn severity(line: &str) -> Severity {
    let lower = line.to_lowercase();
    if lower.contains("error") || lower.contains("fatal") {
        Severity::Error
    } else if lower.contains("warning") {
        Severity::Warning
    } else {
        Severity::Plain
    }
}

/// A file's size, or the total of a folder's files.
pub fn size(path: &Path) -> Option<u64> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.is_file() {
        return Some(meta.len());
    }
    Some(
        std::fs::read_dir(path)
            .ok()?
            .flatten()
            .filter_map(|entry| entry.metadata().ok())
            .filter(std::fs::Metadata::is_file)
            .map(|meta| meta.len())
            .sum(),
    )
}

pub fn bytes(size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = size as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{size} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// Opens the system file manager at `path`.
pub fn reveal(path: &Path) {
    let result = if cfg!(target_os = "macos") {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
    } else if cfg!(windows) {
        let mut select = std::ffi::OsString::from("/select,");
        select.push(path);
        std::process::Command::new("explorer").arg(select).spawn()
    } else {
        let folder = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open").arg(folder).spawn()
    };
    if let Err(error) = result {
        log::warn!("could not show {}: {error}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use violet_core::DriverId;

    #[test]
    fn names_fill_variables_and_stay_one_file() {
        let mut profile = ConnectionProfile::new(DriverId::new("postgres"), 5432);
        profile.name = "Shop: prod/eu".into();
        profile.database = "shop".into();
        let at: jiff::Zoned = "2026-10-14T15:04:05[America/Sao_Paulo]"
            .parse()
            .expect("time");
        let mut objects = BTreeSet::new();
        assert_eq!(
            expand_name(DEFAULT_NAME, &profile, &objects, &at),
            "shop-20261014-150405"
        );
        objects.insert(ObjectRef {
            schema: "sales".into(),
            name: Some("orders".into()),
        });
        assert_eq!(
            expand_name("${connection} ${schema} ${date}", &profile, &objects, &at),
            "Shop_ prod_eu sales 2026-10-14"
        );
        assert_eq!(expand_name("../../etc", &profile, &objects, &at), "_.._etc");
        assert_eq!(summary(&objects), "1 table");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(major("pg_dump (PostgreSQL) 16.4"), Some(16));
        assert_eq!(major("PostgreSQL 17.11 on aarch64"), Some(17));
    }
}
