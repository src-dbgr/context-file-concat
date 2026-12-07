//! `cfc-mcp`, the MCP server of the Context File Concatenator.
//!
//! It lets an AI agent use `cfc` through the Model Context Protocol, over standard
//! input and output: plan a document, generate it, count tokens. Like `cfc` it is a
//! front end of `cfc-core` and holds none of its logic; it answers in the words of
//! `cfc` (the JSON and the kinds of failure of the library `cfc_interface`). It is
//! described in docs/mcp.md.
//!
//! The modules, from the outside in: this file starts the server on its
//! [`connection`], [`server`] holds the tools, [`params`] their arguments, [`roots`]
//! decides which paths a tool may name, [`schema`] is what a client lists of both, [`run`] awaits the work of the core until
//! it is done or cancelled, [`progress`] and [`reply`] are what a client is told
//! while a tool runs and when it has ended.
//!
//! Standard output belongs to the protocol. Whatever else the server has to say
//! goes to standard error.

mod connection;
mod params;
mod progress;
mod reply;
mod roots;
mod run;
mod schema;
mod server;

use cfc_interface::size::parse_size;
use clap::Parser;
use rmcp::ServiceExt;
use roots::AllowedRoots;
use server::Server;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

/// The command line of `cfc-mcp`.
#[derive(Debug, Parser)]
#[command(
    name = "cfc-mcp",
    version,
    about = "MCP server of the Context File Concatenator: lets an AI agent plan and generate \
        the document of a project and count tokens",
    long_about = "MCP server of the Context File Concatenator.\n\n\
        Speaks the Model Context Protocol on standard input and output; it is started by an MCP \
        client (Claude Code, Claude Desktop, an IDE), not by hand. Its tools `plan`, `concat` \
        and `count_tokens` only read, and only below the directories named with --root. With \
        --git the server may run git, read-only, in the project of a call, to tell which \
        files have changed (the argument `changed`); without it, it starts no process.",
    after_help = "The tools and the configuration of the clients are described in docs/mcp.md."
)]
struct Args {
    /// A directory the tools may read; may be given several times. A relative path
    /// in a tool call is relative to the first one [default: the working directory]
    #[arg(long = "root", value_name = "DIR")]
    roots: Vec<PathBuf>,

    /// The most a tool returns as a document, and as the list of a plan (bytes, or
    /// with K, M, G as powers of 1024)
    #[arg(long, value_name = "SIZE", value_parser = parse_size, default_value = "4M")]
    max_output: u64,

    /// Let the tools run git, read-only, to tell which files have changed (the
    /// argument `changed`). Without it the server starts no process at all and
    /// refuses that argument. See docs/mcp.md before you switch it on for
    /// directories whose repositories you have not made yourself
    #[arg(long)]
    git: bool,
}

/// How long the server waits, once its client is gone, for work that was cancelled
/// to notice.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

fn main() -> ExitCode {
    // An invalid command line ends here, with the usage on standard error.
    let args = Args::parse();
    match serve(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("cfc-mcp: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Serves the client on standard input and output until it goes away.
fn serve(args: &Args) -> Result<(), String> {
    let roots = AllowedRoots::new(&args.roots)?;
    // The work of the core runs on the blocking pool and on threads of its own;
    // the runtime only moves messages.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| format!("the runtime could not be started: {error}"))?;
    let served = runtime.block_on(async {
        let (transport, closed) = connection::stdio();
        let running = Server::new(roots, args.max_output, args.git, closed)
            .serve(transport)
            .await
            .map_err(|error| format!("the connection could not be set up: {error}"))?;
        running
            .waiting()
            .await
            .map(|_| ())
            .map_err(|error| format!("the server ended unexpectedly: {error}"))
    });
    // Tool calls that were still running have been cancelled with the connection.
    runtime.shutdown_timeout(SHUTDOWN_GRACE);
    served
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_definition_is_consistent() {
        Args::command().debug_assert();
    }

    #[test]
    fn the_roots_and_the_limit_are_read() {
        let args = Args::try_parse_from(["cfc-mcp"]).unwrap();
        assert!(args.roots.is_empty());
        assert_eq!(args.max_output, 4 << 20);
        assert!(!args.git);
        assert!(Args::try_parse_from(["cfc-mcp", "--git"]).unwrap().git);

        let args = Args::try_parse_from([
            "cfc-mcp",
            "--root",
            "a",
            "--root",
            "b",
            "--max-output",
            "64K",
        ])
        .unwrap();
        assert_eq!(args.roots, [PathBuf::from("a"), PathBuf::from("b")]);
        assert_eq!(args.max_output, 64 << 10);

        assert!(Args::try_parse_from(["cfc-mcp", "--max-output", "much"]).is_err());
        assert!(Args::try_parse_from(["cfc-mcp", "project"]).is_err());
    }
}
