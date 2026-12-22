//! Keyboard shortcuts: the commands this shell runs, bound to the window's
//! keymap, and the dialog that changes them. The shortcuts themselves are
//! the egui ones (`ui::shortcuts`), kept in the settings in the same form.

use higanbana_gpui::components::{CodeEditor, 
    Button, Callout, CalloutKind, Component, ComponentSize, Dialog, IconButton, ShortcutRecorder,
    ShortcutRecorderState, Variant,
};
use higanbana_gpui::prelude::*;
use higanbana_gpui::{ElementId, Keystroke, scroll};

use super::Shell;
use crate::ui::action::RunScope;
use crate::ui::shortcuts::{self, Command};

/// The commands this shell has; the others wait for their screens, and
/// their keys do nothing until then.
const COMMANDS: [Command; 22] = [
    Command::RunStatement,
    Command::RunScript,
    Command::Cancel,
    Command::Explain,
    Command::ExplainAnalyze,
    Command::NewEditor,
    Command::CloseTab,
    Command::Save,
    Command::SaveAs,
    Command::Open,
    Command::NewConnection,
    Command::ToggleSidebar,
    Command::Find,
    Command::Replace,
    Command::Format,
    Command::Comment,
    Command::Refresh,
    Command::EditConnection,
    Command::Rename,
    Command::AskAi,
    Command::ToggleAgent,
    Command::History,
];

/// The dialog, always in the shell; `open` says whether it shows.
pub struct KeysDialog {
    pub open: bool,
    /// One per entry of [`COMMANDS`].
    recorders: [ShortcutRecorderState; COMMANDS.len()],
    /// Why the keys pressed last were refused.
    error: Option<String>,
}

impl Default for KeysDialog {
    fn default() -> Self {
        Self {
            open: false,
            recorders: COMMANDS.map(|command| ShortcutRecorderState::new(keystroke(command))),
            error: None,
        }
    }
}

/// How higanbana-gpui spells an egui key; `None` for keys it has no name for.
fn key_token(key: egui::Key) -> Option<String> {
    use egui::Key;
    let token = match key {
        Key::Enter => "enter",
        Key::Escape => "escape",
        Key::Tab => "tab",
        Key::Space => "space",
        Key::Backspace => "backspace",
        Key::Delete => "delete",
        Key::Insert => "insert",
        Key::ArrowUp => "up",
        Key::ArrowDown => "down",
        Key::ArrowLeft => "left",
        Key::ArrowRight => "right",
        Key::Home => "home",
        Key::End => "end",
        Key::PageUp => "pageup",
        Key::PageDown => "pagedown",
        Key::Period => ".",
        Key::Slash => "/",
        Key::Comma => ",",
        Key::Semicolon => ";",
        Key::Minus => "-",
        Key::Equals => "=",
        Key::Backtick => "`",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Backslash => "\\",
        Key::Quote => "'",
        _ => {
            let name = key.name().to_ascii_lowercase();
            return Keystroke::parse(&name).is_ok().then_some(name);
        }
    };
    Some(token.to_owned())
}

/// `shortcut` as the keymap reads it: `cmd-shift-f`.
fn stroke_text(shortcut: egui::KeyboardShortcut) -> Option<String> {
    let mut text = String::new();
    for (held, name) in [
        (shortcut.modifiers.command, "cmd-"),
        (shortcut.modifiers.alt, "alt-"),
        (shortcut.modifiers.shift, "shift-"),
    ] {
        if held {
            text.push_str(name);
        }
    }
    text.push_str(&key_token(shortcut.logical_key)?);
    Keystroke::parse(&text).is_ok().then_some(text)
}

/// The keys pressed, as the settings keep them; `None` for combinations the
/// settings cannot say, such as the physical Control on macOS.
fn from_keystroke(stroke: &Keystroke) -> Option<egui::KeyboardShortcut> {
    let (command, other) = if cfg!(target_os = "macos") {
        (stroke.meta, stroke.ctrl)
    } else {
        (stroke.ctrl, stroke.meta)
    };
    if other {
        return None;
    }
    let key = egui::Key::ALL.iter().copied().find(|key| {
        key_token(*key)
            .and_then(|token| Keystroke::parse(&token).ok())
            .is_some_and(|parsed| parsed.key == stroke.key)
    })?;
    let modifiers = egui::Modifiers {
        alt: stroke.alt,
        shift: stroke.shift,
        command,
        ..egui::Modifiers::NONE
    };
    Some(egui::KeyboardShortcut::new(modifiers, key))
}

/// `command`'s shortcut in force.
pub fn keystroke(command: Command) -> Option<Keystroke> {
    Keystroke::parse(&stroke_text(shortcuts::get(command))?).ok()
}

/// `command`'s shortcut in force, for people: `⌘↩`.
pub fn hint(command: Command) -> String {
    keystroke(command).map_or_else(String::new, |stroke| stroke.display())
}

/// The commands with their keys, for [`App::bind`].
pub fn bindings() -> impl Iterator<Item = (Command, String)> {
    COMMANDS
        .into_iter()
        .filter_map(|command| Some((command, stroke_text(shortcuts::get(command))?)))
}

impl Shell {
    /// Whether a dialog is over the window: shortcuts then do nothing.
    pub(super) fn dialog_open(&self) -> bool {
        self.connection.open
            || self.vault.open
            || self.keys.open
            || self.health.is_some()
            || self.confirm_delete.is_some()
            || self.password_prompt.is_some()
            || self.task_dialog.is_some()
            || self.task_log.is_some()
            || self.run_review.is_some()
            || self.ai.open
            || self.script_prompt.is_open()
            || self.close_confirm.is_some()
            || self.revisions.open
            || self.key_prompt.is_open()
            || self.chooser.choice.is_some()
            || self.name_prompt.is_open()
            || self.drop_prompt.ask.is_some()
            || self.table_stats.is_some()
            || self.cell_editor.is_some()
            || self.edit_review.is_some()
            || self.copy_dialog.is_some()
            || self.history_dialog.open
            || self.tx_confirm.is_some()
            || self.providers.open
            || self.project_dialog_open()
    }

    /// Runs what a shortcut stands for.
    pub(super) fn command(&mut self, command: Command, cx: &mut EventCx) {
        // The window's shortcuts run before the dialog sees the keys, and
        // these are the ones that send its request.
        if self.ai.open && command == Command::RunStatement {
            self.ai_generate(cx);
            cx.notify();
            return;
        }
        if self.script_prompt.is_open() && command == Command::RunStatement {
            self.submit_script_prompt();
            cx.notify();
            return;
        }
        if self.dialog_open() {
            return;
        }
        let active = self.tabs.get(self.active).map(|tab| tab.id);
        match command {
            Command::RunStatement => self.run_active(RunScope::Statement),
            Command::RunScript => self.run_active(RunScope::Script),
            Command::Explain => self.run_active(RunScope::Explain),
            Command::ExplainAnalyze => self.run_active(RunScope::ExplainAnalyze),
            Command::Cancel => {
                if let Some(tab) = active {
                    self.cancel_run(tab);
                }
            }
            Command::NewEditor => {
                self.open_tab(self.selected, "");
            }
            Command::CloseTab => {
                if let Some(tab) = active
                    && self.ask_close(tab)
                {
                    self.resync_tabs();
                }
            }
            Command::NewConnection => self.new_connection(),
            Command::ToggleSidebar => {
                self.settings.sidebar = !self.settings.sidebar;
                self.save_settings();
            }
            Command::Find | Command::Replace => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.editor.open_find(command == Command::Replace);
                    cx.focus(CodeEditor::find_id(("editor", tab.id as usize)));
                }
            }
            Command::Format => {
                if let Some(tab) = active {
                    self.format_tab(tab);
                }
            }
            Command::Comment => {
                if let Some(tab) = self.tabs.get_mut(self.active) {
                    tab.editor.toggle_comment();
                }
            }
            Command::Refresh => {
                // Scripts may have changed outside Violet.
                self.reload_scripts();
                // Off the tree, it is the tab's rows that are read again.
                let ran = self.tabs.get(self.active).is_some_and(|tab| {
                    tab.reading.view.is_some() || tab.reading.ran.is_some()
                });
                if let Some(tab) = active.filter(|_| ran && !self.tree_focused) {
                    self.refresh_rows(tab);
                } else if let Some(id) = self.selected
                    && self.services.backend.is_connected(id)
                {
                    self.refresh_connection(id);
                }
            }
            Command::EditConnection => {
                if let Some(id) = self.selected {
                    self.edit_connection(id);
                }
            }
            Command::Save => {
                if let Some(tab) = active {
                    self.save_script(tab, "");
                }
            }
            Command::SaveAs => {
                if let Some(tab) = active {
                    self.save_script_as(tab);
                }
            }
            Command::Open => self.open_script_file(),
            Command::Rename => {
                if !(self.tree_focused && self.rename_node()) {
                    self.rename_active();
                }
            }
            Command::History => self.open_history(),
            Command::AskAi => self.open_ai(crate::ui::ai_flow::Mode::Write, cx),
            Command::ToggleAgent => self.toggle_agent(cx),
        }
        cx.notify();
    }

    /// Opens the dialog. A recorder that is recording takes the keys before
    /// the window's shortcuts do, and `command` ignores them otherwise.
    pub(super) fn open_keys(&mut self) {
        self.keys = KeysDialog {
            open: true,
            ..KeysDialog::default()
        };
    }

    /// Keeps the keys recorded for `COMMANDS[index]`, or its default when
    /// they were cleared; refuses the ones something else needs.
    fn record_shortcut(&mut self, index: usize, stroke: Option<Keystroke>) {
        let command = COMMANDS[index];
        let wanted = match stroke {
            None => Ok(None),
            Some(stroke) => match from_keystroke(&stroke) {
                None => Err("Violet cannot use that combination.".to_owned()),
                Some(shortcut) if crate::ui::keys_flow::reserved(shortcut) => {
                    Err("Copying, pasting and undoing keep that one.".to_owned())
                }
                Some(shortcut) => match shortcuts::taken_by(shortcut) {
                    Some(other) if other != command => {
                        Err(format!("Already used by “{}”.", other.label()))
                    }
                    _ => Ok(Some(shortcut)),
                },
            },
        };
        match wanted {
            Ok(shortcut) => {
                self.set_shortcut(command, shortcut);
                self.keys.error = None;
            }
            Err(error) => self.keys.error = Some(error),
        }
        self.keys.recorders[index].set(keystroke(command));
    }

    /// Keeps `command`'s shortcut, or its default with `None`.
    fn set_shortcut(&mut self, command: Command, shortcut: Option<egui::KeyboardShortcut>) {
        match shortcut.filter(|shortcut| *shortcut != command.default_shortcut()) {
            Some(shortcut) => self
                .settings
                .shortcuts
                .insert(command.key().to_owned(), shortcuts::to_text(shortcut)),
            None => self.settings.shortcuts.remove(command.key()),
        };
        shortcuts::apply(&self.settings.shortcuts);
        self.save_settings();
    }

    pub(super) fn keys_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("keys-dialog", self.keys.open).on_open_change(
            |shell: &mut Self, open, cx| {
                if !open {
                    shell.keys.open = false;
                }
                cx.notify();
            },
        );
        if !self.keys.open {
            return dialog.render(cx);
        }
        let mut rows = div().flex_col().gap(6.0);
        for (index, command) in COMMANDS.into_iter().enumerate() {
            let recorder = ShortcutRecorder::new(
                ("shortcut", index),
                &self.keys.recorders[index],
                move |shell: &mut Self| &mut shell.keys.recorders[index],
            )
            .placeholder("None")
            .prompt("Press the keys…")
            .width(170.0)
            .on_change(move |shell: &mut Self, stroke, _| shell.record_shortcut(index, stroke))
            .render(cx);
            let changed = shortcuts::get(command) != command.default_shortcut();
            let reset = IconButton::new(("shortcut-reset", index), "refresh-cw")
                .size(ComponentSize::Sm)
                .disabled(!changed)
                .on_click(move |shell: &mut Self, _, cx| {
                    shell.record_shortcut(index, None);
                    cx.notify();
                })
                .render(cx);
            rows = rows.child(
                div()
                    .gap(8.0)
                    .items_center()
                    .child(div().flex_1().child(text(command.label())))
                    .child(recorder)
                    .child(reset),
            );
        }
        let reset_all = Button::new("keys-reset", "Reset all")
            .variant(Variant::Ghost)
            .on_click(|shell: &mut Self, _, cx| {
                for index in 0..COMMANDS.len() {
                    shell.record_shortcut(index, None);
                }
                cx.notify();
            })
            .render(cx);
        let done = Button::new("keys-done", "Done")
            .on_click(|shell: &mut Self, _, cx| {
                shell.keys.open = false;
                cx.notify();
            })
            .render(cx);
        let error = self
            .keys
            .error
            .clone()
            .map(|error| Callout::<Self>::new(CalloutKind::Error, error).render(cx));
        dialog
            .title("Keyboard shortcuts")
            .description("Click a shortcut, then press the keys to use instead.")
            .child(
                div()
                    .flex_col()
                    .gap(10.0)
                    .child(scroll("keys-list").h(400.0).child(rows))
                    .children(error),
            )
            .footer(div().gap(8.0).child(reset_all).child(done))
            .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_shortcut_has_a_keystroke_that_reads_back() {
        for command in Command::ALL {
            let shortcut = command.default_shortcut();
            let text = stroke_text(shortcut).expect("a keystroke");
            let stroke = Keystroke::parse(&text).expect("it parses");
            assert_eq!(from_keystroke(&stroke), Some(shortcut), "{text}");
        }
    }

    #[test]
    fn a_minus_key_is_not_read_as_a_separator() {
        let shortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Minus);
        let stroke = Keystroke::parse(&stroke_text(shortcut).expect("text")).expect("it parses");
        assert_eq!(from_keystroke(&stroke), Some(shortcut));
    }
}
