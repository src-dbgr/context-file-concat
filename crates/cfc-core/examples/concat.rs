//! The core as a command line tool, without a user interface and without an async
//! runtime: scans a project the way git sees it and writes its text files, below a
//! directory tree, as one document.
//!
//! ```text
//! cargo run --release -p cfc-core --example concat -- <project> [<output file>] [options]
//!
//!   --format <plain|markdown|xml>   the layout of the document (default: plain)
//!   --ignore <pattern>              ignore pattern in gitignore syntax (repeatable)
//!   --no-ignore-files               do not respect .gitignore and .ignore files
//!   --include <pattern>             only files the pattern matches (repeatable)
//!   --file <path>                   only this file, relative to the project (repeatable)
//!   --ext <extension>               only files with this extension (repeatable)
//!   --name <text>                   only files whose name contains the text
//!   --grep <text>                   only files whose content contains the text
//!   --no-tree                       no directory tree
//!   --absolute                      full paths instead of paths from the project
//!   --no-header                     no header
//!   --timestamp <text>              the time the header names (default: now, UTC)
//!   --max-output <bytes>            give up if the document would be larger
//!   --stream                        write the document while it is generated
//!   --tokens                        count the tokens of the document (cl100k_base)
//! ```
//!
//! Without an output file (or with `-`) the document goes to standard output. The
//! summary goes to standard error.

use cfc_core::{token_counter, CancellationToken, Concat, Format, Header};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "usage: concat <project> [<output file>] [--format plain|markdown|xml] \
[--ignore <pattern>]... [--no-ignore-files] [--include <pattern>]... [--file <path>]... \
[--ext <extension>]... [--name <text>] [--grep <text>] [--no-tree] \
[--absolute] [--no-header | --timestamp <text>] [--max-output <bytes>] [--stream] [--tokens]";

/// What the command line asks for.
struct Arguments {
    project: PathBuf,
    /// `None`: standard output.
    output: Option<PathBuf>,
    format: Format,
    ignore: Vec<String>,
    ignore_files: bool,
    include: Vec<String>,
    /// `None`: no file was named, so all of them are candidates.
    files: Option<Vec<String>>,
    extensions: Vec<String>,
    name: String,
    grep: String,
    tree: bool,
    relative_paths: bool,
    header: Header,
    max_output_size: u64,
    stream: bool,
    count_tokens: bool,
}

impl Arguments {
    fn parse(mut args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut positional = Vec::new();
        let mut parsed = Self {
            project: PathBuf::new(),
            output: None,
            format: Format::default(),
            ignore: Vec::new(),
            ignore_files: true,
            include: Vec::new(),
            files: None,
            extensions: Vec::new(),
            name: String::new(),
            grep: String::new(),
            tree: true,
            relative_paths: true,
            header: Header::default(),
            max_output_size: u64::MAX,
            stream: false,
            count_tokens: false,
        };
        while let Some(arg) = args.next() {
            let mut value = || args.next().ok_or(format!("{arg} needs a value"));
            match arg.as_str() {
                "--format" => parsed.format = value()?.parse().map_err(|e| format!("{e}"))?,
                "--ignore" => parsed.ignore.push(value()?),
                "--no-ignore-files" => parsed.ignore_files = false,
                "--include" => parsed.include.push(value()?),
                "--file" => parsed.files.get_or_insert_with(Vec::new).push(value()?),
                "--ext" => parsed.extensions.push(value()?),
                "--name" => parsed.name = value()?,
                "--grep" => parsed.grep = value()?,
                "--no-tree" => parsed.tree = false,
                "--absolute" => parsed.relative_paths = false,
                "--no-header" => parsed.header = Header::None,
                "--timestamp" => parsed.header = Header::Timestamp(value()?),
                "--max-output" => {
                    parsed.max_output_size = value()?.parse().map_err(|e| format!("{arg}: {e}"))?;
                }
                "--stream" => parsed.stream = true,
                "--tokens" => parsed.count_tokens = true,
                "-" => positional.push(arg),
                option if option.starts_with('-') => {
                    return Err(format!("unknown option {option}"))
                }
                _ => positional.push(arg),
            }
        }
        let mut positional = positional.into_iter();
        parsed.project = positional.next().ok_or("no project given")?.into();
        parsed.output = positional.next().filter(|path| path != "-").map(Into::into);
        if positional.next().is_some() {
            return Err("too many arguments".to_string());
        }
        if parsed.stream && parsed.count_tokens {
            return Err("--tokens needs the document in memory: leave out --stream".to_string());
        }
        Ok(parsed)
    }
}

fn main() -> ExitCode {
    let arguments = match Arguments::parse(std::env::args().skip(1)) {
        Ok(arguments) => arguments,
        Err(problem) => {
            eprintln!("{problem}\n{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    match run(arguments) {
        Ok(summary) => {
            eprintln!("{summary}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: Arguments) -> Result<String, Box<dyn std::error::Error>> {
    // Nothing cancels here; an application keeps a clone and cancels from elsewhere.
    let cancel = CancellationToken::new();
    let open_output = |output: &Option<PathBuf>| -> io::Result<Box<dyn Write>> {
        Ok(match output {
            Some(path) => Box::new(File::create(path)?),
            None => Box::new(io::stdout().lock()),
        })
    };

    let started = Instant::now();
    // Scan and select: which files, and how large the document will be.
    let mut concat = Concat::new(&arguments.project)
        .ignore(arguments.ignore)
        .ignore_files(arguments.ignore_files)
        .include(arguments.include)
        .extensions(arguments.extensions);
    if let Some(files) = arguments.files {
        concat = concat.only_files(files);
    }
    let plan = concat
        .name_contains(arguments.name)
        .content_contains(arguments.grep)
        .tree(arguments.tree)
        .relative_paths(arguments.relative_paths)
        .format(arguments.format)
        .header(arguments.header)
        .max_output_size(arguments.max_output_size)
        .cancel_with(cancel.clone())
        .plan()?;
    let scanned = started.elapsed();

    // Generate: into memory, or straight into the output.
    let (report, document) = if arguments.stream {
        let mut output = BufWriter::new(open_output(&arguments.output)?);
        let report = plan.write_to(&mut output)?;
        (report, None)
    } else {
        let output = plan.run()?;
        (output.report, Some(output.document))
    };
    let generated = started.elapsed();
    if let Some(document) = &document {
        let mut output = open_output(&arguments.output)?;
        output.write_all(document.as_bytes())?;
        output.flush()?;
    }

    let mut summary = format!(
        "files={} skipped={} bytes={} scan_ms={} generation_ms={}",
        report.embedded().count(),
        report.skipped().count(),
        report.bytes,
        scanned.as_millis(),
        (generated - scanned).as_millis(),
    );
    if let (true, Some(document)) = (arguments.count_tokens, &document) {
        let counting = Instant::now();
        let tokens = token_counter::count_tokens(document, &cancel)
            .ok_or("the token count was cancelled")?;
        summary += &format!(
            " tokens={tokens} count_ms={}",
            counting.elapsed().as_millis()
        );
    }
    Ok(summary)
}
