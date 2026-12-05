//! The core without a user interface: scans a project the way git sees it, embeds
//! every text file below a directory tree, writes the document and counts its tokens.
//! Everything blocks; there is no async runtime in this program.
//!
//! ```text
//! cargo run --release -p cfc-core --example concat -- <project> <output file> [--tokens]
//! ```

use cfc_core::{
    select_files, token_counter, CancellationToken, DirectoryScanner, FileHandler, Format,
    GenerationRequest, ScanRequest, DEFAULT_MAX_FILE_SIZE,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(project), Some(output)) = (args.first(), args.get(1)) else {
        eprintln!("usage: concat <project> <output file> [--tokens]");
        return ExitCode::FAILURE;
    };
    let count_tokens = args.iter().any(|arg| arg == "--tokens");
    match run(project.into(), output.into(), count_tokens) {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(
    project: PathBuf,
    output: PathBuf,
    count_tokens: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let root = project.canonicalize()?;
    let max_file_size = DEFAULT_MAX_FILE_SIZE;
    // Nothing cancels here; an application keeps a clone and cancels from elsewhere.
    let cancel = CancellationToken::new();

    let started = Instant::now();
    let scanner = DirectoryScanner::new(HashSet::new()).with_max_file_size(max_file_size);
    let items = scanner
        .scan(&ScanRequest::project(&root, None), &cancel, |_| {})?
        .items;
    let scanned = started.elapsed();

    // Every text file, in the order of a document.
    let selected = select_files(&items, |item| !item.is_binary);
    let expected_output_size = FileHandler::estimate_output_size(
        items
            .iter()
            .filter(|item| !item.is_directory && !item.is_binary),
        Some(&items),
        max_file_size,
        Format::Plain,
    );

    let files = selected.len();
    let request = GenerationRequest::new(root, selected)
        .with_tree(items, HashSet::new())
        .with_max_file_size(max_file_size)
        .with_expected_output_size(expected_output_size);
    let document = FileHandler::generate(request, &cancel, |_| {})?;
    let generated = started.elapsed();
    std::fs::write(&output, &document)?;

    let mut summary = format!(
        "files={} bytes={} scan_ms={} generation_ms={}",
        files,
        document.len(),
        scanned.as_millis(),
        (generated - scanned).as_millis(),
    );
    if count_tokens {
        let counting = Instant::now();
        let tokens = token_counter::count_tokens(&document, &cancel)
            .ok_or("the token count was cancelled")?;
        summary += &format!(
            " tokens={tokens} count_ms={}",
            counting.elapsed().as_millis()
        );
    }
    Ok(summary)
}
