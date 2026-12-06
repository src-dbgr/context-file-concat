//! The machine interface of `cfc` as a library: the types of its JSON, the mapping
//! of the core's errors to kinds and exit codes, and the options of a run.
//!
//! The binary `cfc` (`src/main.rs`) is one user of this library, the MCP server
//! `cfc-mcp` (`crates/cfc-mcp`) another; it is a library so that every front end of
//! the same core answers in the same words: one definition of the schema ([`json`],
//! with its `schema_version`, and how a result of the core becomes an object of
//! it), one of the kinds of failure and their exit codes ([`error`]), one of how
//! the options of a run become a run of the facade ([`options`]), one of the
//! sentence that sums up a result ([`summary`]) and one of how a size is written
//! ([`size`]). The interface is described in `docs/cli.md`.
//!
//! Nothing here reads arguments, runs a command or writes to a stream.

#![warn(missing_docs)]

pub mod error;
pub mod json;
pub mod options;
pub mod size;
pub mod summary;
