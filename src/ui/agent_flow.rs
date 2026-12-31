//! The agent panel: a coding agent such as Claude Code beside the editor,
//! spoken to over ACP (`crate::agent`), that writes queries and nothing
//! else. It gets no files, no shell and no way to run a statement: Claude
//! Code starts without its built-in tools, every permission it asks for but
//! Violet's own read-only tools is refused, and what it learns of the
//! databases comes from those MCP tools (`crate::mcp`), which read the
//! catalog and the editor, never rows.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};
use violet_core::Language;

use super::mcp_flow::{Pending, Workbench};
use super::state::Link;
use crate::agent::{self, Agent, Incoming, RpcError};

/// The panel, open or not, and its conversation.
#[derive(Default)]
pub struct AgentPanel {
    pub open: bool,
    conn: Option<Conn>,
    pub entries: Vec<Entry>,
    /// Leave the editor and schema out of the next messages.
    pub no_context: bool,
    /// Violet's MCP server, started with the first agent.
    mcp: Option<crate::mcp::Server>,
    /// Tool calls waiting for the catalog.
    pub pending: Vec<Pending>,
}

struct Conn {
    agent: Agent,
    phase: Phase,
    /// The `session/prompt` waiting for its end.
    prompt: Option<u64>,
    /// Whether the session has Violet's MCP tools.
    tools: bool,
}

/// What Claude Code is told it is, in place of its coding prompt.
const SYSTEM_PROMPT: &str = "You are the query assistant inside Violet, a database client. \
You write SQL (or the commands of the connection's database) for what the user asks, and \
nothing else: you cannot run statements, read rows, or touch files, and must not try. \
Use the violet tools to learn the user's connections, schemas, tables and columns, and the \
editor they are in, before writing; use only names that exist there. Answer with the \
statement in a fenced ```sql block, then a sentence or two on what it does and anything to \
check before running it, such as a write without a WHERE. The user inserts it in their editor \
and runs it themselves. Reply in the language the user writes in.";

/// Violet's MCP tools as Claude Code names them: `mcp__violet__<tool>`.
fn violet_tools() -> Vec<String> {
    crate::mcp::tools()
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| tool.get("name")?.as_str())
        .map(|name| format!("mcp__violet__{name}"))
        .collect()
}

/// Whether a permission request is for one of Violet's own tools, which
/// only read the catalog and the editor. Only Claude Code's tool name
/// counts: a title is free text, any tool can carry one that reads alike.
fn asks_for_violet_tool(params: &Value) -> bool {
    let named = params
        .pointer("/toolCall/_meta/claudeCode/toolName")
        .and_then(Value::as_str);
    named.is_some_and(|name| violet_tools().iter().any(|tool| tool == name))
}

/// The answer that allows a permission request once, when it offers that.
fn allowance(params: &Value) -> Option<Value> {
    let option = params
        .get("options")?
        .as_array()?
        .iter()
        .find(|option| option.get("kind").and_then(Value::as_str) == Some("allow_once"))?
        .get("optionId")?
        .clone();
    Some(json!({"outcome": {"outcome": "selected", "optionId": option}}))
}

/// The session options that keep Claude Code to writing queries: none of
/// its built-in tools (shell, files, web, subagents), none of the user's
/// own settings, hooks or MCP servers, and the prompt above. Agents other
/// than Claude Code ignore them.
fn session_meta() -> Value {
    json!({
        "systemPrompt": SYSTEM_PROMPT,
        "claudeCode": {
            "options": {
                "tools": [],
                "settingSources": [],
                "strictMcpConfig": true,
                // Violet's own tools only read: no asking for each call.
                "allowedTools": violet_tools()
            }
        }
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    /// Waiting for `initialize`'s answer, by request id.
    Starting(u64),
    /// Waiting for `session/new`'s answer.
    Opening(u64),
    Ready(String),
}

/// One thing in the conversation.
#[derive(Debug)]
pub enum Entry {
    User(String),
    Agent { id: Option<String>, text: String },
    Thought(String),
    Tool(Tool),
    Plan(Vec<(String, String)>),
    Notice { text: String, error: bool },
}

#[derive(Debug, Default)]
pub struct Tool {
    id: String,
    pub title: String,
    pub status: String,
    pub text: String,
    /// Files changed: path, then the new text's line count.
    pub diffs: Vec<(String, usize)>,
}

/// What the panel shows of the agent's state.
fn status(conn: Option<&Conn>) -> (&'static str, bool) {
    match conn.map(|conn| (&conn.phase, conn.prompt.is_some())) {
        None => ("Stopped", false),
        Some((Phase::Starting(_) | Phase::Opening(_), _)) => ("Starting…", true),
        Some((Phase::Ready(_), true)) => ("Working…", true),
        Some((Phase::Ready(_), false)) => ("Ready", false),
    }
}

impl AgentPanel {
    /// The agent's state in a word, and whether it is busy.
    pub fn status(&self) -> (&'static str, bool) {
        status(self.conn.as_ref())
    }

    fn notice(&mut self, text: impl Into<String>, error: bool) {
        self.entries.push(Entry::Notice {
            text: text.into(),
            error,
        });
    }

    /// Takes in a `session/update`.
    fn update(&mut self, update: &Value) {
        let text_of = |update: &Value| {
            update
                .pointer("/content/text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        match update.get("sessionUpdate").and_then(Value::as_str) {
            Some("agent_message_chunk") => {
                let id = update
                    .get("messageId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let chunk = text_of(update);
                match self.entries.last_mut() {
                    Some(Entry::Agent { id: last, text }) if id.is_none() || *last == id => {
                        text.push_str(&chunk);
                    }
                    _ => self.entries.push(Entry::Agent { id, text: chunk }),
                }
            }
            Some("agent_thought_chunk") => {
                let chunk = text_of(update);
                match self.entries.last_mut() {
                    Some(Entry::Thought(text)) => text.push_str(&chunk),
                    _ => self.entries.push(Entry::Thought(chunk)),
                }
            }
            Some("tool_call" | "tool_call_update") => {
                let Some(id) = update.get("toolCallId").and_then(Value::as_str) else {
                    return;
                };
                let index = self
                    .entries
                    .iter()
                    .position(|entry| matches!(entry, Entry::Tool(tool) if tool.id == id));
                let index = index.unwrap_or_else(|| {
                    self.entries.push(Entry::Tool(Tool {
                        id: id.to_owned(),
                        status: "pending".to_owned(),
                        ..Tool::default()
                    }));
                    self.entries.len() - 1
                });
                let Entry::Tool(tool) = &mut self.entries[index] else {
                    return;
                };
                apply_tool(tool, update);
            }
            Some("plan") => {
                let entries = update
                    .get("entries")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|entry| {
                        let field = |name: &str| {
                            entry
                                .get(name)
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned()
                        };
                        (field("content"), field("status"))
                    })
                    .collect();
                // One plan, kept up to date where it first showed.
                match self
                    .entries
                    .iter_mut()
                    .rev()
                    .find(|entry| matches!(entry, Entry::Plan(_)))
                {
                    Some(Entry::Plan(plan)) => *plan = entries,
                    _ => self.entries.push(Entry::Plan(entries)),
                }
            }
            _ => {}
        }
    }
}

/// Puts a tool call's report on `tool`: only the fields it carries.
fn apply_tool(tool: &mut Tool, update: &Value) {
    if let Some(title) = update.get("title").and_then(Value::as_str) {
        title.clone_into(&mut tool.title);
    }
    if let Some(status) = update.get("status").and_then(Value::as_str) {
        status.clone_into(&mut tool.status);
    }
    let Some(content) = update.get("content").and_then(Value::as_array) else {
        return;
    };
    tool.text.clear();
    tool.diffs.clear();
    for item in content {
        match item.get("type").and_then(Value::as_str) {
            Some("diff") => {
                let path = item.get("path").and_then(Value::as_str).unwrap_or_default();
                let lines = item
                    .get("newText")
                    .and_then(Value::as_str)
                    .map_or(0, |text| text.lines().count());
                tool.diffs.push((path.to_owned(), lines));
            }
            Some("content") => {
                if let Some(text) = item.pointer("/content/text").and_then(Value::as_str) {
                    if !tool.text.is_empty() {
                        tool.text.push('\n');
                    }
                    tool.text.push_str(text);
                }
            }
            _ => {}
        }
    }
}

/// What goes with a message to the agent about the editor in front. With
/// Violet's tools the agent reads the schema itself.
pub fn context(bench: &impl Workbench, panel: &AgentPanel) -> Option<String> {
    if panel.no_context {
        None
    } else if panel.conn.as_ref().is_some_and(|conn| conn.tools) {
        bench.editor_for_agent().ok()
    } else {
        agent_context(bench)
    }
}

/// The active editor, its connection and schema, as a note for the
/// agent. Secrets in the editor are taken out; no rows are read.
fn agent_context(bench: &impl Workbench) -> Option<String> {
    let tab = bench.editor()?;
    let language = tab
        .connection
        .map_or(Language::Sql, |id| bench.language(id));
    let mut note = String::from(
        "Context from Violet, the database client the user is in. You cannot run \
         queries on their databases: write a statement in a ```sql block and the user \
         can insert it in the editor and run it there.\n",
    );
    if let Some(id) = tab.connection {
        let product = match bench.explorer().link(id) {
            Link::Online(server) => {
                format!("{} (database {})", server.version, server.database)
            }
            _ => "not connected".to_owned(),
        };
        let _ = write!(
            note,
            "\nThe editor is on the connection \"{}\": {product}.\n",
            bench.profile_name(id)
        );
        let schema = bench.schema_for_ai(id);
        if !schema.text.is_empty() {
            note.push_str("\nSchema, as loaded in the tree:\n");
            note.push_str(&schema.text);
        }
    }
    let text = crate::lang::redact_secrets(language, tab.sql);
    let _ = write!(
        note,
        "\nThe editor \"{}\" holds:\n```\n{text}\n```\n",
        tab.name
    );
    if !tab.selection.is_empty()
        && let Some(selected) = tab.sql.get(tab.selection.clone())
    {
        let selected = crate::lang::redact_secrets(language, selected);
        let _ = write!(note, "\nSelected in it:\n```\n{selected}\n```\n");
    }
    Some(note)
}

impl AgentPanel {
    /// Whether the agent takes messages.
    pub fn ready(&self) -> bool {
        self.conn
            .as_ref()
            .is_some_and(|conn| matches!(conn.phase, Phase::Ready(_)))
    }

    /// Whether the agent is on a message.
    pub fn working(&self) -> bool {
        self.conn.as_ref().is_some_and(|conn| conn.prompt.is_some())
    }

    pub const fn running(&self) -> bool {
        self.conn.is_some()
    }

    /// Starts the agent in `cwd`, ending the one running. `wake` is called
    /// from other threads when there is something to [`Self::poll`].
    pub fn start(
        &mut self,
        command: &str,
        cwd: &Path,
        wake: impl Fn() + Clone + Send + Sync + 'static,
    ) {
        self.conn = None;
        if let Err(error) = std::fs::create_dir_all(cwd) {
            self.notice(
                format!("The scripts folder could not be made: {error}"),
                true,
            );
            return;
        }
        if self.mcp.is_none() {
            match crate::mcp::Server::start(wake.clone()) {
                Ok(server) => self.mcp = Some(server),
                Err(error) => self.notice(
                    format!("Violet's tools could not start, so the agent will not see the schema: {error}"),
                    true,
                ),
            }
        }
        match Agent::spawn(command, cwd, wake) {
            Ok(agent) => {
                let id = agent.request("initialize", agent::initialize_params());
                self.conn = Some(Conn {
                    agent,
                    phase: Phase::Starting(id),
                    prompt: None,
                    tools: false,
                });
            }
            Err(error) => self.notice(format!("`{command}` could not start: {error}"), true),
        }
    }

    pub fn stop(&mut self) {
        if self.conn.take().is_some() {
            self.notice("The agent was stopped.", false);
        }
    }

    /// The tool calls to answer: those that waited, and the new ones.
    pub fn take_calls(&mut self) -> Vec<Pending> {
        let mut calls = std::mem::take(&mut self.pending);
        if let Some(server) = &self.mcp {
            calls.extend(server.calls.try_iter().map(Pending::new));
        }
        calls
    }

    /// Takes in what the agent sent since the last time.
    pub fn poll(&mut self, cwd: &Path) {
        loop {
            let Some(conn) = &self.conn else { return };
            let Ok(message) = conn.agent.incoming.try_recv() else {
                return;
            };
            match message {
                Incoming::Response { id, result } => self.response(id, result, cwd),
                Incoming::Notification { method, params } => {
                    if method == "session/update"
                        && let Some(update) = params.get("update")
                    {
                        self.update(update);
                    }
                }
                Incoming::Request { id, method, params } => {
                    self.request(id, &method, &params);
                }
                Incoming::Exited(tail) => {
                    self.conn = None;
                    let mut text = "The agent stopped.".to_owned();
                    if !tail.trim().is_empty() {
                        text.push_str("\n\n");
                        text.push_str(tail.trim());
                    }
                    self.notice(text, true);
                }
            }
        }
    }

    fn response(&mut self, id: u64, result: Result<Value, RpcError>, cwd: &Path) {
        let Some(conn) = &mut self.conn else {
            return;
        };
        match (&conn.phase, result) {
            (Phase::Starting(start), Ok(answer)) if *start == id => {
                let version = answer.get("protocolVersion").and_then(Value::as_u64);
                if version != Some(agent::PROTOCOL_VERSION) {
                    self.conn = None;
                    self.notice(
                        format!("The agent speaks ACP version {version:?}, not 1."),
                        true,
                    );
                    return;
                }
                // Violet's tools go over HTTP, which the agent says it takes.
                let http = answer
                    .pointer("/agentCapabilities/mcpCapabilities/http")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let servers = match (&self.mcp, http) {
                    (Some(server), true) => json!([{
                        "type": "http",
                        "name": "violet",
                        "url": server.url,
                        "headers": [{"name": "Authorization", "value": format!("Bearer {}", server.token)}]
                    }]),
                    _ => json!([]),
                };
                let tools = servers
                    .as_array()
                    .is_some_and(|servers| !servers.is_empty());
                let Some(conn) = &mut self.conn else {
                    return;
                };
                conn.tools = tools;
                let id = conn.agent.request(
                    "session/new",
                    json!({
                        "cwd": cwd.to_string_lossy(),
                        "mcpServers": servers,
                        "_meta": session_meta()
                    }),
                );
                conn.phase = Phase::Opening(id);
            }
            (Phase::Opening(open), Ok(answer)) if *open == id => {
                match answer.get("sessionId").and_then(Value::as_str) {
                    Some(session) => conn.phase = Phase::Ready(session.to_owned()),
                    None => {
                        self.conn = None;
                        self.notice("The agent opened no session.", true);
                    }
                }
            }
            (Phase::Starting(asked) | Phase::Opening(asked), Err(error)) if *asked == id => {
                self.conn = None;
                let text = if error.code == agent::AUTH_REQUIRED {
                    "The agent needs you to log in. For Claude Code, run `claude` in a \
                     terminal and log in with /login, then restart the agent here."
                        .to_owned()
                } else {
                    format!("The agent could not start: {error}")
                };
                self.notice(text, true);
            }
            (_, result) if conn.prompt == Some(id) => {
                conn.prompt = None;
                let stop = match result {
                    Ok(answer) => answer
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("end_turn")
                        .to_owned(),
                    Err(error) => {
                        self.notice(error.to_string(), true);
                        return;
                    }
                };
                let note = match stop.as_str() {
                    "max_tokens" | "max_turn_requests" => Some("The agent stopped at its limit."),
                    "refusal" => Some("The agent declined to go on."),
                    "cancelled" => Some("Stopped."),
                    _ => None,
                };
                if let Some(note) = note {
                    self.notice(note, false);
                }
            }
            _ => {}
        }
    }

    /// Answers what the agent asks of the client: no permission is
    /// given and no file is read or written.
    fn request(&mut self, id: Value, method: &str, params: &Value) {
        let answer = match method {
            "session/request_permission" if asks_for_violet_tool(params) => {
                Ok(allowance(params).unwrap_or_else(|| refusal(params)))
            }
            "session/request_permission" => {
                let title = params
                    .pointer("/toolCall/title")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| {
                        let call = params.pointer("/toolCall/toolCallId")?.as_str()?;
                        self.entries.iter().find_map(|entry| match entry {
                            Entry::Tool(tool) if tool.id == call => Some(tool.title.clone()),
                            _ => None,
                        })
                    })
                    .unwrap_or_else(|| "a tool".to_owned());
                self.notice(
                    format!("Refused: {title}. Here the agent only writes queries."),
                    false,
                );
                Ok(refusal(params))
            }
            _ => Err(RpcError {
                code: -32601,
                message: format!("Violet does not answer {method}: the agent only writes queries"),
            }),
        };
        if let Some(conn) = &self.conn {
            conn.agent.respond(&id, answer);
        }
    }

    /// Sends `text`, with what the interface says of the editor.
    pub fn send(&mut self, text: &str, context: Option<String>) -> bool {
        let text = text.trim();
        let Some(conn) = &mut self.conn else {
            return false;
        };
        let Phase::Ready(session) = &conn.phase else {
            return false;
        };
        if text.is_empty() || conn.prompt.is_some() {
            return false;
        }
        let mut prompt = vec![json!({"type": "text", "text": text})];
        if let Some(context) = context {
            prompt.push(json!({"type": "text", "text": context}));
        }
        conn.prompt = Some(conn.agent.request(
            "session/prompt",
            json!({"sessionId": session, "prompt": prompt}),
        ));
        self.entries.push(Entry::User(text.to_owned()));
        true
    }

    /// Stops the agent's turn.
    pub fn cancel(&mut self) {
        let Some(conn) = &mut self.conn else {
            return;
        };
        let Phase::Ready(session) = &conn.phase else {
            return;
        };
        conn.agent
            .notify("session/cancel", json!({"sessionId": session}));
    }
}

/// The command `setting` stands for: empty is Claude Code.
pub fn command_or_default(setting: &str) -> &str {
    let command = setting.trim();
    if command.is_empty() {
        agent::DEFAULT_COMMAND
    } else {
        command
    }
}

/// The answer that refuses a permission request: its reject option, or a
/// cancel when it offers none.
fn refusal(params: &Value) -> Value {
    let options = params.get("options").and_then(Value::as_array);
    let reject = ["reject_once", "reject_always"].iter().find_map(|kind| {
        options?
            .iter()
            .find(|option| option.get("kind").and_then(Value::as_str) == Some(kind))?
            .get("optionId")
            .cloned()
    });
    match reject {
        Some(option) => json!({"outcome": {"outcome": "selected", "optionId": option}}),
        None => json!({"outcome": {"outcome": "cancelled"}}),
    }
}

/// Whether a code block marked `language` holds SQL to put in an editor.
pub fn is_sql(language: &str) -> bool {
    matches!(language, "" | "sql" | "SQL" | "psql" | "mysql" | "sqlite")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_are_refused() {
        let asked = json!({"options": [
            {"optionId": "yes", "kind": "allow_once"},
            {"optionId": "never", "kind": "reject_always"},
            {"optionId": "no", "kind": "reject_once"}
        ]});
        assert_eq!(refusal(&asked)["outcome"]["optionId"], "no");
        let only_allow = json!({"options": [{"optionId": "yes", "kind": "allow_once"}]});
        assert_eq!(refusal(&only_allow)["outcome"]["outcome"], "cancelled");
        // Violet's own tools are allowed; a name that only looks like one
        // is not.
        let ours = json!({
            "toolCall": {"title": "describe", "_meta": {"claudeCode": {"toolName": "mcp__violet__describe_schema"}}},
            "options": asked["options"]
        });
        assert!(asks_for_violet_tool(&ours));
        assert_eq!(
            allowance(&ours).expect("allowed")["outcome"]["optionId"],
            "yes"
        );
        let theirs = json!({"toolCall": {"title": "mcp__violet__run_query"}});
        assert!(!asks_for_violet_tool(&theirs));
        assert!(!asks_for_violet_tool(
            &json!({"toolCall": {"title": "Bash"}})
        ));
        // A title naming a Violet tool is not its name.
        assert!(!asks_for_violet_tool(
            &json!({"toolCall": {"title": "mcp__violet__describe_schema"}})
        ));
        let meta = session_meta();
        assert_eq!(meta["claudeCode"]["options"]["tools"], json!([]));
        assert_eq!(meta["claudeCode"]["options"]["settingSources"], json!([]));
        assert_eq!(
            meta["claudeCode"]["options"]["allowedTools"][0],
            "mcp__violet__list_connections"
        );
    }

    #[test]
    fn updates_build_the_conversation() {
        let mut panel = AgentPanel::default();
        for chunk in ["Hel", "lo"] {
            panel.update(&json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": chunk}
            }));
        }
        panel.update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "t1",
            "title": "Write totals.sql",
            "status": "pending"
        }));
        panel.update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "t1",
            "status": "completed",
            "content": [{"type": "diff", "path": "/s/totals.sql", "oldText": null, "newText": "a\nb"}]
        }));
        assert_eq!(panel.entries.len(), 2);
        assert!(matches!(&panel.entries[0], Entry::Agent { text, .. } if text == "Hello"));
        let Entry::Tool(tool) = &panel.entries[1] else {
            panic!("a tool call");
        };
        assert_eq!(
            (
                tool.title.as_str(),
                tool.status.as_str(),
                tool.diffs.clone()
            ),
            (
                "Write totals.sql",
                "completed",
                vec![("/s/totals.sql".into(), 2)]
            )
        );
    }
}
