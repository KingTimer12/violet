//! Asking a language model about queries: to write one from a
//! description, to explain the statement under the cursor, or to fix the
//! one that failed. The request goes with the connection's schema; what
//! comes back goes into the editor for review and never runs on its own.

use std::fmt::Write as _;
use std::ops::Range;

use violet_core::Language;
use violet_storage::KeyringApiKeys;

use crate::ai::{self, Provider, Task};

/// What Ask AI opens for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A query from a description.
    Write,
    /// The selection, else the statement under the cursor, explained.
    Explain,
    /// The statement whose run failed, corrected.
    Fix,
}

/// Said when there is no statement to explain.
pub const NO_STATEMENT: &str = "Put the cursor in a statement to explain";

/// Said when the statement stays here.
pub const SECRET: (&str, &str) = (
    "Not sent to the AI",
    "The statement sets a password or a secret.",
);

/// A run that failed, to fix.
pub struct Failure<'a> {
    pub error: &'a violet_core::DbError,
    /// The user's text as it ran, and its byte offset in the editor.
    pub original: String,
    pub offset: usize,
    /// Characters Violet sent before it.
    pub shift: usize,
}

/// What a request is about.
#[derive(Debug, PartialEq, Eq)]
pub struct Subject {
    pub task: Task,
    /// The statement the task is about, as sent.
    pub statement: Option<String>,
    /// Where a fix goes: the editor's range and the text it held.
    pub target: Option<(Range<usize>, String)>,
}

/// Why there is nothing to send.
#[derive(Debug, PartialEq, Eq)]
pub enum Unsent {
    NoFailure,
    NoStatement,
    /// The statement sets a password.
    Secret,
}

/// What `mode` asks about in an editor holding `sql`.
pub fn subject(
    mode: Mode,
    language: Language,
    sql: &str,
    selection: Range<usize>,
    failure: Option<Failure<'_>>,
) -> Result<Subject, Unsent> {
    let selection = selection.start.min(sql.len())..selection.end.min(sql.len());
    let subject = match mode {
        Mode::Write => {
            let selected = sql[selection].trim();
            Subject {
                task: Task::Write,
                statement: (!selected.is_empty())
                    .then(|| crate::lang::redact_secrets(language, selected)),
                target: None,
            }
        }
        Mode::Explain => {
            let range = if selection.is_empty() {
                crate::lang::statement_at(language, sql, selection.start)
            } else {
                Some(selection)
            };
            let statement = range
                .and_then(|range| sql.get(range))
                .map(str::trim)
                .filter(|statement| !statement.is_empty())
                .ok_or(Unsent::NoStatement)?;
            Subject {
                task: Task::Explain,
                statement: Some(statement.to_owned()),
                target: None,
            }
        }
        Mode::Fix => {
            let Failure {
                error,
                original,
                offset,
                shift,
            } = failure.ok_or(Unsent::NoFailure)?;
            let range = offset..offset + original.len();
            let target = (sql.get(range.clone()) == Some(original.as_str()))
                .then(|| (range, original.clone()));
            // The detail stays here: servers put row values in it, such as
            // `Key (email)=(a@b.c) already exists` or `Failing row
            // contains (…)`, and no row leaves without the user's say.
            let mut why = error.message.clone();
            if let Some(hint) = &error.hint {
                let _ = write!(why, "\nHint: {hint}");
            }
            if let Some(code) = &error.code {
                let _ = write!(why, "\nCode: {code}");
            }
            if let Some(position) = error.position {
                let at = (position as usize).saturating_sub(shift);
                let _ = write!(why, "\nAt character {at} of the statement.");
            }
            Subject {
                task: Task::Fix(why),
                statement: Some(original.trim().to_owned()),
                target,
            }
        }
    };
    // Explaining or fixing sends the statement as it is: one that sets a
    // password stays here.
    if mode != Mode::Write
        && subject
            .statement
            .as_deref()
            .is_some_and(|statement| crate::lang::sets_secret(language, statement))
    {
        return Err(Unsent::Secret);
    }
    Ok(subject)
}

/// The text after an edit, and the byte range to select in it.
#[derive(Debug, PartialEq, Eq)]
pub struct Edited {
    pub text: String,
    pub selection: Range<usize>,
}

/// `sql` with the answer in it, selected: over the statement it fixes while
/// that is unchanged, else in place of the selection or on lines of its own
/// at the cursor.
pub fn place_answer(
    sql: &str,
    selection: Range<usize>,
    target: Option<&(Range<usize>, String)>,
    language: Language,
    answer: &str,
) -> Edited {
    let mut block = answer.trim().to_owned();
    if let Some((range, original)) = target
        && sql.get(range.clone()) == Some(original.as_str())
    {
        if language == Language::Sql {
            block = ai::keep_leading_comments(original, &block);
        }
        if original.trim_end().ends_with(';') && !block.ends_with(';') {
            block.push(';');
        }
        return Edited {
            text: format!("{}{block}{}", &sql[..range.start], &sql[range.end..]),
            selection: range.start..range.start + block.len(),
        };
    }
    let range = selection.start.min(sql.len())..selection.end.min(sql.len());
    if language == Language::Sql && !block.ends_with(';') {
        block.push(';');
    }
    let mut start = range.start;
    let mut text = sql[..range.start].to_owned();
    if range.is_empty() && !text.is_empty() && !text.ends_with('\n') {
        text.push_str("\n\n");
        start = text.len();
    }
    text.push_str(&block);
    let end = text.len();
    if range.is_empty() && !sql[range.end..].starts_with('\n') {
        text.push('\n');
    }
    text.push_str(&sql[range.end..]);
    Edited {
        text,
        selection: start..end,
    }
}

/// What a language is called to a model.
pub const fn language_name(language: Language) -> &'static str {
    match language {
        Language::Sql => "SQL",
        Language::Redis => "Redis commands",
        Language::Mongodb => "MongoDB queries",
    }
}

/// What the dialog shows about the schema it would send.
pub struct SchemaStatus {
    /// The connection's name; `None` without one.
    pub connection: Option<String>,
    pub online: bool,
    pub described: usize,
    pub relations: usize,
    pub loading: bool,
}

pub fn has_key(provider: Provider) -> bool {
    KeyringApiKeys
        .get(provider.key_name())
        .is_ok_and(|key| key.is_some_and(|key| !key.is_empty()))
}

pub const fn index(provider: Provider) -> usize {
    match provider {
        Provider::Anthropic => 0,
        Provider::OpenAi => 1,
    }
}

/// What goes to the provider, in a sentence.
pub fn sent_note(status: &SchemaStatus, task: &Task) -> String {
    let request = match task {
        Task::Write => "your request and the selected statement if any",
        Task::Explain => "the statement",
        Task::Fix(_) => "the statement and its error",
    };
    let Some(connection) = &status.connection else {
        return format!("No connection: only {request} is sent.");
    };
    if !status.online {
        return format!("{connection} is not connected: only {request} is sent.");
    }
    let schema = if status.loading {
        format!("reading the schema… {} relations so far", status.described)
    } else if status.described < status.relations {
        format!(
            "{} of {} relations described, the rest by name",
            status.described, status.relations
        )
    } else {
        format!("{} relations described", status.described)
    };
    format!(
        "Sends {request}, with the names and types of {connection}'s tables and columns \
         ({schema}); never rows. Nothing it writes runs on its own."
    )
}
