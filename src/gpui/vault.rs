//! The master password: asked for at start when it guards the saved
//! passwords, and set, changed or removed on request.

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, Component, Dialog, DialogSize, Field, Form, FormState,
    PasswordInput, PasswordState, Strength, Variant,
};
use higanbana_gpui::prelude::*;
use violet_core::Secret;
use violet_storage::MIN_MASTER_PASSWORD;

use super::Shell;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The vault is locked: ask for the master password.
    Unlock,
    /// Set one, or change or remove the one there is.
    Manage { has_password: bool },
}

/// The vault dialog. Always in the shell; `open` says whether it shows.
pub struct VaultDialog {
    pub open: bool,
    mode: Mode,
    form: FormState,
    current: PasswordState,
    new: PasswordState,
    confirm: PasswordState,
    /// What the vault refused, shown under the field it concerns.
    error: Option<String>,
}

impl Default for VaultDialog {
    fn default() -> Self {
        Self {
            open: false,
            mode: Mode::Unlock,
            form: FormState::new(),
            current: PasswordState::new(),
            new: PasswordState::new(),
            confirm: PasswordState::new(),
            error: None,
        }
    }
}

impl VaultDialog {
    pub fn unlocking() -> Self {
        Self {
            open: true,
            ..Self::default()
        }
    }

    /// Why the new password cannot be set, if it cannot.
    fn new_problem(&self) -> Option<String> {
        if self.new.text().chars().count() < MIN_MASTER_PASSWORD {
            Some(format!("Use at least {MIN_MASTER_PASSWORD} characters."))
        } else if self.new.text() != self.confirm.text() {
            Some("The passwords differ.".to_owned())
        } else {
            None
        }
    }

    fn clear(&mut self) {
        self.current.clear();
        self.new.clear();
        self.confirm.clear();
    }
}

impl Shell {
    /// Opens the dialog the vault needs: unlock when locked, else manage.
    pub(super) fn open_vault(&mut self) {
        let Some(vault) = self.services.vault.clone() else {
            return;
        };
        let mode = if vault.is_locked() {
            Mode::Unlock
        } else {
            Mode::Manage {
                has_password: vault.has_master_password(),
            }
        };
        self.vault = VaultDialog {
            open: true,
            mode,
            ..VaultDialog::default()
        };
    }

    fn unlock_vault(&mut self, cx: &mut EventCx) {
        let Some(vault) = self.services.vault.clone() else {
            return;
        };
        if self.vault.current.is_empty() {
            return;
        }
        match vault.unlock(&Secret::new(self.vault.current.text().to_owned())) {
            Ok(()) => {
                self.vault = VaultDialog::default();
                self.toasts.push_success("Saved passwords unlocked");
            }
            Err(error) => {
                self.vault.current.clear();
                self.vault.current.shake(cx);
                self.vault.error = Some(error.message);
            }
        }
    }

    fn save_master_password(&mut self, remove: bool, cx: &mut EventCx) {
        let Some(vault) = self.services.vault.clone() else {
            return;
        };
        let dialog = &mut self.vault;
        let current =
            (!dialog.current.is_empty()).then(|| Secret::new(dialog.current.text().to_owned()));
        let new = (!remove).then(|| Secret::new(dialog.new.text().to_owned()));
        match vault.set_master_password(current.as_ref(), new.as_ref()) {
            Ok(()) => {
                self.vault = VaultDialog::default();
                self.toasts.push_success(if remove {
                    "Master password removed; the key is back in the keychain"
                } else {
                    "Master password set"
                });
            }
            Err(error) => {
                dialog.current.clear();
                dialog.current.shake(cx);
                dialog.error = Some(error.message);
            }
        }
    }

    pub(super) fn vault_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let d = &self.vault;
        let (title, text) = match d.mode {
            Mode::Unlock => (
                "Unlock saved passwords",
                "A master password guards the passwords Violet keeps. Enter it to connect with them.",
            ),
            Mode::Manage { has_password: true } => (
                "Master password",
                "Change the master password, or remove it to keep the key of the saved passwords \
                 in the system keychain again.",
            ),
            Mode::Manage {
                has_password: false,
            } => (
                "Master password",
                "With a master password, the key of the saved passwords leaves the system \
                 keychain, and Violet asks for the password each time it starts. Forget it and \
                 the saved passwords are lost.",
            ),
        };
        let dialog = Dialog::new("vault-dialog", d.open)
            .title(title)
            .description(text)
            .size(DialogSize::Md)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.vault.clear();
                    shell.vault = VaultDialog::default();
                }
                cx.notify();
            });
        if !d.open {
            return dialog.render(cx);
        }
        let cancel_label = match d.mode {
            Mode::Unlock => "Later",
            Mode::Manage { .. } => "Cancel",
        };
        let cancel = Button::new("vault-cancel", cancel_label)
            .variant(Variant::Ghost)
            .on_click(|shell: &mut Self, _, cx| {
                shell.vault = VaultDialog::default();
                cx.notify();
            })
            .render(cx);
        let wrong = d.error.clone();
        let current = PasswordInput::new("vault-current", &d.current, |shell: &mut Self| {
            &mut shell.vault.current
        })
        .placeholder(match d.mode {
            Mode::Unlock => "Master password",
            Mode::Manage { .. } => "Current master password",
        })
        .invalid(wrong.is_some())
        .on_change(|shell: &mut Self, _, cx| {
            shell.vault.error = None;
            cx.notify();
        });
        match d.mode {
            Mode::Unlock => {
                let ready = !d.current.is_empty();
                let unlock = Button::new("vault-unlock", "Unlock")
                    .icon(icon("lock"))
                    .disabled(!ready)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.unlock_vault(cx);
                        cx.notify();
                    })
                    .render(cx);
                let field = current
                    .on_submit(|shell: &mut Self, _, cx| {
                        shell.unlock_vault(cx);
                        cx.notify();
                    })
                    .render(cx);
                let form = Form::new("vault-form", &d.form, |shell: &mut Self| {
                    &mut shell.vault.form
                })
                .field(
                    Field::new("Master password", field)
                        .control_id("vault-current")
                        .error(wrong),
                );
                dialog
                    .initial_focus("vault-current")
                    .child(form.render(cx))
                    .footer(div().gap(8.0).child(cancel).child(unlock))
                    .render(cx)
            }
            Mode::Manage { has_password } => {
                let problem = d.new_problem();
                let current_ok = !has_password || !d.current.is_empty();
                let ready = current_ok && problem.is_none();
                let new = PasswordInput::new("vault-new", &d.new, |shell: &mut Self| {
                    &mut shell.vault.new
                })
                .placeholder("New master password")
                .strength(Strength::estimate)
                .render(cx);
                let confirm =
                    PasswordInput::new("vault-confirm", &d.confirm, |shell: &mut Self| {
                        &mut shell.vault.confirm
                    })
                    .placeholder("Repeat the new password")
                    .on_submit(|shell: &mut Self, _, cx| {
                        if shell.vault.new_problem().is_none() {
                            shell.save_master_password(false, cx);
                        }
                        cx.notify();
                    })
                    .render(cx);
                let hint = if d.new.is_empty() { None } else { problem };
                let mut form = Form::new("vault-form", &d.form, |shell: &mut Self| {
                    &mut shell.vault.form
                });
                if has_password {
                    form = form.field(
                        Field::new("Current master password", current.render(cx))
                            .control_id("vault-current")
                            .error(wrong),
                    );
                } else if let Some(wrong) = wrong {
                    form = form.child(Callout::<Self>::new(CalloutKind::Error, wrong).render(cx));
                }
                form = form
                    .field(Field::new("New master password", new).control_id("vault-new"))
                    .field(Field::new("Repeat", confirm).control_id("vault-confirm"));
                if let Some(hint) = hint {
                    form = form.child(Callout::<Self>::new(CalloutKind::Info, hint).render(cx));
                }
                let set = Button::new("vault-set", if has_password { "Change" } else { "Set" })
                    .icon(icon("lock"))
                    .disabled(!ready)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.save_master_password(false, cx);
                        cx.notify();
                    })
                    .render(cx);
                let mut buttons = div().gap(8.0).child(cancel);
                if has_password {
                    buttons = buttons.child(
                        Button::new("vault-remove", "Remove")
                            .variant(Variant::Secondary)
                            .disabled(!current_ok)
                            .on_click(|shell: &mut Self, _, cx| {
                                shell.save_master_password(true, cx);
                                cx.notify();
                            })
                            .render(cx),
                    );
                }
                dialog
                    .initial_focus(if has_password {
                        "vault-current"
                    } else {
                        "vault-new"
                    })
                    .child(form.render(cx))
                    .footer(buttons.child(set))
                    .render(cx)
            }
        }
    }
}
