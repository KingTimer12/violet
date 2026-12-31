//! What Violet knows about statements and catalogs without asking a
//! database or drawing anything: text and catalog data go in, and what to
//! show comes out. The interface is built on it, and it on `violet-core`
//! alone.
//!
//! - Statements: [`sql`] reads them, [`dialect`] and [`lang`] tell databases
//!   and languages apart, [`mongo`] covers MongoDB's shell.
//! - The editor: [`completion`], [`diagnostics`], [`hints`], [`format`].
//! - Answers: [`plan`] and [`compare`] read `EXPLAIN`, [`health`] and
//!   [`stats`] what servers say of themselves, [`geometry`] a cell's shape,
//!   [`export`] writes rows to files.
//! - [`diagram`] lays out a schema's tables and keys.

// Only for its features: see Cargo.toml.
use flate2 as _;

pub mod compare;
pub mod completion;
pub mod diagnostics;
pub mod diagram;
pub mod dialect;
pub mod export;
pub mod format;
pub mod geometry;
pub mod health;
pub mod hints;
pub mod lang;
pub mod mongo;
pub mod plan;
pub mod sql;
pub mod stats;
