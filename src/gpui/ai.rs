//! Ask AI: a query from a description, a statement explained, or one that
//! failed fixed. What is sent and what stays here is decided in
//! `ui::ai_flow`; the answer goes into the editor for
//! review and never runs on its own.

use std::ops::Range;

use higanbana_gpui::components::{
    Badge, BorderBeam, Button, Callout, CalloutKind, Component, Dialog, DialogSize, DropdownMenu,
    Field, Form, FormState, Input, MenuItem, PasswordInput, PasswordState, SegmentedControl,
    SelectableText, Spinner, TextArea, Variant,
};
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll;
use violet_core::{ConnectionId, Language, Secret};
use violet_storage::KeyringApiKeys;

use super::motion::Moves;
use super::{Outcome, Shell, Tab, error_toast, keys};
use crate::ai::{self, AiSettings, Answer, Provider, Task};
use crate::ui::ai_flow::Edited;
use crate::ui::ai_flow::{
    Failure, Mode, NO_STATEMENT, SECRET, SchemaStatus, Unsent, has_key, index, language_name,
    place_answer, sent_note, subject,
};
use crate::ui::mcp_flow::Workbench as _;
use crate::ui::shortcuts::Command;
use crate::ui::state::Loadable;

/// The dialog. Always in the shell; `open` says whether it shows.
#[derive(Default)]
pub struct AiDialog {
    pub open: bool,
    /// Counts the requests, so an answer to an earlier one is dropped.
    asked: u64,
    tab: u64,
    task: Option<Task>,
    statement: Option<String>,
    /// Where a fix goes: the editor's range and the text it held.
    target: Option<(Range<usize>, String)>,
    /// Sends as soon as the schema is read and the provider is set up.
    auto: bool,
    prompt: RichTextState,
    /// Whether the provider settings show, and what is typed in them.
    setup: bool,
    form: FormState,
    provider: usize,
    anthropic_model: TextInputState,
    openai_url: TextInputState,
    openai_model: TextInputState,
    key: PasswordState,
    /// Whether the keychain holds a key for each provider.
    keys: [bool; 2],
    state: State,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Waiting,
    Done(Answer),
    Failed(String),
}

impl AiDialog {
    fn ready(&self, settings: &AiSettings) -> bool {
        settings.ready(self.keys[index(settings.provider)])
    }

    const fn waiting(&self) -> bool {
        matches!(self.state, State::Waiting)
    }

    /// Whether the request can go.
    fn can_send(&self, settings: &AiSettings) -> bool {
        self.ready(settings)
            && !self.waiting()
            && (self.task != Some(Task::Write) || !self.prompt.text().trim().is_empty())
    }

    /// Shows the provider settings, starting from the saved ones.
    fn show_setup(&mut self, settings: &AiSettings) {
        self.setup = true;
        self.provider = index(settings.provider);
        self.anthropic_model
            .set_text(settings.anthropic_model.clone());
        self.openai_url.set_text(settings.openai_url.clone());
        self.openai_model.set_text(settings.openai_model.clone());
        self.key.clear();
    }

    fn typed_settings(&self) -> AiSettings {
        AiSettings {
            provider: Provider::ALL[self.provider],
            anthropic_model: self.anthropic_model.text().to_owned(),
            openai_url: self.openai_url.text().to_owned(),
            openai_model: self.openai_model.text().to_owned(),
        }
    }
}

/// The failure a tab's last run left, to fix.
pub(super) fn failure(tab: &Tab) -> Option<Failure<'_>> {
    let Some(Outcome::Failed(error)) = &tab.outcome else {
        return None;
    };
    let (offset, original) = &tab.origin;
    // What Violet put before the statement, such as `EXPLAIN `. An explain
    // leaves the last semicolon out.
    let bare = original.trim_end().trim_end_matches(';').trim_end();
    let shift = tab
        .sent
        .find(bare)
        .map_or(0, |at| tab.sent[..at].chars().count());
    Some(Failure {
        error,
        original: original.clone(),
        offset: *offset,
        shift,
    })
}

impl Shell {
    /// Opens the dialog for the active editor; on the provider settings
    /// until they are complete. Explaining and fixing send right away.
    pub(super) fn open_ai(&mut self, mode: Mode, cx: &mut EventCx) {
        let Some(tab) = self.tabs.get(self.active).filter(|tab| tab.is_editor()) else {
            return;
        };
        let language = tab
            .connection
            .or(self.selected)
            .map_or(Language::Sql, |id| self.language(id));
        let asked = subject(
            mode,
            language,
            tab.editor.text(),
            tab.editor.selection(),
            failure(tab),
        );
        let tab = tab.id;
        let asked = match asked {
            Ok(asked) => asked,
            Err(Unsent::NoFailure) => return,
            Err(Unsent::NoStatement) => {
                self.info(NO_STATEMENT);
                return;
            }
            Err(Unsent::Secret) => {
                self.toasts.push(error_toast(SECRET.0, SECRET.1));
                return;
            }
        };
        self.ai = AiDialog {
            open: true,
            asked: self.ai.asked + 1,
            tab,
            task: Some(asked.task),
            statement: asked.statement,
            target: asked.target,
            auto: mode != Mode::Write,
            keys: Provider::ALL.map(has_key),
            ..AiDialog::default()
        };
        if !self.ai.ready(&self.settings.ai) {
            self.ai.show_setup(&self.settings.ai);
        }
        self.ai_step(cx);
    }

    fn close_ai(&mut self) {
        // The count stays: an answer on its way is dropped.
        self.ai = AiDialog {
            asked: self.ai.asked + 1,
            ..AiDialog::default()
        };
    }

    fn ai_connection(&self) -> Option<ConnectionId> {
        let tab = self.tabs.iter().find(|tab| tab.id == self.ai.tab)?;
        tab.connection.or(self.selected)
    }

    /// The schema to send, and what the dialog says of it.
    fn ai_schema(&self) -> (Option<ConnectionId>, ai::Schema, SchemaStatus) {
        let connection = self.ai_connection();
        let schema = connection.map_or_else(ai::Schema::default, |id| self.schema_for_ai(id));
        let online = connection.is_some_and(|id| self.link(id).is_online());
        let listing = connection.is_some_and(|id| {
            matches!(
                self.explorer.schemas.get(&id),
                None | Some(Loadable::Idle | Loadable::Loading)
            )
        });
        let status = SchemaStatus {
            connection: connection.map(|id| self.name(id)),
            online,
            described: schema.described,
            relations: schema.relations,
            loading: online && (listing || !schema.needs.is_empty()),
        };
        (connection, schema, status)
    }

    /// Loads what the request still needs of the schema, and sends one that
    /// was waiting for it. Called when the dialog opens and as things load.
    pub(super) fn ai_step(&mut self, cx: &mut EventCx) {
        if !self.ai.open {
            return;
        }
        let (connection, schema, status) = self.ai_schema();
        if let Some(id) = connection {
            self.load_needs(id, schema.needs);
        }
        if self.ai.auto && !status.loading && self.ai.ready(&self.settings.ai) {
            self.ai_generate(cx);
        }
    }

    /// Sends the request, off the interface thread.
    pub(super) fn ai_generate(&mut self, cx: &mut EventCx) {
        if !self.ai.open || !self.ai.can_send(&self.settings.ai) {
            return;
        }
        let Some(task) = self.ai.task.clone() else {
            return;
        };
        let (connection, schema, _) = self.ai_schema();
        let language = connection.map_or(Language::Sql, |id| self.language(id));
        let request = ai::Request {
            product: self.product(connection),
            language: language_name(language).to_owned(),
            schema: schema.text,
            task,
            statement: self.ai.statement.clone(),
            prompt: self.ai.prompt.text().trim().to_owned(),
        };
        let settings = self.settings.ai.clone();
        self.ai.auto = false;
        self.ai.asked += 1;
        self.ai.state = State::Waiting;
        let asked = self.ai.asked;
        cx.spawn(
            move || match KeyringApiKeys.get(settings.provider.key_name()) {
                Ok(key) => ai::ask(&settings, key.as_ref(), &request),
                Err(error) => Err(error.to_string()),
            },
            move |shell: &mut Self, answer, cx| {
                if shell.ai.asked == asked {
                    shell.ai.state = match answer {
                        Ok(answer) => State::Done(answer),
                        Err(error) => State::Failed(error),
                    };
                    cx.notify();
                }
            },
        );
    }

    /// Puts the answer in its editor, selected, and closes the dialog.
    fn ai_insert(&mut self) {
        let State::Done(answer) = &self.ai.state else {
            return;
        };
        let sql = answer.sql.clone();
        let target = self.ai.target.clone();
        self.place_in_editor(self.ai.tab, target.as_ref(), &sql);
        self.close_ai();
    }

    /// Puts `sql` in an editor, selected: over `target` while that is
    /// unchanged, else at the cursor.
    pub(super) fn place_in_editor(
        &mut self,
        tab_id: u64,
        target: Option<&(Range<usize>, String)>,
        sql: &str,
    ) {
        let selected = self.selected;
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) else {
            return;
        };
        let language = tab
            .connection
            .or(selected)
            .map_or(Language::Sql, |id| self.language(id));
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return;
        };
        let Edited { text, selection } = place_answer(
            tab.editor.text(),
            tab.editor.selection(),
            target,
            language,
            sql,
        );
        // One edit, so that one undo takes it back.
        tab.editor.replace_range(0..tab.editor.text().len(), &text);
        tab.editor.set_selection(selection);
    }

    /// Puts `sql` in the active editor, on lines of its own, and the cursor
    /// after it.
    pub(super) fn insert_sql(&mut self, sql: &str) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        if !tab.is_editor() {
            self.info("Open an editor to insert it into");
            return;
        }
        self.place_in_editor(tab.id, None, sql);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            let end = tab.editor.selection().end;
            let text = tab.editor.text();
            let after = end + text[end..].len() - text[end..].trim_start_matches('\n').len();
            tab.editor.set_caret(after.min(end + 1), false);
        }
        self.focus_editor = true;
    }

    /// Keeps the provider settings, and the key in the keychain.
    fn save_ai_settings(&mut self, cx: &mut EventCx) {
        let settings = self.ai.typed_settings();
        let provider = settings.provider;
        if !self.ai.key.is_empty() {
            let key = Secret::new(self.ai.key.text().to_owned());
            if let Err(error) = KeyringApiKeys.set(provider.key_name(), &key) {
                self.toasts
                    .push(error_toast("The API key was not saved", error.to_string()));
                return;
            }
        }
        self.settings.ai = settings;
        self.save_settings();
        self.ai.key.clear();
        self.ai.keys[index(provider)] = has_key(provider);
        if self.ai.ready(&self.settings.ai) {
            self.ai.setup = false;
        }
        self.ai_step(cx);
    }

    /// Takes a provider's key out of the keychain.
    fn forget_ai_key(&mut self) {
        let provider = Provider::ALL[self.ai.provider];
        if let Err(error) = KeyringApiKeys.delete(provider.key_name()) {
            self.toasts.push(error_toast(
                "The API key was not removed",
                error.to_string(),
            ));
        }
        self.ai.keys[index(provider)] = has_key(provider);
    }

    /// The toolbar's AI menu.
    pub(super) fn ai_button(
        &self,
        cx: &mut RenderCx<'_, Self>,
        tab: &Tab,
        narrow: bool,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let trigger = super::chrome::tool(
            &theme,
            "ai-trigger",
            "sparkles",
            (!narrow).then_some("Ask AI"),
        );
        let item = |label: &'static str, mode: Mode| {
            MenuItem::action(label, move |shell: &mut Self, cx| shell.open_ai(mode, cx))
        };
        let mut write = item("Write a query…", Mode::Write);
        if let Some(stroke) = keys::keystroke(Command::AskAi) {
            write = write.keystroke(&stroke);
        }
        let mut items = vec![write, item("Explain the statement", Mode::Explain)];
        if super::results::fixable(tab) {
            items.push(item("Fix the statement", Mode::Fix));
        }
        let menu = DropdownMenu::new(
            "ai-menu",
            &self.ai_menu,
            |shell: &mut Self| &mut shell.ai_menu,
            trigger,
        )
        .items(items)
        .render(cx);
        self.tip(
            cx,
            "ai-tip",
            "Have a query written, explained or fixed",
            menu,
        )
    }

    pub(super) fn ai_dialog(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let d = &self.ai;
        let dialog = Dialog::new("ask-ai", d.open)
            .size(DialogSize::Lg)
            .initial_focus(if d.setup { "ai-setup" } else { "ai-prompt" })
            .on_open_change(|shell: &mut Self, open, cx| {
                if !open {
                    shell.close_ai();
                }
                cx.notify();
            });
        let Some(task) = d.task.as_ref().filter(|_| d.open) else {
            return dialog.render(cx);
        };
        let theme = cx.theme().clone();
        let settings = &self.settings.ai;
        let (connection, _, status) = self.ai_schema();
        let language = connection.map_or(Language::Sql, |id| self.language(id));
        let (title, hint, rows, doing, verb) = match task {
            Task::Write => (
                "Ask AI",
                "Describe the query: customers who ordered nothing this year…",
                3,
                "Writing the query…",
                "Generate",
            ),
            Task::Explain => (
                "Explain the statement",
                "Anything in particular to ask about it? (optional)",
                1,
                "Reading the statement…",
                "Explain",
            ),
            Task::Fix(_) => (
                "Fix the statement",
                "Anything the fix should keep in mind? (optional)",
                1,
                "Fixing the statement…",
                "Fix",
            ),
        };
        let provider = div()
            .gap(6.0)
            .items_center()
            .text_color(theme.muted_foreground)
            .child(div().flex_1().child(text(format!(
                "{} · {}",
                settings.provider.label(),
                settings.model()
            ))))
            .child(self.act(
                cx,
                (
                    "ai-setup",
                    "settings-2",
                    if d.setup {
                        "Hide provider settings"
                    } else {
                        "Provider settings"
                    },
                ),
                false,
                |shell, _| {
                    if shell.ai.setup {
                        shell.ai.setup = false;
                    } else {
                        shell.ai.show_setup(&shell.settings.ai);
                    }
                },
            ));
        let mut body = div().flex_col().gap(12.0).child(provider);
        if d.setup {
            body = body
                .child(self.ai_setup(cx))
                .child(div().h(1.0).bg(theme.border));
        }
        body = body.child(text(sent_note(&status, task)).text_color(theme.muted_foreground));
        if *task != Task::Write
            && let Some(statement) = &d.statement
        {
            body = body.child(code_block(cx, "ai-statement", statement, 120.0));
        }
        let prompt = TextArea::new("ai-prompt", &d.prompt, |shell: &mut Self| {
            &mut shell.ai.prompt
        })
        .placeholder(hint)
        .rows(rows)
        .max_rows(8)
        .disabled(d.waiting())
        .on_submit(|shell: &mut Self, _, cx| {
            shell.ai_generate(cx);
            cx.notify();
        })
        .render(cx);
        let writing = matches!(d.state, State::Waiting).then(|| {
            BorderBeam::new()
                .radius(theme.radius)
                .glow(14.0)
                .period(2.6)
                .render(cx)
        });
        body = body.child(div().relative().w_full().child(prompt).children(writing));
        match &d.state {
            State::Idle => {}
            State::Waiting => {
                body = body.child(
                    div()
                        .gap(8.0)
                        .items_center()
                        .text_color(theme.muted_foreground)
                        .child(Spinner::new("ai-waiting").size(14.0).render(cx))
                        .child(text(doing)),
                );
            }
            State::Failed(error) => {
                body =
                    body.child(Callout::<Self>::new(CalloutKind::Error, error.clone()).render(cx));
            }
            State::Done(answer) => {
                if !answer.sql.is_empty() {
                    if language == Language::Sql && !crate::sql::plan(&answer.sql).reads_only {
                        body = body.child(
                            div().child(
                                Badge::new("Changes data or structure")
                                    .variant(Variant::Destructive)
                                    .render(cx),
                            ),
                        );
                    }
                    body = body
                        .child(code_block(cx, "ai-answer", &answer.sql, 240.0).rise("ai-in", 0));
                }
                if !answer.notes.is_empty() {
                    body = body.child(scroll("ai-notes").max_h(220.0).child(selectable(
                        cx,
                        "ai-notes-text",
                        &answer.notes,
                    )));
                }
            }
        }
        if !d.ready(settings) {
            body = body.child(
                text("Finish the provider settings first.").text_color(theme.muted_foreground),
            );
        }

        let mut buttons = div().gap(8.0).child(
            Button::new("ai-close", "Close")
                .variant(Variant::Ghost)
                .on_click(|shell: &mut Self, _, cx| {
                    shell.close_ai();
                    cx.notify();
                })
                .render(cx),
        );
        let settled = matches!(d.state, State::Done(_) | State::Failed(_));
        let send = Button::new("ai-generate", if settled { "Try again" } else { verb })
            .variant(if settled {
                Variant::Secondary
            } else {
                Variant::default()
            })
            .icon(icon("sparkles"))
            .disabled(!d.can_send(settings))
            .on_click(|shell: &mut Self, _, cx| {
                shell.ai_generate(cx);
                cx.notify();
            })
            .render(cx);
        buttons = buttons.child(self.tip(
            cx,
            "ai-generate-tip",
            format!("Send the request ({})", keys::hint(Command::RunStatement)),
            send,
        ));
        if let State::Done(answer) = &d.state
            && !answer.sql.is_empty()
        {
            let sql = answer.sql.clone();
            buttons = buttons
                .child(
                    Button::new("ai-copy", "Copy")
                        .variant(Variant::Secondary)
                        .icon(icon("copy"))
                        .on_click(move |shell: &mut Self, _, cx| {
                            shell.copy_text(&sql, cx);
                            cx.notify();
                        })
                        .render(cx),
                )
                .child(
                    Button::new(
                        "ai-insert",
                        if d.target.is_some() {
                            "Replace the statement"
                        } else {
                            "Insert in editor"
                        },
                    )
                    .icon(icon("check"))
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.ai_insert();
                        cx.notify();
                    })
                    .render(cx),
                );
        }
        dialog.title(title).child(body).footer(buttons).render(cx)
    }

    /// The provider settings.
    fn ai_setup(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let d = &self.ai;
        let provider = Provider::ALL[d.provider];
        let kept = d.keys[d.provider];
        let picker = SegmentedControl::new("ai-provider", d.provider)
            .items(Provider::ALL.map(Provider::label))
            .on_change(|shell: &mut Self, picked, cx| {
                shell.ai.provider = picked;
                // A key typed for one provider is not the other's.
                shell.ai.key.clear();
                cx.notify();
            })
            .render(cx);
        let mut form = Form::new("ai-form", &d.form, |shell: &mut Self| &mut shell.ai.form);
        match provider {
            Provider::Anthropic => {
                let model = Input::new("ai-model", &d.anthropic_model, |shell: &mut Self| {
                    &mut shell.ai.anthropic_model
                })
                .placeholder("claude-opus-5-5")
                .render(cx);
                form = form.field(Field::new("Model", model).control_id("ai-model"));
            }
            Provider::OpenAi => {
                let url = Input::new("ai-url", &d.openai_url, |shell: &mut Self| {
                    &mut shell.ai.openai_url
                })
                .placeholder("https://api.openai.com/v1, or http://localhost:11434/v1 for Ollama")
                .render(cx);
                let model = Input::new("ai-model", &d.openai_model, |shell: &mut Self| {
                    &mut shell.ai.openai_model
                })
                .placeholder("Model name")
                .render(cx);
                form = form
                    .field(Field::new("API address", url).control_id("ai-url"))
                    .field(Field::new("Model", model).control_id("ai-model"));
            }
        }
        let key = PasswordInput::new("ai-key", &d.key, |shell: &mut Self| &mut shell.ai.key)
            .placeholder(match (kept, provider) {
                (true, _) => "Saved in the keychain; type to replace it",
                (false, Provider::Anthropic) => "sk-ant-…",
                (false, Provider::OpenAi) => "Optional for local servers",
            })
            .render(cx);
        form = form.field(Field::new("API key", key).control_id("ai-key"));
        let muted = cx.theme().muted_foreground;
        let mut buttons = div().gap(8.0).items_center().child(
            div()
                .flex_1()
                .child(text("Keys stay in the system keychain.").text_color(muted)),
        );
        if kept {
            buttons = buttons.child(
                Button::new("ai-forget", "Forget key")
                    .variant(Variant::Ghost)
                    .icon(icon("trash-2"))
                    .on_click(|shell: &mut Self, _, cx| {
                        shell.forget_ai_key();
                        cx.notify();
                    })
                    .render(cx),
            );
        }
        let save = Button::new("ai-save", "Save settings")
            .variant(Variant::Secondary)
            .icon(icon("save"))
            .on_click(|shell: &mut Self, _, cx| {
                shell.save_ai_settings(cx);
                cx.notify();
            })
            .render(cx);
        div()
            .flex_col()
            .gap(10.0)
            .child(picker)
            .child(form.render(cx))
            .child(buttons.child(save))
    }
}

/// Text with its line breaks, to be selected and copied.
pub(super) fn selectable(
    cx: &mut RenderCx<'_, Shell>,
    id: impl Into<higanbana_gpui::ElementId>,
    body: &str,
) -> Element<Shell> {
    SelectableText::new(id, body.to_owned())
        .render(cx)
        .w(higanbana_gpui::pct(100.0))
}

/// Code in a frame, scrolling past `height`.
pub(super) fn code_block(
    cx: &mut RenderCx<'_, Shell>,
    id: impl Into<higanbana_gpui::ElementId>,
    code: &str,
    height: f32,
) -> Element<Shell> {
    let theme = cx.theme();
    let id = id.into();
    let text = selectable(cx, ("code-text", id.0 as usize), code)
        .p(10.0)
        .font_family(higanbana_gpui::element::CODE_FONT)
        .text_size(12.0);
    div()
        .flex_col()
        .rounded(theme.radius)
        .border(1.0, theme.border)
        .bg(theme.muted)
        .overflow_hidden()
        .child(scroll(id).max_h(height).child(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use violet_core::{DbError, ErrorKind};

    fn failed(sent: &str, origin: (usize, &str)) -> Tab {
        let mut tab = Tab::new(1, "T".into(), None, "SELECT 1;\nSELECT nope;");
        tab.sent = sent.to_owned();
        tab.origin = (origin.0, origin.1.to_owned());
        tab.outcome = Some(Outcome::Failed(DbError {
            position: Some(16),
            detail: Some("Key (email)=(a@b.c)".into()),
            ..DbError::new(ErrorKind::Query, "no such column")
        }));
        tab
    }

    #[test]
    fn a_failed_explain_points_at_the_statement_the_user_wrote() {
        let tab = failed("EXPLAIN SELECT nope", (10, "SELECT nope;"));
        let found = failure(&tab).expect("a failure");
        assert_eq!((found.offset, found.shift), (10, 8));
        let asked = subject(
            Mode::Fix,
            Language::Sql,
            tab.editor.text(),
            0..0,
            Some(found),
        )
        .expect("something to fix");
        assert_eq!(asked.target, Some((10..22, "SELECT nope;".to_owned())));
        let Task::Fix(why) = asked.task else {
            panic!("a fix");
        };
        assert!(why.contains("At character 8 "), "{why}");
        // Servers put row values in the detail: it is not sent.
        assert!(!why.contains("a@b.c"), "{why}");
    }

    #[test]
    fn a_tab_that_did_not_fail_has_nothing_to_fix() {
        assert!(failure(&Tab::new(1, "T".into(), None, "SELECT 1")).is_none());
    }

    #[test]
    fn the_dialog_draws_in_every_state() {
        let mut fixture = crate::gpui::tests::fixture();
        crate::gpui::tests::connect(&mut fixture.shell, fixture.id);
        let shell = &mut fixture.shell;
        shell.ai = AiDialog {
            open: true,
            tab: shell.tabs[0].id,
            task: Some(Task::Fix("no such column".into())),
            statement: Some("SELECT nope".into()),
            ..AiDialog::default()
        };
        shell.ai.show_setup(&AiSettings::default());
        let tree = crate::gpui::tests::draw(shell);
        assert!(tree.find("ai-key").is_some() && tree.find("ai-insert").is_none());
        shell.ai.setup = false;
        shell.ai.state = State::Waiting;
        assert!(!shell.ai.can_send(&shell.settings.ai));
        crate::gpui::tests::draw(shell);
        shell.ai.state = State::Failed("refused".into());
        crate::gpui::tests::draw(shell);
        shell.ai.state = State::Done(Answer {
            sql: "DELETE FROM t".into(),
            notes: "One.\n\nTwo.".into(),
        });
        let tree = crate::gpui::tests::draw(shell);
        let insert = tree.rect(tree.find("ai-insert").expect("a way to insert it"));
        assert!(insert.origin.y + insert.size.height <= 860.0, "{insert:?}");
        shell.ai_insert();
        assert!(!shell.ai.open);
        assert_eq!(shell.tabs[0].editor.text(), "DELETE FROM t;\n");
    }

    #[test]
    fn an_unsent_answer_is_dropped_once_the_dialog_closes() {
        let mut fixture = crate::gpui::tests::fixture();
        let shell = &mut fixture.shell;
        let asked = shell.ai.asked;
        shell.close_ai();
        assert_ne!(shell.ai.asked, asked);
    }
}
