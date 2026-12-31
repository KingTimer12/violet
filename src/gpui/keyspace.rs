//! A key-value store's keys in the tree: listing them a page at a time by a
//! glob, and changing one from its menu. The commands are
//! `ui::key_flow`'s.

use higanbana_gpui::components::{
    Button, Callout, CalloutKind, Component, Dialog, DialogSize, Input, MenuItem, Variant,
};
use higanbana_gpui::prelude::*;
use violet_app::{CachePolicy, ExecOptions};
use violet_core::{ConnectionId, DbObject, QueryOutput};
use violet_lang::redis;

use super::{Shell, error_toast};
use crate::ui::key_flow::{self, KeyDialog, KeyOp};

/// Runs what changes the server, never from the cache.
pub const CHANGE: ExecOptions = ExecOptions {
    cache: CachePolicy::Off,
    page: None,
};

enum Ask {
    /// The glob a database's keys are listed with.
    Match {
        connection: ConnectionId,
        schema: String,
    },
    Key(KeyDialog),
}

/// The dialog over a database's keys, always in the shell.
#[derive(Default)]
pub struct KeyPrompt {
    ask: Option<Ask>,
    pub(super) text: TextInputState,
    pub(super) error: Option<String>,
}

impl KeyPrompt {
    pub const fn is_open(&self) -> bool {
        self.ask.is_some()
    }
}

impl Shell {
    /// Lists `schema`'s keys again from the first page, or the next page.
    pub(super) fn load_keys(&mut self, id: ConnectionId, schema: &str, more: bool) {
        if !self.link(id).is_online() {
            return;
        }
        let keys = self
            .explorer
            .keys
            .entry((id, schema.to_owned()))
            .or_default();
        if keys.loading || (more && keys.next.is_none()) {
            return;
        }
        keys.loading = true;
        keys.error = None;
        let (glob, cursor) = if more {
            (keys.applied.clone(), keys.next.clone())
        } else {
            (keys.glob(), None)
        };
        self.services
            .backend
            .load_entries(id, schema.to_owned(), glob, cursor);
    }

    pub(super) fn ask_key_match(&mut self, connection: ConnectionId, schema: String) {
        let pattern = self
            .explorer
            .keys
            .get(&(connection, schema.clone()))
            .map(|keys| keys.pattern.clone())
            .unwrap_or_default();
        self.key_prompt = KeyPrompt {
            ask: Some(Ask::Match { connection, schema }),
            text: TextInputState::with_text(pattern),
            error: None,
        };
    }

    pub(super) fn ask_key(&mut self, connection: ConnectionId, object: &DbObject, op: KeyOp) {
        let text = match op {
            KeyOp::Rename => object.name.clone(),
            KeyOp::Ttl | KeyOp::Delete => String::new(),
        };
        self.key_prompt = KeyPrompt {
            ask: Some(Ask::Key(KeyDialog {
                connection,
                schema: object.schema.clone(),
                key: object.name.clone(),
                op,
                text: String::new(),
            })),
            text: TextInputState::with_text(text),
            error: None,
        };
    }

    pub(super) fn submit_key_prompt(&mut self) {
        let typed = self.key_prompt.text.text().to_owned();
        match &mut self.key_prompt.ask {
            None => return,
            Some(Ask::Match { connection, schema }) => {
                let (id, schema) = (*connection, schema.clone());
                self.explorer
                    .keys
                    .entry((id, schema.clone()))
                    .or_default()
                    .pattern = typed;
                self.load_keys(id, &schema, false);
                self.rebuild_tree();
            }
            Some(Ask::Key(dialog)) => {
                dialog.text = typed;
                let script = match dialog.script() {
                    Ok(script) => script,
                    Err(error) => {
                        self.key_prompt.error = Some(error);
                        return;
                    }
                };
                let (id, schema, done) = (dialog.connection, dialog.schema.clone(), dialog.done());
                self.run_in_schema(id, schema, script, done);
            }
        }
        self.key_prompt = KeyPrompt::default();
    }

    /// Runs `script` in `schema`, whatever database the editors are on;
    /// `done` is said once it worked.
    pub(super) fn run_in_schema(
        &mut self,
        connection: ConnectionId,
        schema: String,
        script: String,
        done: String,
    ) {
        if !self.link(connection).is_online() {
            self.info("Connect first");
            return;
        }
        let request =
            self.services
                .backend
                .execute_in(connection, Some(schema.clone()), script, CHANGE);
        self.key_requests.insert(
            request,
            key_flow::Pending {
                connection,
                schema,
                done,
            },
        );
    }

    pub(super) fn key_command_done(
        &mut self,
        pending: key_flow::Pending,
        result: &violet_core::Result<QueryOutput>,
    ) {
        match result {
            Ok(output) if key_flow::refused(output) => {
                self.toasts
                    .push(error_toast("Nothing changed", key_flow::REFUSED));
            }
            Ok(_) => {
                self.toasts.push_success(pending.done);
            }
            Err(error) => {
                self.toasts.push(error_toast(
                    "The key could not be changed",
                    error.message.clone(),
                ));
            }
        }
        // Open data tabs of the database read their key again.
        let tabs: Vec<u64> = self
            .tabs
            .iter()
            .filter(|tab| {
                tab.connection == Some(pending.connection)
                    && !tab.reading.has_changes()
                    && tab
                        .reading
                        .view
                        .as_ref()
                        .is_some_and(|view| view.schema == pending.schema)
            })
            .map(|tab| tab.id)
            .collect();
        for tab in tabs {
            self.run_data(tab, violet_app::CachePolicy::Refresh);
        }
        self.load_keys(pending.connection, &pending.schema, false);
    }

    /// An editor on `schema`, with `read` in it.
    pub(super) fn redis_editor(&mut self, id: ConnectionId, schema: &str, read: &str) {
        let select = redis::actions::select(schema).unwrap_or_default();
        self.selected = Some(id);
        self.open_tab(Some(id), &format!("{select}\n{read}\n"));
    }

    /// The menu of a key-value store's database.
    pub(super) fn keyspace_items(&self, id: ConnectionId, schema: String) -> Vec<MenuItem<Self>> {
        let (editor, refresh, glob) = (schema.clone(), schema.clone(), schema.clone());
        vec![
            MenuItem::action("New Redis editor", move |shell: &mut Self, _| {
                shell.redis_editor(id, &editor, "");
            })
            .icon("terminal"),
            MenuItem::action("Match keys…", move |shell: &mut Self, _| {
                shell.ask_key_match(id, glob.clone());
            })
            .icon("funnel"),
            MenuItem::action("Refresh", move |shell: &mut Self, _| {
                shell.load_keys(id, &refresh, false);
                shell.rebuild_tree();
            })
            .icon("refresh-cw"),
            MenuItem::action("Copy name", move |shell: &mut Self, cx| {
                shell.copy_text(&schema, cx);
            })
            .icon("copy"),
        ]
    }

    /// The menu of a key.
    pub(super) fn key_items(&self, id: ConnectionId, object: &DbObject) -> Vec<MenuItem<Self>> {
        let (view, editor, name) = (object.clone(), object.clone(), object.name.clone());
        let ask = |label: &'static str, op: KeyOp| {
            let object = object.clone();
            MenuItem::action(label, move |shell: &mut Self, _| {
                shell.ask_key(id, &object, op);
            })
        };
        vec![
            MenuItem::action("View data", move |shell: &mut Self, _| {
                shell.browse(id, &view);
            })
            .icon("rows"),
            MenuItem::action("New Redis editor", move |shell: &mut Self, _| {
                let read = redis::browse(editor.subtype.as_deref(), &editor.name, None);
                shell.redis_editor(id, &editor.schema, &read);
            })
            .icon("terminal"),
            MenuItem::action("Copy name", move |shell: &mut Self, cx| {
                shell.copy_text(&name, cx);
            })
            .icon("copy"),
            MenuItem::separator(),
            ask("Set TTL…", KeyOp::Ttl).icon("clock"),
            ask("Rename…", KeyOp::Rename).icon("pencil"),
            ask("Delete…", KeyOp::Delete).icon("trash-2"),
        ]
    }

    pub(super) fn key_prompt_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let prompt = &self.key_prompt;
        let dialog = Dialog::new("key-prompt", prompt.is_open())
            .size(DialogSize::Sm)
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.key_prompt = KeyPrompt::default();
                }
                cx.notify();
            });
        let (title, hint, verb, place, placeholder, op) = match &prompt.ask {
            None => return dialog.render(cx),
            Some(Ask::Match { schema, .. }) => (
                "Match keys",
                "A glob the server matches names with. A plain word finds the keys containing it; empty lists them all.",
                "List",
                schema.clone(),
                "user:*",
                None,
            ),
            Some(Ask::Key(key)) => {
                let (title, hint, verb) = key_flow::wording(key.op);
                (
                    title,
                    hint,
                    verb,
                    format!("{} · {}", key.schema, key.key),
                    if key.op == KeyOp::Ttl {
                        "3600"
                    } else {
                        "new:name"
                    },
                    Some(key.op),
                )
            }
        };
        let muted = cx.theme().muted_foreground;
        let deletes = op == Some(KeyOp::Delete);
        let mut body = div().flex_col().gap(12.0).child(
            text(place)
                .font_family(higanbana_gpui::element::CODE_FONT)
                .text_color(muted),
        );
        if !deletes {
            body = body.child(
                Input::new("key-text", &prompt.text, |shell: &mut Self| {
                    &mut shell.key_prompt.text
                })
                .placeholder(placeholder)
                .invalid(prompt.error.is_some())
                .on_submit(|shell: &mut Self, _, cx| {
                    shell.submit_key_prompt();
                    cx.notify();
                })
                .render(cx),
            );
        }
        if let Some(error) = &prompt.error {
            body = body.child(Callout::<Self>::new(CalloutKind::Error, error.clone()).render(cx));
        }
        let submit = Button::new("key-submit", verb).on_click(|shell: &mut Self, _, cx| {
            shell.submit_key_prompt();
            cx.notify();
        });
        dialog
            .initial_focus(if deletes { "key-cancel" } else { "key-text" })
            .title(title)
            .description(hint)
            .child(body)
            .cancel(
                Button::new("key-cancel", "Cancel")
                    .variant(Variant::Ghost)
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.key_prompt = KeyPrompt::default();
                        cx.notify();
                    }),
            )
            .primary(if deletes {
                submit.variant(Variant::Destructive)
            } else {
                submit
            })
            .render(cx)
    }
}
