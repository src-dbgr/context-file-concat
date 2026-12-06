//! What the front ends of the Context File Concatenator say in the same words.
//!
//! The core (`cfc-core`) has several front ends beside the desktop application: the
//! command line tool `cfc` (`crates/cfc-cli`), the MCP server `cfc-mcp`
//! (`crates/cfc-mcp`). Each of them reads what its caller asks in its own way, and
//! each of them answers through this library, so that there is one definition of
//! what is said:
//!
//! - [`options`]: the options of a run, and the one place where they become a run
//!   of the facade of the core.
//! - [`json`]: the objects of the JSON (a schema with a `schema_version`), and how
//!   a result of the core becomes one of them.
//! - [`error`]: a failure, and the kinds of failure a program tells apart.
//! - [`summary`]: the sentence that sums up a result for a reader of text.
//! - [`size`]: how a number of bytes is written by a person.
//!
//! The JSON is described in `docs/cli.md`.
//!
//! Nothing here knows a front end: nothing reads arguments, speaks a protocol,
//! runs a command or writes to a stream.

#![warn(missing_docs)]

pub mod error;
pub mod json;
pub mod options;
pub mod size;
pub mod summary;
