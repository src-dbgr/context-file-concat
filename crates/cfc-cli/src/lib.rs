//! The machine interface of `cfc` as a library: the types of its JSON and the
//! mapping of the core's errors to kinds and exit codes.
//!
//! The binary `cfc` (`src/main.rs`) is the user of this library; it is a library so
//! that another front end of the same core (an MCP server, a plugin host) answers
//! in the same words: one definition of the schema ([`json`], with its
//! `schema_version`), one of the kinds of failure and their exit codes
//! ([`error`]). The interface is described in `docs/cli.md`.
//!
//! Nothing here reads arguments, runs a command or writes to a stream.

#![warn(missing_docs)]

pub mod error;
pub mod json;
