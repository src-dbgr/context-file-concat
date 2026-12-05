//! The core without a user interface: scans a project the way git sees it, embeds
//! every text file below a directory tree, writes the document and counts its tokens.
//! Everything blocks; there is no async runtime in this program.
//!
//! ```text
//! cargo run --release -p cfc-core --example concat -- <project> <output file> [--tokens]
//! ```

use cfc_core::{
    token_counter, DirectoryScanner, FileHandler, GenerationRequest, ScanRequest,
    DEFAULT_MAX_FILE_SIZE,
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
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
    // Nothing raises the flag here; an application shares it with whatever cancels.
    let cancel = AtomicBool::new(false);

    let started = Instant::now();
    let scanner = DirectoryScanner::new(HashSet::new()).with_max_file_size(max_file_size);
    let items = scanner
        .scan(&ScanRequest::project(&root, None), &cancel, |_| {})?
        .items;
    let scanned = started.elapsed();

    let is_selected = |item: &&cfc_core::FileItem| !item.is_directory && !item.is_binary;
    let selected: Vec<PathBuf> = items
        .iter()
        .filter(is_selected)
        .map(|item| item.path.clone())
        .collect();
    let expected_output_size = FileHandler::estimate_output_size(
        items.iter().filter(is_selected),
        Some(&items),
        max_file_size,
    );

    let files = selected.len();
    let document = FileHandler::generate(
        GenerationRequest {
            selected_files: selected,
            root_path: root,
            include_tree: true,
            items_for_tree: items,
            tree_ignore_patterns: HashSet::new(),
            use_relative_paths: true,
            max_file_size,
            max_output_size: u64::MAX,
            expected_output_size,
        },
        &cancel,
        &(),
    )?;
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
