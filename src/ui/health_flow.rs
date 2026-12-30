//! The server health panel: figures and tables each database keeps about
//! itself (sessions and locks, slow statements, caches, clients), read on
//! demand and optionally every few seconds, with cancel and terminate for
//! the sessions that can be stopped.

use violet_core::ResultSet;

use crate::health::{self, Server, Table};

/// An end of a session waiting for the user's word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    pub id: String,
    pub whole: bool,
}

/// What a request of the panel asked.
pub enum Asked {
    /// A section, and whether its fallback is what ran.
    Section(&'static str, bool),
    /// An end of a session.
    Stop(String),
}

/// How `section`'s answer reads as a table.
pub fn section_table(server: Server, section: &str, sets: &[ResultSet]) -> Table {
    match (server, section) {
        (Server::Redis, "commands") => health::redis_commands(sets),
        (Server::Redis, "slowlog") => health::redis_slowlog(sets),
        (Server::Redis, "clients") => health::redis_clients(sets),
        (Server::Redis, "latency") => health::redis_latency(sets),
        (Server::Mongo, "operations") => health::mongo_operations(sets),
        (Server::Mongo, "profiler") => health::mongo_profile(sets),
        _ => sets.first().map(health::table).unwrap_or_default(),
    }
}
