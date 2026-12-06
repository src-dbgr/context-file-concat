//! The facade of the core in a few lines: from a directory to a document, with a
//! report of what went into it.
//!
//! ```text
//! cargo run -p cfc-core --example concat -- <project>
//! ```
//!
//! This is an example of the library, not a tool: the command line tool with all of
//! the options is `cfc` (`crates/cfc-cli`, `cargo run -p cfc-cli -- --help`).

use cfc_core::token_counter::TokenCountingWriter;
use cfc_core::{CancellationToken, Concat, CoreError, Format, Header};
use std::io::{self, BufWriter, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let project = std::env::args().nth(1).ok_or("usage: concat <project>")?;
    // Keep a clone to cancel the run from elsewhere; nothing does here.
    let cancel = CancellationToken::new();

    // Scan and select: which files, and how large the document will be. No file has
    // been read yet.
    let plan = Concat::new(project)
        .ignore(["target/", "*.lock"]) // on top of the .gitignore files
        .format(Format::Markdown)
        .header(Header::None) // nothing in the document depends on the clock
        .cancel_with(cancel.clone())
        .plan()?;
    eprintln!(
        "{} files, about {} bytes",
        plan.files().len(),
        plan.estimated_size()
    );

    // Generate: streamed to standard output, and counted on the way, so the
    // document is never in memory as a whole.
    let mut output = TokenCountingWriter::new(BufWriter::new(io::stdout().lock()), &cancel);
    let report = plan.write_to(&mut output)?;
    output.flush()?;
    let tokens = output.finish()?.ok_or(CoreError::Cancelled)?;

    eprintln!(
        "{} files embedded, {} skipped, {} bytes, {tokens} tokens",
        report.embedded().count(),
        report.skipped().count(),
        report.bytes,
    );
    Ok(())
}
