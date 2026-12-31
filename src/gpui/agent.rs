//! The agent panel beside the editor. The conversation, the protocol and
//! what the agent may do are `ui::agent_flow`'s: it writes
//! queries, reads the catalog through Violet's tools, and nothing else.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use higanbana_gpui::components::{
    Button, ChatPanel, ChatRole, ChatState, Checkbox, Component, ComponentSize, IconButton, Input,
    Variant,
};
use higanbana_gpui::prelude::*;

use super::Shell;
use super::ai::{code_block, selectable};
use crate::agent::DEFAULT_COMMAND;
use crate::ui::agent_flow::{AgentPanel, Entry, command_or_default, context, is_sql};
use crate::ui::mcp_flow::answer_tools;

/// How often tool calls waiting for the catalog are looked at, so that they
/// give up in time when nothing loads.
const WAITING: Duration = Duration::from_secs(1);

const CHAT: &str = "agent-chat";

pub struct AgentUi {
    pub panel: AgentPanel,
    /// The conversation as drawn, kept like the panel's entries, and what
    /// is typed under it.
    pub(super) chat: ChatState,
    /// Whether the command's field shows, and what is typed in it.
    setup: bool,
    command: TextInputState,
    /// Thoughts and tool calls unfolded, by their place in the conversation.
    unfolded: HashSet<usize>,
    /// A timer for the waiting tool calls is set.
    timer: bool,
}

impl Default for AgentUi {
    fn default() -> Self {
        Self {
            panel: AgentPanel::default(),
            // What the user typed is shown as typed, not read as markdown.
            chat: ChatState::new().plain_user(true),
            setup: false,
            command: TextInputState::default(),
            unfolded: HashSet::new(),
            timer: false,
        }
    }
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

    fn send_to_agent(&mut self, said: &str) {
        let context = context(self, &self.agent.panel);
        if !self.agent.panel.send(said, context) {
            // Nothing was sent: what was typed stays.
            self.agent.chat.input.set_text(said);
        }
    }

    /// Makes the conversation drawn say what the panel's does.
    pub(super) fn sync_chat(&mut self) {
        let AgentUi { panel, chat, .. } = &mut self.agent;
        for (index, entry) in panel.entries.iter().enumerate() {
            let (role, said) = match entry {
                Entry::User(said) => (ChatRole::User, said.as_str()),
                Entry::Agent { text, .. } => (ChatRole::Assistant, text.as_str()),
                _ => (ChatRole::Entry(index as u64), ""),
            };
            if chat.messages().get(index).is_some_and(|m| m.role == role) {
                chat.set_text(index, said);
            } else {
                chat.truncate(index);
                match role {
                    ChatRole::Entry(key) => chat.push_entry(key),
                    _ => chat.push(role, said),
                }
            }
        }
        chat.truncate(panel.entries.len());
        chat.set_busy(panel.working());
    }

    pub(super) fn agent_panel(&mut self, cx: &mut RenderCx<'_, Self>) -> Element<Self> {
        self.sync_chat();
        let theme = cx.theme().clone();
        let header = self.agent_header(cx);
        let ui = &self.agent;
        let context = Checkbox::new("agent-context", !ui.panel.no_context)
            .label("Send the editor and its schema, never rows")
            .on_change(|shell: &mut Self, on, cx| {
                shell.agent.panel.no_context = !on;
                cx.notify();
            })
            .render(cx);
        let chat = ChatPanel::new(CHAT, &ui.chat, |shell: &mut Self| &mut shell.agent.chat)
            .on_send(|shell: &mut Self, said, _| shell.send_to_agent(said))
            .on_stop(|shell: &mut Self, cx| {
                shell.agent.panel.cancel();
                cx.notify();
            })
            .on_insert(|shell: &mut Self, code, cx| {
                shell.insert_sql(code);
                cx.notify();
            })
            .insert_when(is_sql)
            .entry(|key, cx| self.agent_entry(cx, key as usize))
            .accessory(context)
            .disabled(!ui.panel.ready())
            .placeholder(if ui.panel.ready() {
                "Ask the agent…"
            } else {
                "The agent is not running"
            })
            .empty(
                "Ask the agent",
                "Ask about your data or have a query written. Messages carry the active \
                 editor and its schema, never rows.",
            )
            .render(cx);
        div()
            .size_full()
            .flex_col()
            .min_h(0.0)
            .bg(theme.sidebar)
            .child(header)
            .child(div().h(1.0).flex_shrink_0().bg(theme.border))
            .child(div().flex_1().min_h(0.0).child(chat))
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
                shell.agent.chat.clear();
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
            .child(super::chrome::lamp("agent-lamp", dot, busy))
            .child(
                div()
                    .flex_1()
                    .child(text(state).text_color(theme.muted_foreground)),
            )
            .child(self.tip(
                cx,
                "agent-power-tip",
                if running {
                    "Stop the agent"
                } else {
                    "Start the agent"
                },
                power,
            ))
            .child(self.tip(cx, "agent-new-tip", "New conversation", fresh))
            .child(self.tip(cx, "agent-setup-tip", "Agent command", setup))
            .child(self.tip(cx, "agent-close-tip", "Close the panel", close));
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

    /// What the conversation holds besides what each side said.
    fn agent_entry(&self, cx: &mut RenderCx<'_, Self>, index: usize) -> Element<Self> {
        let theme = cx.theme().clone();
        match self.agent.panel.entries.get(index) {
            None | Some(Entry::User(_) | Entry::Agent { .. }) => div(),
            Some(Entry::Thought(thought)) => self.fold(
                index,
                icon("chevron-right")
                    .size(13.0)
                    .text_color(theme.muted_foreground),
                "Thinking",
                || {
                    selectable(cx, ("agent-thought", index), thought)
                        .text_color(theme.muted_foreground)
                },
            ),
            Some(Entry::Tool(tool)) => {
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
                                cx,
                                ("agent-tool", index),
                                &tool.text,
                                260.0,
                            ));
                        }
                        body
                    },
                )
            }
            Some(Entry::Plan(steps)) => {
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
                        "in_progress" => ("›", theme.link),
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
            Some(Entry::Notice { text, error }) => selectable(cx, ("agent-notice", index), text)
                .text_color(if *error {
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
}

fn small(id: &'static str, icon: &'static str) -> IconButton<Shell> {
    IconButton::new(id, icon).size(ComponentSize::Sm)
}
