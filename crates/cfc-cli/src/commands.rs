//! The commands: arguments in, the facade of the core in the middle, output out.
//!
//! A command writes its result to standard output and nothing else; what it says
//! beside the result goes through [`Diagnostics`]. What a command fails with is
//! returned: `main` decides how it is shown.

use crate::cli::{command_names, ConcatArgs, PlanArgs, ProjectArgs, TokensArgs};
use crate::diagnostics::Diagnostics;
use crate::files_from;
use crate::output::OutputFile;
use crate::version::VersionOutput;
use cfc_core::token_counter::{count_tokens, TokenCountingWriter};
use cfc_core::{
    on_one_line, Boundary, CancellationToken, Concat, ConcatPlan, CoreError, Place, Report,
    SkipReason,
};
use cfc_interface::error::{ErrorKind, Failure};
use cfc_interface::json::{ConcatOutput, PlanOutput, TokensOutput, Warning};
use cfc_interface::summary;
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
    /// Standard error.
    pub diagnostics: Diagnostics,
}

/// The run of the facade `project` describes, with the list of `--files-from` read
/// and its progress reported.
fn run_of(project: &ProjectArgs, context: &Context) -> Result<Concat<'static>, Failure> {
    let listed_files = match &project.files_from {
        Some(_) => Some(files_from::read(
            project.files_from_file().map(PathBuf::as_path),
            project.null,
        )?),
        None => None,
    };
    let diagnostics = context.diagnostics;
    Ok(project
        .run_options(listed_files)?
        .to_concat(&context.cancel)
        .on_progress(move |progress| diagnostics.progress(progress)))
}

/// `cfc concat`: generates the document.
pub fn concat(args: &ConcatArgs, context: &Context) -> Result<(), Failure> {
    if context.json && args.output_is_stdout_by_name() {
        return Err(Failure::usage(
            "with --json standard output carries the JSON: write the document to a file \
             (-o <FILE>) or ask for it in the JSON (--include-document)",
        ));
    }
    // Where the document goes, before anything is scanned: a place that cannot be
    // written to fails the run at once, not after the scan of a large project.
    let destination = match (args.output_file(), args.include_document, context.json) {
        (_, true, _) => None,
        (Some(path), _, _) => {
            let project = &args.project;
            let kept_to = project.keep_to_project.then_some(project.root.as_path());
            Some(Destination::file(path, kept_to)?)
        }
        (None, _, false) => Some(Destination::Stdout(io::stdout().lock())),
        // The JSON has standard output, and nobody asked for the document: the run
        // still reads every file, to report what became of each and how large the
        // document is.
        (None, _, true) => Some(Destination::Nowhere),
    };

    let mut run = run_of(&args.project, context)?;
    // A document that is written into the project is no part of the project: not
    // the one of the run before (under the name of the file, or under the name of a
    // link that was given for it), and not what is being written beside it, by this
    // run or by another one.
    if let Some(Destination::File { file, path }) = &destination {
        run = run
            .exclude_files([file.target(), path.as_path()])
            .exclude_files(file.temporaries_beside());
    }
    let plan = run.plan()?;

    let warnings: Vec<Warning> = match &destination {
        // Said once, if a document of an earlier run was there to leave out; a
        // temporary file is nothing its caller would have expected in a document.
        Some(Destination::File { file, path })
            if plan
                .excluded()
                .iter()
                .any(|excluded| !file.is_temporary(excluded)) =>
        {
            vec![Warning::output_in_project(path)]
        }
        _ => Vec::new(),
    };
    // What the plan itself warns about is in the result of the run already (it is
    // in its report); it is said here as the other warnings are.
    for warning in Warning::of_plan(&plan).iter().chain(&warnings) {
        context.diagnostics.warn(warning);
    }

    // A run with a budget of tokens has counted the tokens of its document to
    // fit the files: there is nothing left to count.
    let count = args.tokens && plan.tokens().is_none();
    let generated = match destination {
        Some(destination) => streamed(plan, destination, count, &context.cancel)?,
        None => in_memory(plan, count, &context.cancel)?,
    };

    let Generated {
        report,
        tokens,
        document,
        output,
    } = generated;
    if context.json {
        return write_json(
            &ConcatOutput::new(&report, tokens)
                .written_to(output.as_deref())
                .with_warnings(warnings)
                .with_document(document.as_deref()),
        );
    }
    tell_what_did_not_fit(&report, context);
    context.diagnostics.tell(|| {
        let mut summary = summary::of_run(&report, tokens);
        if let Some(output) = &output {
            summary += &format!(", written to {}", output.display());
        }
        summary
    });
    Ok(())
}

/// The most files a run names one by one for not fitting its budget of tokens;
/// `cfc plan` and `--json` name all of them.
const NAMED_OVER_BUDGET: usize = 20;

/// Says which files a run with a budget of tokens has left out for not fitting
/// it: the first of them by name, the rest by their number.
fn tell_what_did_not_fit(report: &Report, context: &Context) {
    let over_budget = || {
        report
            .files
            .iter()
            .filter(|file| file.skipped == Some(SkipReason::OverBudget))
    };
    for file in over_budget().take(NAMED_OVER_BUDGET) {
        context.diagnostics.tell(|| {
            format!(
                "left out ({}): {}",
                SkipReason::OverBudget.name(),
                file.display_path
            )
        });
    }
    let unnamed = over_budget().count().saturating_sub(NAMED_OVER_BUDGET);
    if unnamed > 0 {
        context.diagnostics.tell(|| {
            format!(
                "left out ({}): {unnamed} more files (`cfc plan` with the same arguments \
                 names them all)",
                SkipReason::OverBudget.name()
            )
        });
    }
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
) -> Result<Generated, Failure> {
    let output = plan.run()?;
    let tokens = match count {
        true => Some(count_tokens(&output.document, cancel).ok_or_else(Failure::cancelled)?),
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
) -> Result<Generated, Failure> {
    let mut writer = BufWriter::with_capacity(BUFFER_SIZE, &mut destination);
    let written = if count {
        let mut counting = TokenCountingWriter::new(&mut writer, cancel);
        plan.write_to(&mut counting).map(|report| {
            let tokens = counting
                .finish()
                .map(|tokens| tokens.ok_or(CoreError::Cancelled));
            (report, Some(tokens))
        })
    } else {
        plan.write_to(&mut writer).map(|report| (report, None))
    };
    let flushed = writer.flush();
    drop(writer);

    // A failure of the writer is one of this destination, which knows what to
    // call it; every other failure is what the core says it is.
    let (report, tokens) = written.map_err(|error| match error {
        CoreError::Write { kind, message } => destination.write_failure(kind, message),
        other => other.into(),
    })?;
    let tokens = match tokens {
        // The count fails with nothing but a text that is none, which a document is
        // not: said as what it is, should it ever happen.
        Some(Err(error)) => return Err(Failure::new(counting_failure(&error), error.to_string())),
        Some(Ok(tokens)) => Some(tokens?),
        None => None,
    };
    flushed.map_err(|error| destination.write_failure(error.kind(), error))?;
    let output = destination.complete()?;
    Ok(Generated {
        report,
        tokens,
        document: None,
        output,
    })
}

/// The kind of failure a token count ends with: a text that is not UTF-8 is that,
/// anything else is a failure of the tool.
fn counting_failure(error: &io::Error) -> ErrorKind {
    match error.kind() {
        io::ErrorKind::InvalidData => ErrorKind::InvalidUtf8,
        _ => ErrorKind::Internal,
    }
}

/// Where a streamed document goes.
enum Destination {
    /// A file, which appears under its name once the document is complete.
    File {
        file: OutputFile,
        /// The path as it was given, absolute: what the caller is told.
        path: PathBuf,
    },
    Stdout(StdoutLock<'static>),
    Nowhere,
}

impl Destination {
    /// The file at `path`. `kept_to` is the project of a run that keeps to it:
    /// a file in it is written where [`target_in_project`] has found it to be,
    /// so that what was judged is what is written.
    fn file(path: &Path, kept_to: Option<&Path>) -> Result<Self, Failure> {
        // The path as a reader of the JSON can use it, wherever it runs.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let in_project = match kept_to {
            Some(root) => target_in_project(root, &path)?,
            None => None,
        };
        let created = match in_project {
            Some(target) => OutputFile::create_at(target),
            None => OutputFile::create(&path),
        };
        match created {
            Ok(file) => Ok(Self::File { file, path }),
            Err(error) => Err(Failure::writing(&path, error)),
        }
    }

    /// The document is complete. Returns the file it is in now, if it is in one.
    fn complete(self) -> Result<Option<PathBuf>, Failure> {
        match self {
            Self::File { file, path } => match file.commit() {
                Ok(()) => Ok(Some(path)),
                Err(error) => Err(Failure::writing(&path, error)),
            },
            Self::Stdout(_) | Self::Nowhere => Ok(None),
        }
    }

    /// A write to this destination has failed with an error of `kind`.
    fn write_failure(&self, kind: io::ErrorKind, reason: impl std::fmt::Display) -> Failure {
        match self {
            Self::File { path, .. } => Failure::writing(path, reason),
            Self::Stdout(_) | Self::Nowhere => Failure::writing_stdout(kind, reason),
        }
    }
}

/// The file a run that keeps to its project (`root`) writes for `path`, if
/// `path` leads into the project: the file as it was resolved, to be written
/// without being resolved again. `None` for a path that never enters the
/// project: that file is where its caller wants the document, and no concern of
/// this.
///
/// What a project holds is not trusted by such a run, and a link is followed
/// where a document is written as where a file is read: a project that holds
/// `context.txt -> ~/.profile` would have the document written over a file of
/// its choice. So a path that enters the project has to end there. One that
/// leaves it again (it is a link out of the project, or lies behind one) is
/// refused before anything is created, and so is one that is there and no file
/// (a FIFO, a device), which could hold its writer as it holds a reader.
///
/// Whether a path enters the project is not read off its spelling: a project is
/// spelled in many ways (through a link, in another case, from the working
/// directory with `..`). Each directory the path names on its way is asked of
/// the file system instead, and where one of them resolves to the project or
/// to a directory in it, the path has entered. Where it leads from there is
/// decided by the rule the run reads by ([`Boundary`]): step by step, the first
/// step out refuses it.
fn target_in_project(root: &Path, path: &Path) -> Result<Option<PathBuf>, Failure> {
    let mut project = Boundary::new();
    let Ok(resolved_root) = project.add(root).map(Path::to_path_buf) else {
        // No directory to keep to: the run says what is wrong with it.
        return Ok(None);
    };
    let path = without_steps_back(path);
    let enters = path.ancestors().skip(1).any(|directory| {
        directory
            .canonicalize()
            .is_ok_and(|resolved| resolved.starts_with(&resolved_root))
    });
    if !enters {
        return Ok(None);
    }
    let leads_out = || {
        Failure::new(
            ErrorKind::OutsideProject,
            format!(
                "The output file leads out of the project, and the run keeps to its project \
                 (--keep-to-project): {}",
                path.display()
            ),
        )
        .about(&path)
    };
    match project.locate(&path) {
        Place::Outside => Err(leads_out()),
        Place::Inside(file) => {
            let special =
                std::fs::metadata(&file).is_ok_and(|entry| !entry.is_file() && !entry.is_dir());
            match special {
                true => Err(Failure::new(
                    ErrorKind::NotAFile,
                    format!(
                        "The output file is neither a file nor a directory, and the run keeps \
                         to its project (--keep-to-project): {}",
                        path.display()
                    ),
                )
                .about(&path)),
                false => Ok(Some(file)),
            }
        }
        // Not there yet, or a link to a file that is not there yet: the file it
        // would be, which has to lie in a directory of the project.
        _ => {
            let target = crate::output::resolve_target(&path)
                .map_err(|error| Failure::writing(&path, error))?;
            let directory = target.parent().map(|directory| project.locate(directory));
            match (directory, target.file_name()) {
                (Some(Place::Inside(directory)), Some(name)) => Ok(Some(directory.join(name))),
                (Some(Place::Outside), _) => Err(leads_out()),
                _ => Err(Failure::writing(&path, "its directory cannot be resolved")),
            }
        }
    }
}

/// `path` without the steps back (`..`) that can be taken out of it without
/// asking where a link leads: `a/b/../c` is `a/c` if `a/b` is a directory, and
/// stays as it is if `a/b` is a link (where `..` is the directory above what
/// the link leads to) or not there. So a path that only passes through a
/// directory on the way to another one does not count as one into it.
fn without_steps_back(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut clean = PathBuf::new();
    for part in path.components() {
        let is_directory = || {
            clean
                .symlink_metadata()
                .is_ok_and(|entry| entry.file_type().is_dir())
        };
        match part {
            Component::CurDir => {}
            Component::ParentDir if clean.file_name().is_some() && is_directory() => {
                clean.pop();
            }
            other => clean.push(other),
        }
    }
    clean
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
pub fn plan(args: &PlanArgs, context: &Context) -> Result<(), Failure> {
    let plan = run_of(&args.project, context)?.plan()?;
    let files = plan.expected_files()?;
    if context.json {
        // With `--progress` the warnings are events as well, as those of a run.
        for warning in Warning::of_plan(&plan) {
            context.diagnostics.warn(&warning);
        }
        return write_json(&PlanOutput::new(&plan, &files));
    }

    // The files of the document on standard output, one per line, for a pipe to
    // take; everything else is for the person in front of it. A file is one line
    // also where its name holds a line end: the path is written as the tree of
    // the core writes a name (`--json` has the paths as they are). What goes to
    // standard error is kept on its line where it is written (`diagnostics`).
    let mut stdout = BufWriter::new(io::stdout().lock());
    let listed = files
        .iter()
        .filter(|file| file.in_document)
        .try_for_each(|file| writeln!(stdout, "{}", on_one_line(&file.display_path)))
        .and_then(|()| stdout.flush());
    listed.map_err(stdout_failure)?;

    for file in files.iter().filter(|file| !file.in_document) {
        context.diagnostics.tell(|| {
            let reason = file
                .skipped
                .as_ref()
                .map_or("left out", |reason| reason.name());
            format!("left out ({reason}): {}", file.display_path)
        });
    }
    for warning in Warning::of_plan(&plan) {
        context.diagnostics.warn(&warning);
    }
    context.diagnostics.tell(|| summary::of_plan(&plan));
    Ok(())
}

/// `cfc tokens`: counts the tokens of a file or of standard input, without holding
/// the text.
pub fn tokens(args: &TokensArgs, context: &Context) -> Result<(), Failure> {
    let input = args.input_file();
    let counted = match input {
        Some(path) => File::open(path)
            .map_err(CountError::Read)
            .and_then(|file| count_tokens_of(file, &context.cancel)),
        None => count_tokens_of(io::stdin().lock(), &context.cancel),
    };
    let counted = counted.map_err(|error| match (error, input) {
        (CountError::Cancelled, _) => Failure::cancelled(),
        (CountError::Read(error), Some(path)) => Failure::reading(path, &error),
        (CountError::Read(error), None) => Failure::new(
            ErrorKind::Io,
            format!("Cannot read standard input: {error}"),
        ),
        (CountError::NotUtf8, Some(path)) => Failure::new(
            ErrorKind::InvalidUtf8,
            format!(
                "{} is not valid UTF-8: its tokens cannot be counted",
                path.display()
            ),
        )
        .about(path),
        (CountError::NotUtf8, None) => Failure::new(
            ErrorKind::InvalidUtf8,
            "Standard input is not valid UTF-8: its tokens cannot be counted",
        ),
        (CountError::Failed(error), _) => Failure::new(ErrorKind::Internal, error.to_string()),
    })?;

    if context.json {
        return write_json(&TokensOutput::new(
            input.map(PathBuf::as_path),
            counted.bytes,
            counted.tokens,
        ));
    }
    // The number alone, for `$(cfc tokens file)`.
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{}", counted.tokens).map_err(stdout_failure)
}

/// `cfc version`: what this tool is, and with `--json` what it can do.
pub fn version(context: &Context) -> Result<(), Failure> {
    let version = env!("CARGO_PKG_VERSION");
    if context.json {
        return write_json(&VersionOutput::new(version, command_names()));
    }
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "cfc {version}").map_err(stdout_failure)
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
    /// The text could not be read.
    Read(io::Error),
    /// The text is not UTF-8.
    NotUtf8,
    Cancelled,
    /// The count itself failed, with something that is not about the text.
    Failed(io::Error),
}

impl CountError {
    /// What a failure of the counter is: bytes that are no text are that, and
    /// nothing else is expected of a counter that writes nowhere.
    fn of_the_counter(error: io::Error) -> Self {
        match counting_failure(&error) {
            ErrorKind::InvalidUtf8 => Self::NotUtf8,
            _ => Self::Failed(error),
        }
    }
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
        counter
            .write_all(&buffer[..read])
            .map_err(CountError::of_the_counter)?;
    }
    let tokens = counter
        .finish()
        .map_err(CountError::of_the_counter)?
        .ok_or(CountError::Cancelled)?;
    Ok(Counted { bytes, tokens })
}

/// Standard output did not take what a command wrote to it.
fn stdout_failure(error: io::Error) -> Failure {
    Failure::writing_stdout(error.kind(), error)
}

/// Writes `value` to standard output as one line of JSON.
pub fn write_json(value: &impl Serialize) -> Result<(), Failure> {
    let mut stdout = BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut stdout, value)
        .map_err(io::Error::from)
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
        .map_err(stdout_failure)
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

    /// A failure is named by the kind of the error behind it, not by its text.
    #[test]
    fn failures_are_told_apart_by_their_kind() {
        let not_text = io::Error::new(io::ErrorKind::InvalidData, "no text");
        assert_eq!(counting_failure(&not_text), ErrorKind::InvalidUtf8);
        assert!(matches!(
            CountError::of_the_counter(not_text),
            CountError::NotUtf8
        ));
        let other = io::Error::other("something else");
        assert_eq!(counting_failure(&other), ErrorKind::Internal);
        assert!(matches!(
            CountError::of_the_counter(other),
            CountError::Failed(_)
        ));

        let closed = Destination::Nowhere.write_failure(io::ErrorKind::BrokenPipe, "closed");
        assert_eq!(closed.kind, ErrorKind::ClosedPipe);
        let full = Destination::Nowhere.write_failure(io::ErrorKind::StorageFull, "full");
        assert_eq!(full.kind, ErrorKind::Write);
        // A file whose reader went away (a named pipe) is a file that could not be
        // written: only standard output ends a command quietly.
        let dir = tempfile::tempdir().unwrap();
        let file = Destination::file(&dir.path().join("out.txt"), None).unwrap();
        let failed = file.write_failure(io::ErrorKind::BrokenPipe, "closed");
        assert_eq!(failed.kind, ErrorKind::Write);
        assert!(failed.path.is_some());
    }
}
