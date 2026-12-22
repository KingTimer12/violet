//! The agent panel beside the editor. The conversation, the protocol and
//! what the agent may do are the egui panel's (`ui::agent_flow`): it writes
//! queries, reads the catalog through Violet's tools, and nothing else.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use higanbana_gpui::components::{
    Button, Checkbox, Component, ComponentSize, IconButton, Input, Spinner, TextArea, Variant,
};
use higanbana_gpui::prelude::*;
use higanbana_gpui::scroll;

use super::Shell;
use super::ai::{code_block, paragraphs};
use crate::agent::DEFAULT_COMMAND;
use crate::ui::agent_flow::{
    AgentPanel, Block, Entry, command_or_default, context, is_sql, split_fences,
};
use crate::ui::mcp_flow::answer_tools;

/// How often tool calls waiting for the catalog are looked at, so that they
/// give up in time when nothing loads.
const WAITING: Duration = Duration::from_secs(1);

const LOG: &str = "agent-log";

#[derive(Default)]
pub struct AgentUi {
    pub panel: AgentPanel,
    input: RichTextState,
    /// Whether the command's field shows, and what is typed in it.
    setup: bool,
    command: TextInputState,
    /// Thoughts and tool calls unfolded, by their place in the conversation.
    unfolded: HashSet<usize>,
    /// A timer for the waiting tool calls is set.
    timer: bool,
    /// The user scrolled up: the log stays there. And where it was.
    away: bool,
    offset: f32,
}

impl Shell {
    pub(super) fn toggle_agent(&mut self, cx: &mut EventCx) {
        self.agent.panel.open = !self.agent.panel.open;
        if self.agent.panel.open && !self.agent.panel.running() {
            self.start_agent(cx);
        }
    }

    fn start_agent(&mut self, cx: &mut EventCx) {
        let cwd = self.services.scripts.root().to_path_buf();
        let wake = Arc::clone(&self.wake);
        self.agent.panel.start(
            command_or_default(&self.settings.agent_command),
            &cwd,
            move || wake(),
        );
        self.poll_agent(cx);
    }

    /// Answers the agent's tool calls and takes in what it sent.
    pub(super) fn poll_agent(&mut self, cx: &mut EventCx) {
        let calls = self.agent.panel.take_calls();
        if !calls.is_empty() {
            let (waiting, loads) = answer_tools(self, calls);
            for (id, needs) in loads {
                self.load_needs(id, needs);
            }
            self.agent.panel.pending = waiting;
            if !self.agent.panel.pending.is_empty() && !self.agent.timer {
                self.agent.timer = true;
                cx.spawn_timer(WAITING, |shell: &mut Self, cx| {
                    shell.agent.timer = false;
                    shell.poll_agent(cx);
                    cx.notify();
                });
            }
        }
        let cwd = self.services.scripts.root().to_path_buf();
        self.agent.panel.poll(&cwd);
    }

    fn send_to_agent(&mut self) {
        let context = context(self, &self.agent.panel);
        let text = self.agent.input.text().to_owned();
        if self.agent.panel.send(&text, context) {
            self.agent.input.set_text("");
            self.agent.away = false;
        }
    }

    pub(super) fn agent_panel(&mut self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        // Follows the end of the conversation until the user scrolls up.
        let (offset, end) = (cx.scroll_offset(LOG), cx.scroll_max(LOG));
        if offset >= end - 1.0 {
            self.agent.away = false;
        } else if offset < self.agent.offset - 1.0 {
            self.agent.away = true;
        }
        self.agent.offset = offset;
        if !self.agent.away {
            cx.scroll_to(LOG, f32::MAX);
        }

        let theme = cx.theme().clone();
        let header = self.agent_header(cx);
        let ui = &self.agent;
        let mut log = div().flex_col().gap(10.0).p(12.0);
        if ui.panel.entries.is_empty() {
            log = log.child(
                text(
                    "Ask about your data or have a query written. Messages carry the active \
                     editor and its schema, never rows.",
                )
                .text_color(theme.muted_foreground),
            );
        }
        for (index, entry) in ui.panel.entries.iter().enumerate() {
            log = log.child(self.agent_entry(cx, index, entry));
        }
        if ui.panel.working() {
            log = log.child(
                div()
                    .gap(8.0)
                    .items_center()
                    .text_color(theme.muted_foreground)
                    .child(Spinner::new("agent-working").size(12.0).render(cx))
                    .child(text("Working…")),
            );
        }
        let composer = self.agent_composer(cx);
        div()
            .size_full()
            .flex_col()
            .min_h(0.0)
            .bg(theme.sidebar)
            .child(header)
            .child(div().h(1.0).flex_shrink_0().bg(theme.border))
            .child(scroll(LOG).flex_1().min_h(0.0).child(log))
            .child(div().h(1.0).flex_shrink_0().bg(theme.border))
            .child(composer)
    }

    fn agent_header(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let theme = cx.theme().clone();
        let ui = &self.agent;
        let (state, busy) = ui.panel.status();
        let running = ui.panel.running();
        let dot = if busy {
            theme.warning
        } else if running {
            theme.success
        } else {
            theme.muted_foreground
        };
        let fresh = small("agent-new", "plus")
            .on_click(|shell: &mut Self, _, cx| {
                shell.agent.panel.entries.clear();
                shell.agent.unfolded.clear();
                shell.start_agent(cx);
                cx.notify();
            })
            .render(cx);
        let power = small("agent-power", if running { "power" } else { "play" })
            .on_click(move |shell: &mut Self, _, cx| {
                if running {
                    shell.agent.panel.stop();
                } else {
                    shell.start_agent(cx);
                }
                cx.notify();
            })
            .render(cx);
        let setup = small("agent-setup", "settings-2")
            .on_click(|shell: &mut Self, _, cx| {
                shell.agent.setup = !shell.agent.setup;
                let command = command_or_default(&shell.settings.agent_command).to_owned();
                shell.agent.command.set_text(command);
                cx.notify();
            })
            .render(cx);
        let close = small("agent-close", "x")
            .on_click(|shell: &mut Self, _, cx| {
                shell.toggle_agent(cx);
                cx.notify();
            })
            .render(cx);
        let bar = div()
            .h(44.0)
            .px(12.0)
            .gap(6.0)
            .items_center()
            .child(text("Agent").font_bold())
            .child(div().size(7.0).rounded(3.5).bg(dot))
            .child(
                div()
                    .flex_1()
                    .child(text(state).text_color(theme.muted_foreground)),
            )
            .child(power)
            .child(fresh)
            .child(setup)
            .child(close);
        let header = div().flex_col().flex_shrink_0().child(bar);
        if !ui.setup {
            return header;
        }
        let command = Input::new("agent-command", &ui.command, |shell: &mut Self| {
            &mut shell.agent.command
        })
        .placeholder(DEFAULT_COMMAND)
        .render(cx);
        let default = Button::new("agent-default", "Default")
            .variant(Variant::Ghost)
            .size(ComponentSize::Sm)
            .on_click(|shell: &mut Self, _, cx| {
                shell.agent.command.set_text(DEFAULT_COMMAND);
                cx.notify();
            })
            .render(cx);
        let save = Button::new("agent-save", "Save and restart")
            .variant(Variant::Secondary)
            .size(ComponentSize::Sm)
            .icon(icon("save"))
            .on_click(|shell: &mut Self, _, cx| {
                shell.settings.agent_command = shell.agent.command.text().trim().to_owned();
                shell.save_settings();
                shell.agent.setup = false;
                shell.start_agent(cx);
                cx.notify();
            })
            .render(cx);
        header.child(
            div()
                .flex_col()
                .gap(8.0)
                .px(12.0)
                .pb(12.0)
                .child(command)
                .child(
                    text(
                        "Any agent that speaks ACP. Claude Code's adapter needs Node, and Claude \
                         Code logged in.",
                    )
                    .text_color(theme.muted_foreground),
                )
                .child(div().gap(8.0).child(save).child(default)),
        )
    }

    fn agent_composer(&self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        let ui = &self.agent;
        let ready = ui.panel.ready();
        let working = ui.panel.working();
        // Enter sends; Shift+Enter breaks the line.
        let input = TextArea::new("agent-input", &ui.input, |shell: &mut Self| {
            &mut shell.agent.input
        })
        .placeholder(if ready {
            "Ask the agent…"
        } else {
            "The agent is not running"
        })
        .rows(2)
        .max_rows(8)
        .submit_on_enter()
        .on_submit(|shell: &mut Self, _, cx| {
            shell.send_to_agent();
            cx.notify();
        })
        .render(cx);
        let context = Checkbox::new("agent-context", !ui.panel.no_context)
            .label("Editor and schema")
            .on_change(|shell: &mut Self, on, cx| {
                shell.agent.panel.no_context = !on;
                cx.notify();
            })
            .render(cx);
        let action = if working {
            Button::new("agent-cancel", "Stop")
                .variant(Variant::Secondary)
                .size(ComponentSize::Sm)
                .icon(icon("stop"))
                .on_click(|shell: &mut Self, _, cx| {
                    shell.agent.panel.cancel();
                    cx.notify();
                })
                .render(cx)
        } else {
            Button::new("agent-send", "Send")
                .size(ComponentSize::Sm)
                .disabled(!ready || ui.input.text().trim().is_empty())
                .on_click(|shell: &mut Self, _, cx| {
                    shell.send_to_agent();
                    cx.notify();
                })
                .render(cx)
        };
        div()
            .flex_col()
            .flex_shrink_0()
            .gap(8.0)
            .p(12.0)
            .child(input)
            .child(
                div()
                    .items_center()
                    .child(div().flex_1().child(context))
                    .child(action),
            )
    }

    fn agent_entry(
        &self,
        cx: &mut RenderCx<'_, Self>,
        index: usize,
        entry: &Entry,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        match entry {
            Entry::User(said) => div()
                .px(10.0)
                .py(7.0)
                .rounded(8.0)
                .bg(theme.secondary)
                .text_color(theme.secondary_foreground)
                .child(paragraphs(said)),
            Entry::Agent { text, .. } => self.agent_message(cx, index, text),
            Entry::Thought(thought) => self.fold(
                index,
                icon("chevron-right")
                    .size(13.0)
                    .text_color(theme.muted_foreground),
                "Thinking",
                || paragraphs(thought).text_color(theme.muted_foreground),
            ),
            Entry::Tool(tool) => {
                let (mark, color) = match tool.status.as_str() {
                    "completed" => ("check", theme.success),
                    "failed" => ("x", theme.destructive),
                    _ => ("loader", theme.muted_foreground),
                };
                let title = if tool.title.is_empty() {
                    "Tool"
                } else {
                    &tool.title
                };
                self.fold(
                    index,
                    icon(mark).size(13.0).text_color(color),
                    title,
                    || {
                        let mut body = div().flex_col().gap(6.0);
                        for (path, lines) in &tool.diffs {
                            body = body.child(text(format!("{path} · {lines} lines")));
                        }
                        if !tool.text.is_empty() {
                            body = body.child(code_block(
                                &theme,
                                ("agent-tool", index),
                                &tool.text,
                                260.0,
                            ));
                        }
                        body
                    },
                )
            }
            Entry::Plan(steps) => {
                let mut plan = div()
                    .flex_col()
                    .gap(4.0)
                    .px(10.0)
                    .py(7.0)
                    .rounded(8.0)
                    .border(1.0, theme.border)
                    .child(text("Plan").text_color(theme.muted_foreground));
                for (step, status) in steps {
                    let (mark, color) = match status.as_str() {
                        "completed" => ("✓", theme.success),
                        "in_progress" => ("›", theme.primary),
                        _ => ("·", theme.muted_foreground),
                    };
                    plan = plan.child(
                        div()
                            .gap(6.0)
                            .child(text(mark).text_color(color))
                            .child(div().flex_1().min_w(0.0).child(text(step.clone()))),
                    );
                }
                plan
            }
            Entry::Notice { text, error } => paragraphs(text).text_color(if *error {
                theme.destructive
            } else {
                theme.muted_foreground
            }),
        }
    }

    /// A line that unfolds into `body`.
    fn fold(
        &self,
        index: usize,
        mark: Element<Self>,
        title: &str,
        body: impl FnOnce() -> Element<Self>,
    ) -> Element<Self> {
        let head = div()
            .id(("agent-fold", index))
            .gap(6.0)
            .items_center()
            .cursor_pointer()
            .on_click(move |shell: &mut Self, _, cx| {
                if !shell.agent.unfolded.remove(&index) {
                    shell.agent.unfolded.insert(index);
                }
                cx.notify();
            })
            .child(mark)
            .child(div().flex_1().min_w(0.0).child(text(title.to_owned())));
        let open = self.agent.unfolded.contains(&index);
        div()
            .flex_col()
            .gap(6.0)
            .child(head)
            .children(open.then(body))
    }

    /// The agent's words, and its code with a way to put SQL in the editor.
    fn agent_message(
        &self,
        cx: &mut RenderCx<'_, Self>,
        index: usize,
        message: &str,
    ) -> Element<Self> {
        let theme = cx.theme().clone();
        let mut out = div().flex_col().gap(8.0);
        for (part, block) in split_fences(message).into_iter().enumerate() {
            match block {
                Block::Text(words) if words.trim().is_empty() => {}
                Block::Text(words) => out = out.child(paragraphs(words.trim())),
                Block::Code { language, code } => {
                    // Parts of one message share its index.
                    let id = index * 1000 + part;
                    out = out.child(code_block(&theme, ("agent-code", id), code, 320.0));
                    let mut buttons = div().gap(6.0);
                    if is_sql(language) {
                        let sql = code.to_owned();
                        buttons = buttons.child(
                            Button::new(("agent-insert", id), "Insert in editor")
                                .variant(Variant::Secondary)
                                .size(ComponentSize::Sm)
                                .icon(icon("terminal"))
                                .on_click(move |shell: &mut Self, _, cx| {
                                    if let Some(tab) = shell.tabs.get(shell.active).map(|t| t.id) {
                                        shell.place_in_editor(tab, None, &sql);
                                    }
                                    cx.notify();
                                })
                                .render(cx),
                        );
                    }
                    let copied = code.to_owned();
                    out = out.child(
                        buttons.child(
                            IconButton::new(("agent-copy", id), "copy")
                                .size(ComponentSize::Sm)
                                .on_click(move |_: &mut Self, _, cx| {
                                    cx.clipboard_set_text(&copied);
                                })
                                .render(cx),
                        ),
                    );
                }
            }
        }
        out
    }
}

fn small(id: &'static str, icon: &'static str) -> IconButton<Shell> {
    IconButton::new(id, icon).size(ComponentSize::Sm)
}
