//! Commits, rollbacks and the auto-commit switch. Leaving manual commit,
//! disconnecting or quitting with a transaction open asks first what
//! becomes of it.

use higanbana_gpui::components::{
    Button, Component, ComponentSize, Dialog, DialogSize, IconButton, SegmentedControl, Variant,
};
use higanbana_gpui::prelude::*;
use violet_app::TxCommand;
use violet_core::{ConnectionId, Language, Result};

use super::{Shell, Tab, error_toast};

/// What waits for open transactions to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Then {
    /// Switching the connection to auto-commit.
    AutoCommit,
    /// Disconnecting this connection, with the databases opened under it.
    Disconnect(ConnectionId),
    /// Closing the window.
    Quit,
}

/// Asks what becomes of open transactions.
pub struct TxConfirm {
    pub connections: Vec<ConnectionId>,
    pub then: Then,
}

impl Shell {
    /// The connections among `ids` with a transaction open.
    fn open_transactions(&self, ids: impl IntoIterator<Item = ConnectionId>) -> Vec<ConnectionId> {
        ids.into_iter()
            .filter(|id| self.explorer.transaction(*id).open && self.link(*id).is_online())
            .collect()
    }

    pub(super) fn transact(&mut self, id: ConnectionId, command: TxCommand) {
        if command == TxCommand::AutoCommit(true) && self.explorer.transaction(id).open {
            self.tx_confirm = Some(TxConfirm {
                connections: vec![id],
                then: Then::AutoCommit,
            });
            return;
        }
        self.services.backend.transaction(id, command);
    }

    /// Disconnects `id`, asking first when it, or a database opened under
    /// it, has a transaction open.
    pub(super) fn disconnect_asking(&mut self, id: ConnectionId) {
        let mut ids = self.explorer.opened_under(id);
        ids.push(id);
        let connections = self.open_transactions(ids);
        if connections.is_empty() {
            self.disconnect(id);
        } else {
            self.tx_confirm = Some(TxConfirm {
                connections,
                then: Then::Disconnect(id),
            });
        }
    }

    /// Whether the window stays, to ask about open transactions.
    pub(super) fn keeps_transactions(&mut self) -> bool {
        if self.tx_settled || self.updating() {
            return false;
        }
        let ids: Vec<_> = self.explorer.transactions.keys().copied().collect();
        let connections = self.open_transactions(ids);
        if connections.is_empty() {
            return false;
        }
        self.tx_confirm.get_or_insert(TxConfirm {
            connections,
            then: Then::Quit,
        });
        true
    }

    pub(super) fn answer_transactions(&mut self, commit: bool, cx: &mut EventCx) {
        let Some(confirm) = self.tx_confirm.take() else {
            return;
        };
        match (commit, confirm.then) {
            // Closing a session rolls its transaction back.
            (false, Then::Disconnect(id)) => self.disconnect(id),
            (false, Then::Quit) => self.settle_and_quit(cx),
            (commit, then) => {
                let command = match (commit, then) {
                    (false, _) => TxCommand::Rollback,
                    // Turning auto-commit on commits first.
                    (true, Then::AutoCommit) => TxCommand::AutoCommit(true),
                    (true, _) => TxCommand::Commit,
                };
                for id in confirm.connections {
                    self.ending.insert(id, then);
                    self.services.backend.transaction(id, command);
                }
            }
        }
    }

    /// The transactions are dealt with: closes the window, unless an
    /// unsaved script keeps it.
    fn settle_and_quit(&mut self, cx: &mut EventCx) {
        self.tx_settled = true;
        if self.closes_window(cx) {
            cx.quit();
        }
    }

    /// A commit, rollback or switch finished: what waited on it follows.
    pub(super) fn transaction_done(
        &mut self,
        id: ConnectionId,
        command: TxCommand,
        result: Result<()>,
        cx: &mut EventCx,
    ) {
        let then = self.ending.remove(&id);
        if let Err(error) = result {
            let title = match command {
                TxCommand::Commit => "Could not commit",
                TxCommand::Rollback => "Could not roll back",
                TxCommand::AutoCommit(true) => "Could not switch to auto-commit",
                TxCommand::AutoCommit(false) => "Could not switch to manual commit",
            };
            self.toasts.push(error_toast(title, error.message));
            // Whatever else waited with it waits for the user again.
            if let Some(then) = then {
                self.ending.retain(|_, other| *other != then);
            }
            return;
        }
        match then {
            None => match command {
                TxCommand::Commit => {
                    self.toasts.push_success("Committed");
                }
                TxCommand::Rollback => self.info("Rolled back"),
                TxCommand::AutoCommit(_) => {}
            },
            Some(Then::AutoCommit) => {
                if command == TxCommand::Rollback {
                    self.services
                        .backend
                        .transaction(id, TxCommand::AutoCommit(true));
                }
            }
            Some(then) if self.ending.values().all(|other| *other != then) => match then {
                Then::Disconnect(target) => self.disconnect(target),
                Then::Quit => self.settle_and_quit(cx),
                Then::AutoCommit => {}
            },
            Some(_) => {}
        }
    }

    /// Auto-commit or manual, and while a transaction is open, Commit and
    /// Rollback. Transactions are SQL's.
    pub(super) fn transaction_controls(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: &Tab,
    ) -> Vec<Element<Self>> {
        let Some(id) = tab
            .connection
            .filter(|id| self.link(*id).is_online() && self.language(*id) == Language::Sql)
        else {
            return Vec::new();
        };
        let state = self.explorer.transaction(id);
        let mode = SegmentedControl::new("tx-mode", usize::from(state.manual))
            .items(["Auto", "Manual"])
            .on_change(move |shell: &mut Self, index, cx| {
                shell.transact(id, TxCommand::AutoCommit(index == 0));
                cx.notify();
            })
            .render(cx);
        let tip = if state.manual {
            "Changes wait in a transaction until you commit or roll them back"
        } else {
            "Each statement is committed as it runs"
        };
        let mut parts = vec![self.tip(cx, "tx-mode-tip", tip, mode)];
        if !state.manual && !state.open {
            return parts;
        }
        // Ending it while a statement runs would race that statement.
        let ready = tab.running.is_none() && state.open;
        let label = match state.writes {
            0 => "Commit".to_owned(),
            n => format!("Commit ({n})"),
        };
        let commit = Button::new("tx-commit", label)
            .variant(Variant::Secondary)
            .icon(icon("check"))
            .disabled(!ready)
            .on_click(move |shell: &mut Self, _, cx| {
                shell.transact(id, TxCommand::Commit);
                cx.notify();
            })
            .render(cx);
        let tip = if state.open {
            "Make the transaction's changes permanent"
        } else {
            "No transaction is open: the next change opens one"
        };
        parts.push(self.tip(cx, "tx-commit-tip", tip, commit));
        let rollback = IconButton::new("tx-rollback", "undo-2")
            .size(ComponentSize::Sm)
            .disabled(!ready)
            .on_click(move |shell: &mut Self, _, cx| {
                shell.transact(id, TxCommand::Rollback);
                cx.notify();
            });
        parts.push(
            self.tipped(
                rollback,
                "tx-rollback",
                "Roll back: undo the transaction's changes",
            )
            .render(cx),
        );
        parts
    }

    pub(super) fn transaction_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let dialog = Dialog::new("tx-dialog", self.tx_confirm.is_some())
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.tx_confirm = None;
                }
                cx.notify();
            });
        let Some(confirm) = &self.tx_confirm else {
            return dialog.render(cx);
        };
        let (title, after) = match confirm.then {
            Then::AutoCommit => ("Commit before switching to auto-commit?", "switching"),
            Then::Disconnect(_) => ("Commit before disconnecting?", "disconnecting"),
            Then::Quit => ("Commit before closing?", "closing"),
        };
        let names: Vec<String> = confirm
            .connections
            .iter()
            .map(|id| match self.explorer.transaction(*id).writes {
                0 => self.name(*id),
                1 => format!("{} (1 change)", self.name(*id)),
                n => format!("{} ({n} changes)", self.name(*id)),
            })
            .collect();
        let body = match names.as_slice() {
            [name] => format!(
                "\u{201C}{name}\u{201D} has a transaction open. Its changes are rolled back unless you commit them before {after}."
            ),
            names => format!(
                "{} connections have a transaction open: {}. Their changes are rolled back unless you commit them before {after}.",
                names.len(),
                names.join(", ")
            ),
        };
        dialog
            .title(title)
            .description(body)
            .cancel(
                Button::new("tx-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.tx_confirm = None;
                        cx.notify();
                    }),
            )
            .secondary(
                Button::new("tx-roll-back", "Roll back")
                    .variant(Variant::Secondary)
                    .icon(icon("undo-2"))
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.answer_transactions(false, cx);
                        cx.notify();
                    }),
            )
            .primary(
                Button::new("tx-confirm", "Commit")
                    .icon(icon("check"))
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.answer_transactions(true, cx);
                        cx.notify();
                    }),
            )
            .render(cx)
    }
}
