//! The open editors, kept between launches in the file the egui interface
//! uses: written a moment after they change and when the window closes.

use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::time::Duration;

use higanbana_gpui::prelude::*;

use super::{Shell, error_toast};
use crate::ui::script_flow;
use crate::ui::workspace::{SavedSession, SavedTab, ScriptFile};

/// How long changes gather before they are written.
const DELAY: Duration = Duration::from_secs(2);

/// Where a pending write is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Pending {
    #[default]
    None,
    /// A frame saw changes and woke the shell: only an event can start a
    /// timer.
    Asked,
    /// The timer runs.
    Waiting,
}

/// What of the open editors is on disk.
#[derive(Default)]
pub struct SessionWatch {
    /// [`Shell::session_key`] when last written or read.
    saved: u64,
    pub(super) pending: Pending,
    /// The user knows the editors cannot be kept: closing again closes.
    warned: bool,
}

impl Shell {
    /// Changes whenever the session does, without reading the texts.
    fn session_key(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.active.hash(&mut hasher);
        for tab in &self.tabs {
            tab.id.hash(&mut hasher);
            tab.title.hash(&mut hasher);
            tab.connection.hash(&mut hasher);
            tab.editor.version().hash(&mut hasher);
            tab.file.as_ref().map(|file| &file.path).hash(&mut hasher);
        }
        hasher.finish()
    }

    /// The open editors. With `discard`, scripts are as their files are.
    fn session(&self, discard: bool) -> SavedSession {
        SavedSession {
            active: (!self.tabs.is_empty()).then_some(self.active),
            tabs: self
                .tabs
                .iter()
                .map(|tab| SavedTab {
                    title: tab.title.clone(),
                    connection: tab.connection,
                    sql: match &tab.file {
                        Some(file) if discard => file.saved.clone(),
                        _ => tab.editor.text().to_owned(),
                    },
                    path: tab.file.as_ref().map(|file| file.path.clone()),
                })
                .collect(),
        }
    }

    /// Opens the editors that were open when Violet last closed, or an
    /// empty one.
    pub(super) fn restore_session(&mut self) {
        let session = match self.services.session.read() {
            Ok(session) => session.unwrap_or_default(),
            Err(error) => {
                // The next write replaces the file: what it holds is kept.
                let path = self.services.session.path();
                let aside = path.with_extension("broken.json");
                let kept = match std::fs::copy(path, &aside) {
                    Ok(_) => format!("{error}. A copy is in {}.", aside.display()),
                    Err(_) => error.to_string(),
                };
                self.toasts
                    .push(error_toast("The open editors could not be restored", kept));
                SavedSession::default()
            }
        };
        let mut ids = Vec::new();
        for saved in session.tabs {
            let mut connection = saved
                .connection
                .filter(|id| self.services.profiles.get(*id).is_some());
            // A script whose file is gone keeps its text, with no file.
            let mut file = None;
            if let Some(path) = saved.path {
                let (text, session) = script_flow::reattach(
                    &self.services.scripts,
                    &self.services.profiles,
                    &mut self.explorer,
                    &path,
                );
                connection = session.or(connection);
                file = text.map(|saved| ScriptFile { path, saved });
            }
            let id = self.open_tab(connection, &saved.sql);
            if let Some(tab) = self.tab_mut(id) {
                tab.title = saved.title;
                tab.file = file;
            }
            ids.push(id);
        }
        if ids.is_empty() {
            self.open_tab(self.selected, "");
        }
        if let Some(id) = session.active.and_then(|index| ids.get(index)) {
            self.doc_tabs.select(*id);
            self.resync_tabs();
        }
        // New editors go where the user was working.
        let target = self
            .tabs
            .get(self.active)
            .and_then(|tab| tab.connection)
            .and_then(|id| script_flow::script_target(&self.services.profiles, &self.explorer, id));
        if let Some((connection, _)) = target {
            self.selected = Some(connection);
        }
        self.session.saved = self.session_key();
    }

    /// Asks for a write when the editors changed; every frame calls it.
    pub(super) fn watch_session(&mut self) {
        if self.session.pending == Pending::None && self.session_key() != self.session.saved {
            self.session.pending = Pending::Asked;
            (self.wake)();
        }
    }

    /// Starts the timer of a write a frame asked for.
    pub(super) fn schedule_session(&mut self, cx: &mut EventCx) {
        if self.session.pending != Pending::Asked {
            return;
        }
        self.session.pending = Pending::Waiting;
        cx.spawn_timer(DELAY, |shell: &mut Self, cx| {
            shell.session.pending = Pending::None;
            if let Err(error) = shell.write_session(false) {
                log::warn!("session: {error}");
                // The next frame asks again.
                cx.notify();
            }
        });
    }

    /// Writes the open editors when they changed.
    fn write_session(&mut self, discard: bool) -> violet_core::Result<()> {
        let key = self.session_key();
        if key == self.session.saved && !discard {
            return Ok(());
        }
        self.services.session.write(&self.session(discard))?;
        self.session.saved = key;
        self.session.warned = false;
        Ok(())
    }

    /// Writes the open editors as the window closes; returns whether it may
    /// close. When they cannot be written it stays once, to say so.
    pub(super) fn keep_session(&mut self, discard: bool) -> bool {
        let Err(error) = self.write_session(discard) else {
            return true;
        };
        log::warn!("session: {error}");
        if self.session.warned {
            return true;
        }
        self.session.warned = true;
        self.toasts.push(error_toast(
            "The open editors could not be kept",
            format!("{error}. Close again to close anyway: text not saved to a file is lost."),
        ));
        false
    }
}
