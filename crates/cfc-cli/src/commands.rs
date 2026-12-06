//! The commands: arguments in, the facade of the core in the middle, output out.
//!
//! A command writes its result to standard output and what a person wants to know
//! about it to standard error; with `--json` the result is one JSON object and
//! standard error stays empty. What a command fails with is returned: `main` decides
//! how it is shown.

use crate::cli::{ConcatArgs, PlanArgs, TokensArgs};
use crate::error::{CliError, ErrorKind};
use crate::json::{
    file_entries, format_name, shown_path, ConcatCounts, ConcatOutput, PlanCounts, PlanOutput,
    Tokens, TokensOutput, SCHEMA_VERSION, TOKEN_ENCODING,
};
use crate::output::OutputFile;
use cfc_core::token_counter::{count_tokens, TokenCountingWriter};
use cfc_core::{CancellationToken, ConcatPlan, Report};
use serde::Serialize;
use std::fs::File;
use std::io::{self, BufWriter, Read, StdoutLock, Write};
use std::path::{Path, PathBuf};

/// The size of the buffers in front of a file or a pipe.
const BUFFER_SIZE: usize = 64 * 1024;

/// What every command is run with.
pub struct Context {
    /// Cancelled when the run is interrupted.
    pub cancel: CancellationToken,
    /// The result goes to standard output as JSON.
    pub json: bool,
    /// No summary on standard error.
    pub quiet: bool,
}

impl Context {
    /// Writes `line` to standard error, for a person: not with `--json`, where
    /// standard output says it all, and not with `--quiet`.
    pub fn tell(&self, line: impl FnOnce() -> String) {
        if !self.json && !self.quiet {
            eprintln!("{}", line());
        }
    }
}

/// `cfc concat`: generates the document.
pub fn concat(args: &ConcatArgs, context: &Context) -> Result<(), CliError> {
    if context.json && args.output_is_stdout_by_name() {
        return Err(CliError::usage(
            "with --json standard output carries the JSON: write the document to a file \
             (-o <FILE>) or ask for it in the JSON (--include-document)",
        ));
    }
    let plan = args.project.to_concat(&context.cancel).plan()?;

    let generated = if args.include_document {
        in_memory(plan, args.tokens, &context.cancel)?
    } else {
        let destination = match (args.output_file(), context.json) {
            (Some(path), _) => Destination::file(path)?,
            (None, false) => Destination::Stdout(io::stdout().lock()),
            // The JSON has standard output, and nobody asked for the document: the
            // run still reads every file, to report what became of each and how
            // large the document is.
            (None, true) => Destination::Nowhere,
        };
        streamed(plan, destination, args.tokens, &context.cancel)?
    };

    let Generated {
        report,
        tokens,
        document,
        output,
    } = generated;
    let counts = ConcatCounts {
        embedded: report.embedded().count(),
        skipped: report.skipped().count(),
    };
    if context.json {
        return write_json(&ConcatOutput {
            schema_version: SCHEMA_VERSION,
            command: "concat",
            root: shown_path(&report.root),
            format: format_name(report.format),
            output: output.as_deref().map(shown_path),
            bytes: report.bytes,
            tokens: tokens.map(Tokens::new),
            counts,
            files: file_entries(&report.files),
            document: document.as_deref(),
        });
    }
    context.tell(|| {
        let mut summary = format!(
            "cfc: {} files embedded, {} skipped, {} bytes",
            counts.embedded, counts.skipped, report.bytes
        );
        if let Some(tokens) = tokens {
            summary += &format!(", {tokens} tokens ({TOKEN_ENCODING})");
        }
        if let Some(output) = &output {
            summary += &format!(", written to {}", output.display());
        }
        summary
    });
    Ok(())
}

/// What a run of `concat` has produced.
struct Generated {
    report: Report,
    tokens: Option<usize>,
    /// The document, if it was asked for as a value.
    document: Option<String>,
    /// The file the document was written to.
    output: Option<PathBuf>,
}

/// Generates the document as a value, for the JSON to carry.
fn in_memory(
    plan: ConcatPlan<'_>,
    count: bool,
    cancel: &CancellationToken,
) -> Result<Generated, CliError> {
    let output = plan.run()?;
    let tokens = match count {
        true => Some(count_tokens(&output.document, cancel).ok_or_else(CliError::cancelled)?),
        false => None,
    };
    Ok(Generated {
        report: output.report,
        tokens,
        document: Some(output.document),
        output: None,
    })
}

/// Generates the document into `destination` while it is built, and counts its
/// tokens on the way if asked to: the document is never in memory as a whole.
fn streamed(
    plan: ConcatPlan<'_>,
    mut destination: Destination,
    count: bool,
    cancel: &CancellationToken,
) -> Result<Generated, CliError> {
    let mut writer = BufWriter::with_capacity(BUFFER_SIZE, &mut destination);
    let (report, tokens) = if count {
        let mut counting = TokenCountingWriter::new(&mut writer, cancel);
        let report = plan.write_to(&mut counting)?;
        let tokens = counting
            .finish()
            .map_err(|error| CliError::new(ErrorKind::Internal, error.to_string()))?
            .ok_or_else(CliError::cancelled)?;
        (report, Some(tokens))
    } else {
        (plan.write_to(&mut writer)?, None)
    };
    let flushed = writer.flush();
    drop(writer);
    flushed.map_err(|error| destination.write_error(&error))?;
    let output = destination.complete()?;
    Ok(Generated {
        report,
        tokens,
        document: None,
        output,
    })
}

/// Where a streamed document goes.
enum Destination {
    /// A file, which appears under its name once the document is complete.
    File {
        file: OutputFile,
        path: PathBuf,
    },
    Stdout(StdoutLock<'static>),
    Nowhere,
}

impl Destination {
    fn file(path: &Path) -> Result<Self, CliError> {
        // The path as a reader of the JSON can use it, wherever it runs.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        match OutputFile::create(&path) {
            Ok(file) => Ok(Self::File { file, path }),
            Err(error) => Err(CliError::writing(&path, &error)),
        }
    }

    /// The document is complete. Returns the file it is in now, if it is in one.
    fn complete(self) -> Result<Option<PathBuf>, CliError> {
        match self {
            Self::File { file, path } => match file.commit() {
                Ok(()) => Ok(Some(path)),
                Err(error) => Err(CliError::writing(&path, &error)),
            },
            Self::Stdout(_) | Self::Nowhere => Ok(None),
        }
    }

    fn write_error(&self, error: &io::Error) -> CliError {
        match self {
            Self::File { path, .. } => CliError::writing(path, error),
            Self::Stdout(_) | Self::Nowhere => CliError::writing_stdout(error),
        }
    }
}

impl Write for Destination {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self {
            Self::File { file, .. } => file.write(bytes),
            Self::Stdout(stdout) => stdout.write(bytes),
            Self::Nowhere => Ok(bytes.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::File { file, .. } => file.flush(),
            Self::Stdout(stdout) => stdout.flush(),
            Self::Nowhere => Ok(()),
        }
    }
}

/// `cfc plan`: what a run would do, without doing it.
pub fn plan(args: &PlanArgs, context: &Context) -> Result<(), CliError> {
    let plan = args.project.to_concat(&context.cancel).plan()?;
    let files = plan.expected_files()?;
    let counts = PlanCounts {
        selected: plan.files().len(),
        left_out: plan.left_out().len(),
    };
    let format = format_name(plan.request().format);
    if context.json {
        return write_json(&PlanOutput {
            schema_version: SCHEMA_VERSION,
            command: "plan",
            root: shown_path(plan.root()),
            format,
            estimated_bytes: plan.estimated_size(),
            counts,
            files: file_entries(&files),
        });
    }

    // The files of the document on standard output, one per line, for a pipe to
    // take; everything else is for the person in front of it.
    let mut stdout = BufWriter::new(io::stdout().lock());
    let listed = files
        .iter()
        .filter(|file| file.in_document)
        .try_for_each(|file| writeln!(stdout, "{}", file.display_path))
        .and_then(|()| stdout.flush());
    listed.map_err(|error| CliError::writing_stdout(&error))?;

    for file in files.iter().filter(|file| !file.in_document) {
        context.tell(|| {
            let reason = file
                .skipped
                .as_ref()
                .map_or("left out", |reason| reason.name());
            format!("cfc: left out ({reason}): {}", file.display_path)
        });
    }
    context.tell(|| {
        format!(
            "cfc: {} files selected, {} left out, about {} bytes ({format})",
            counts.selected,
            counts.left_out,
            plan.estimated_size()
        )
    });
    Ok(())
}

/// `cfc tokens`: counts the tokens of a file or of standard input, without holding
/// the text.
pub fn tokens(args: &TokensArgs, context: &Context) -> Result<(), CliError> {
    let input = args.input_file();
    let counted = match input {
        Some(path) => File::open(path)
            .map_err(CountError::Read)
            .and_then(|file| count_tokens_of(file, &context.cancel)),
        None => count_tokens_of(io::stdin().lock(), &context.cancel),
    };
    let counted = counted.map_err(|error| match (error, input) {
        (CountError::Cancelled, _) => CliError::cancelled(),
        (CountError::Read(error), Some(path)) => CliError::reading(path, &error),
        (CountError::Read(error), None) => CliError::new(
            ErrorKind::Io,
            format!("Cannot read standard input: {error}"),
        ),
        (CountError::NotUtf8, Some(path)) => CliError::new(
            ErrorKind::InvalidUtf8,
            format!(
                "{} is not valid UTF-8: its tokens cannot be counted",
                path.display()
            ),
        )
        .about(path),
        (CountError::NotUtf8, None) => CliError::new(
            ErrorKind::InvalidUtf8,
            "Standard input is not valid UTF-8: its tokens cannot be counted",
        ),
    })?;

    if context.json {
        return write_json(&TokensOutput {
            schema_version: SCHEMA_VERSION,
            command: "tokens",
            input: input.map(|path| shown_path(path)),
            bytes: counted.bytes,
            tokens: Tokens::new(counted.tokens),
        });
    }
    // The number alone, for `$(cfc tokens file)`.
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{}", counted.tokens).map_err(|error| CliError::writing_stdout(&error))?;
    Ok(())
}

/// A text that was counted.
#[derive(Debug)]
struct Counted {
    bytes: u64,
    tokens: usize,
}

/// Why a text could not be counted. The caller knows where the text comes from, and
/// words it.
#[derive(Debug)]
enum CountError {
    Read(io::Error),
    NotUtf8,
    Cancelled,
}

/// Counts the tokens of what `text` yields, as it comes.
fn count_tokens_of(mut text: impl Read, cancel: &CancellationToken) -> Result<Counted, CountError> {
    let mut counter = TokenCountingWriter::new(io::sink(), cancel);
    let mut buffer = vec![0; BUFFER_SIZE];
    let mut bytes = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(CountError::Cancelled);
        }
        let read = match text.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(CountError::Read(error)),
        };
        bytes += read as u64;
        // Nothing is written anywhere: the one thing this fails with is bytes that
        // are no text.
        counter
            .write_all(&buffer[..read])
            .map_err(|_| CountError::NotUtf8)?;
    }
    let tokens = counter
        .finish()
        .map_err(|_| CountError::NotUtf8)?
        .ok_or(CountError::Cancelled)?;
    Ok(Counted { bytes, tokens })
}

/// Writes `value` to standard output as one line of JSON.
pub fn write_json(value: &impl Serialize) -> Result<(), CliError> {
    let mut stdout = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut stdout, value)
        .map_err(io::Error::from)
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
        .map_err(|error| CliError::writing_stdout(&error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_counted_as_it_comes() {
        let cancel = CancellationToken::new();
        let counted = count_tokens_of(&b"hello world"[..], &cancel).unwrap();
        assert_eq!((counted.bytes, counted.tokens), (11, 2));
        // In more reads than one.
        let long = "one line of text\n".repeat(20_000);
        let counted = count_tokens_of(long.as_bytes(), &cancel).unwrap();
        assert_eq!(counted.bytes, long.len() as u64);
        assert_eq!(Some(counted.tokens), count_tokens(&long, &cancel));

        let not_text = count_tokens_of(&b"caf\xe9"[..], &cancel).unwrap_err();
        assert!(matches!(not_text, CountError::NotUtf8));
        let half = count_tokens_of(&b"caf\xc3"[..], &cancel).unwrap_err();
        assert!(matches!(half, CountError::NotUtf8));

        cancel.cancel();
        let cancelled = count_tokens_of(&b"hello"[..], &cancel).unwrap_err();
        assert!(matches!(cancelled, CountError::Cancelled));
    }

    #[test]
    fn a_read_that_fails_is_told_apart() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("unplugged"))
            }
        }
        let failed = count_tokens_of(Broken, &CancellationToken::new()).unwrap_err();
        assert!(matches!(failed, CountError::Read(error) if error.to_string() == "unplugged"));
    }
}
