//! The command line: what `cfc` accepts, and how that becomes a run of the facade.
//!
//! Nothing here decides what a file is, which files are taken or how a document is
//! laid out; every option is handed to the method of [`Concat`] that it names.

use cfc_core::{CancellationToken, Concat, Format, Header};
use clap::{Args, CommandFactory, Parser, Subcommand};
use std::ffi::OsString;
use std::path::PathBuf;

/// The command line of `cfc`.
#[derive(Debug, Parser)]
#[command(
    name = "cfc",
    version,
    about = "Concatenates the files of a project into one document for a language model",
    long_about = "Concatenates the files of a project into one document for a language model.\n\n\
        `cfc <ROOT>` is short for `cfc concat <ROOT>`: it scans the project the way git sees \
        it, selects its text files and writes them, below a directory tree, to standard \
        output or to a file. `cfc plan` tells what a run would embed, `cfc tokens` counts \
        the tokens of a text.",
    override_usage = "cfc [concat] <ROOT> [OPTIONS]\n       \
        cfc plan <ROOT> [OPTIONS]\n       \
        cfc tokens [FILE]",
    after_help = "`cfc <ROOT>` is `cfc concat <ROOT>`; its options: cfc concat --help.\n\
        Exit codes: 0 success, 1 failure at run time, 2 invalid arguments, \
        3 the document would exceed --max-output, 130 interrupted.\n\
        The JSON of --json is described in docs/cli.md.",
    arg_required_else_help = true
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    #[command(flatten)]
    pub global: GlobalArgs,
}

impl Cli {
    /// Reads a command line (the name of the program first). One that names no
    /// command is read as `concat`, see [`with_default_command`].
    pub fn try_parse_arguments(arguments: Vec<OsString>) -> Result<Self, clap::Error> {
        Self::try_parse_from(with_default_command(arguments))
    }
}

/// `cfc <ROOT> ...` is `cfc concat <ROOT> ...`: puts the name of the default command
/// where a command line does not name one.
///
/// A command is named by the first argument that is not one of the options every
/// command takes (`--json`, `--quiet`). If that argument is neither a command nor a
/// request for the help or the version, it is the beginning of the arguments of
/// `concat`. (A project in a directory called `plan` is `cfc ./plan` or
/// `cfc concat plan`.)
pub fn with_default_command(mut arguments: Vec<OsString>) -> Vec<OsString> {
    const ANSWERED_WITHOUT_A_COMMAND: [&str; 5] = ["help", "-h", "--help", "-V", "--version"];
    const BEFORE_A_COMMAND: [&str; 3] = ["--json", "-q", "--quiet"];

    let definition = Cli::command();
    let names_a_command = |argument: &OsString| {
        argument.to_str().is_some_and(|argument| {
            ANSWERED_WITHOUT_A_COMMAND.contains(&argument)
                || definition
                    .get_subcommands()
                    .any(|command| command.get_name() == argument)
        })
    };
    let first = arguments
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, argument)| {
            !argument
                .to_str()
                .is_some_and(|argument| BEFORE_A_COMMAND.contains(&argument))
        })
        .map(|(position, argument)| (position, names_a_command(argument)));
    if let Some((position, false)) = first {
        arguments.insert(position, OsString::from(DEFAULT_COMMAND));
    }
    arguments
}

/// The command a command line means that names none.
const DEFAULT_COMMAND: &str = "concat";

/// What every command accepts, before or after its name.
#[derive(Debug, Clone, Copy, Args)]
pub struct GlobalArgs {
    /// Write the result as one JSON object to standard output (see docs/cli.md);
    /// an error as well, with a non-zero exit code
    #[arg(long, global = true)]
    pub json: bool,

    /// Do not write the summary to standard error
    #[arg(short, long, global = true)]
    pub quiet: bool,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Generate the document (the default: `cfc <ROOT>` is `cfc concat <ROOT>`)
    Concat(ConcatArgs),
    /// Tell which files a run would embed, which it would leave out and why, and
    /// how large the document would be, without generating it
    Plan(PlanArgs),
    /// Count the tokens (cl100k_base) of a file or of standard input
    Tokens(TokensArgs),
}

/// `cfc concat`.
#[derive(Debug, Args)]
pub struct ConcatArgs {
    #[command(flatten)]
    pub project: ProjectArgs,

    /// Write the document to this file instead of standard output (`-`: standard
    /// output). The file is replaced only by a complete document
    #[arg(short, long, value_name = "FILE")]
    pub output: Option<PathBuf>,

    /// Count the tokens of the document (cl100k_base)
    #[arg(long)]
    pub tokens: bool,

    /// With --json: carry the document in the field `document` of the JSON,
    /// instead of writing it to a file
    #[arg(long, requires = "json", conflicts_with = "output")]
    pub include_document: bool,
}

impl ConcatArgs {
    /// The file the document goes to; `None` for standard output.
    pub fn output_file(&self) -> Option<&PathBuf> {
        self.output.as_ref().filter(|path| !is_dash(path))
    }

    /// `true` if `-o -` asks for the document on standard output in so many words.
    pub fn output_is_stdout_by_name(&self) -> bool {
        self.output.as_ref().is_some_and(|path| is_dash(path))
    }
}

/// `cfc plan`.
#[derive(Debug, Args)]
pub struct PlanArgs {
    #[command(flatten)]
    pub project: ProjectArgs,
}

/// `cfc tokens`.
#[derive(Debug, Args)]
pub struct TokensArgs {
    /// The file to count (`-` or nothing: standard input). It has to be UTF-8
    #[arg(value_name = "FILE")]
    pub file: Option<PathBuf>,
}

impl TokensArgs {
    /// The file to read; `None` for standard input.
    pub fn input_file(&self) -> Option<&PathBuf> {
        self.file.as_ref().filter(|path| !is_dash(path))
    }
}

fn is_dash(path: &std::path::Path) -> bool {
    path.as_os_str() == "-"
}

/// The project, the selection of its files and the shape of the document: what
/// `concat` and `plan` share, so that a plan is a plan of exactly that run.
#[derive(Debug, Args)]
pub struct ProjectArgs {
    /// The directory of the project
    #[arg(value_name = "ROOT")]
    pub root: PathBuf,

    /// The layout of the document: plain, markdown or xml
    #[arg(short, long, value_name = "FORMAT", default_value_t, value_parser = parse_format)]
    pub format: Format,

    /// Ignore what the pattern matches (gitignore syntax), on top of the ignore
    /// files: neither embedded nor in the tree
    #[arg(long, value_name = "PATTERN", help_heading = "Selection")]
    pub ignore: Vec<String>,

    /// Do not respect .gitignore and .ignore files
    #[arg(long, help_heading = "Selection")]
    pub no_ignore_files: bool,

    /// Embed only files the patterns match (gitignore syntax)
    #[arg(long, value_name = "PATTERN", help_heading = "Selection")]
    pub include: Vec<String>,

    /// Embed only this file (a path of the project, relative to ROOT)
    #[arg(long, value_name = "PATH", help_heading = "Selection")]
    pub file: Vec<PathBuf>,

    /// Embed only files with this extension
    #[arg(long, value_name = "EXTENSION", help_heading = "Selection")]
    pub ext: Vec<String>,

    /// Embed only files whose name contains the text
    #[arg(long, value_name = "TEXT", help_heading = "Selection")]
    pub name: Option<String>,

    /// Embed only files whose content contains the text (reads the files)
    #[arg(long, value_name = "TEXT", help_heading = "Selection")]
    pub grep: Option<String>,

    /// --name and --grep tell upper case from lower case
    #[arg(long, help_heading = "Selection")]
    pub case_sensitive: bool,

    /// Leave out files larger than this (bytes, or with K, M, G as powers of 1024)
    #[arg(long, value_name = "SIZE", value_parser = parse_size, help_heading = "Selection")]
    pub max_file_size: Option<u64>,

    /// Give binary files a block with a marker instead of leaving them out
    #[arg(long, help_heading = "Document")]
    pub binary_markers: bool,

    /// No directory tree
    #[arg(long, help_heading = "Document")]
    pub no_tree: bool,

    /// Hide what the pattern matches from the tree, and from the tree only
    #[arg(long, value_name = "PATTERN", help_heading = "Document")]
    pub tree_ignore: Vec<String>,

    /// Leave directories without files out of the tree
    #[arg(long, help_heading = "Document")]
    pub prune_empty_dirs: bool,

    /// Head the files by their full paths instead of paths from the project
    #[arg(long, help_heading = "Document")]
    pub absolute: bool,

    /// No header: nothing in the document depends on the time
    #[arg(long, help_heading = "Document")]
    pub no_header: bool,

    /// The time the header names (default: now, UTC)
    #[arg(
        long,
        value_name = "TEXT",
        conflicts_with = "no_header",
        help_heading = "Document"
    )]
    pub timestamp: Option<String>,

    /// Give up if the document would be larger than this (bytes, or with K, M, G);
    /// exit code 3
    #[arg(long, value_name = "SIZE", value_parser = parse_size, help_heading = "Document")]
    pub max_output: Option<u64>,
}

impl ProjectArgs {
    /// The run of the facade these arguments describe, cancelled through `cancel`.
    pub fn to_concat(&self, cancel: &CancellationToken) -> Concat<'static> {
        let mut concat = Concat::new(&self.root)
            .ignore(&self.ignore)
            .ignore_files(!self.no_ignore_files)
            .include(&self.include)
            .extensions(&self.ext)
            .name_contains(self.name.clone().unwrap_or_default())
            .content_contains(self.grep.clone().unwrap_or_default())
            .case_sensitive(self.case_sensitive)
            .binary_markers(self.binary_markers)
            .tree(!self.no_tree)
            .tree_ignore(&self.tree_ignore)
            .prune_empty_directories(self.prune_empty_dirs)
            .relative_paths(!self.absolute)
            .format(self.format)
            .cancel_with(cancel.clone());
        // No file named: all of them are candidates, which is not "none of them".
        if !self.file.is_empty() {
            concat = concat.only_files(&self.file);
        }
        if self.no_header {
            concat = concat.header(Header::None);
        } else if let Some(timestamp) = &self.timestamp {
            concat = concat.header(Header::Timestamp(timestamp.clone()));
        }
        // What is not given keeps the default of the facade.
        if let Some(bytes) = self.max_file_size {
            concat = concat.max_file_size(bytes);
        }
        if let Some(bytes) = self.max_output {
            concat = concat.max_output_size(bytes);
        }
        concat
    }
}

/// A format by the names the core knows.
fn parse_format(text: &str) -> Result<Format, String> {
    text.parse::<Format>()
        .map_err(|unknown| unknown.to_string())
}

/// A number of bytes: digits, optionally followed by `K`, `M` or `G` (powers of
/// 1024; `KB`, `KiB` and lower case are read as well).
fn parse_size(text: &str) -> Result<u64, String> {
    let digits_end = text
        .find(|character: char| !character.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, unit) = text.split_at(digits_end);
    let number: u64 = digits
        .parse()
        .map_err(|_| "expected a number of bytes, as 1048576 or 1M".to_string())?;
    let factor: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        _ => return Err(format!("unknown unit `{unit}`, expected K, M or G")),
    };
    number
        .checked_mul(factor)
        .ok_or_else(|| "that is more bytes than can be counted".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<(Command, GlobalArgs), clap::Error> {
        let arguments = std::iter::once("cfc")
            .chain(args.iter().copied())
            .map(OsString::from)
            .collect();
        Cli::try_parse_arguments(arguments).map(|cli| (cli.command, cli.global))
    }

    fn with_default(args: &[&str]) -> Vec<String> {
        let arguments = args.iter().map(OsString::from).collect();
        with_default_command(arguments)
            .into_iter()
            .map(|argument| argument.into_string().unwrap())
            .collect()
    }

    #[test]
    fn a_command_line_without_a_command_is_one_of_concat() {
        assert_eq!(with_default(&["cfc", "p"]), ["cfc", "concat", "p"]);
        assert_eq!(
            with_default(&["cfc", "--format", "xml", "p"]),
            ["cfc", "concat", "--format", "xml", "p"]
        );
        assert_eq!(
            with_default(&["cfc", "--json", "-q", "p", "--tokens"]),
            ["cfc", "--json", "-q", "concat", "p", "--tokens"]
        );
        assert_eq!(
            with_default(&["cfc", "./plan"]),
            ["cfc", "concat", "./plan"]
        );
        // A command, the help and the version are what they are.
        for named in [
            "concat",
            "plan",
            "tokens",
            "help",
            "-h",
            "--help",
            "-V",
            "--version",
        ] {
            assert_eq!(with_default(&["cfc", named, "p"]), ["cfc", named, "p"]);
            assert_eq!(
                with_default(&["cfc", "--quiet", named]),
                ["cfc", "--quiet", named]
            );
        }
        // Nothing to run: the help, not a run without a project.
        assert_eq!(with_default(&["cfc"]), ["cfc"]);
        assert_eq!(with_default(&["cfc", "--json"]), ["cfc", "--json"]);
        // The name of the program is no argument.
        assert_eq!(with_default(&["plan", "p"]), ["plan", "concat", "p"]);
    }

    #[test]
    fn the_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn a_root_without_a_command_is_concat() {
        for args in [
            &["project", "--tokens", "-o", "out.txt"][..],
            &["concat", "project", "--tokens", "-o", "out.txt"][..],
        ] {
            let (command, global) = parse(args).unwrap();
            let Command::Concat(concat) = command else {
                panic!("{args:?} is concat");
            };
            assert_eq!(concat.project.root, PathBuf::from("project"));
            assert!(concat.tokens && !global.json && !global.quiet);
            assert_eq!(concat.output_file(), Some(&PathBuf::from("out.txt")));
        }
    }

    #[test]
    fn the_global_options_are_read_before_and_after_a_command() {
        for args in [
            &["--json", "-q", "plan", "project"][..],
            &["plan", "project", "--json", "--quiet"][..],
            &["plan", "--json", "project", "-q"][..],
        ] {
            let (command, global) = parse(args).unwrap();
            assert!(matches!(command, Command::Plan(_)), "{args:?}");
            assert!(global.json && global.quiet, "{args:?}");
        }
        let (command, global) = parse(&["project", "--json"]).unwrap();
        assert!(matches!(command, Command::Concat(_)) && global.json);
        let (command, _) = parse(&["tokens"]).unwrap();
        let Command::Tokens(tokens) = command else {
            panic!("tokens");
        };
        assert_eq!(tokens.input_file(), None);
    }

    #[test]
    fn a_dash_is_standard_input_or_output() {
        let (command, _) = parse(&["project", "-o", "-"]).unwrap();
        let Command::Concat(concat) = command else {
            panic!("concat");
        };
        assert_eq!(concat.output_file(), None);
        assert!(concat.output_is_stdout_by_name());

        let (command, _) = parse(&["tokens", "-"]).unwrap();
        let Command::Tokens(tokens) = command else {
            panic!("tokens");
        };
        assert_eq!(tokens.input_file(), None);
    }

    #[test]
    fn what_does_not_go_together_is_refused() {
        // No root.
        assert!(parse(&["concat"]).is_err());
        assert!(parse(&["plan"]).is_err());
        assert!(parse(&["--tokens"]).is_err());
        // Options that exclude each other, or that need another one.
        assert!(parse(&["p", "--no-header", "--timestamp", "then"]).is_err());
        assert!(parse(&["p", "--include-document"]).is_err());
        assert!(parse(&["p", "--json", "--include-document", "-o", "f"]).is_err());
        assert!(parse(&["p", "--json", "--include-document"]).is_ok());
        // Options of another command.
        assert!(parse(&["plan", "p", "--tokens"]).is_err());
        assert!(parse(&["plan", "p", "-o", "f"]).is_err());
        assert!(parse(&["tokens", "f", "--format", "xml"]).is_err());
        // Values.
        assert!(parse(&["p", "--format", "pdf"]).is_err());
        assert!(parse(&["p", "--max-output", "many"]).is_err());
        assert!(parse(&["p", "--unknown"]).is_err());
    }

    #[test]
    fn formats_are_read_by_the_names_of_the_core() {
        for format in Format::ALL {
            assert_eq!(parse_format(format.name()), Ok(*format));
        }
        assert_eq!(parse_format("md"), Ok(Format::Markdown));
        assert!(parse_format("pdf").unwrap_err().contains("plain"));
    }

    #[test]
    fn sizes_are_bytes_with_an_optional_unit() {
        assert_eq!(parse_size("0"), Ok(0));
        assert_eq!(parse_size("1500"), Ok(1500));
        assert_eq!(parse_size("64k"), Ok(64 * 1024));
        assert_eq!(parse_size("64KiB"), Ok(64 * 1024));
        assert_eq!(parse_size("20M"), Ok(20 * 1024 * 1024));
        assert_eq!(parse_size("2gb"), Ok(2 << 30));
        assert_eq!(parse_size("7B"), Ok(7));
        for refused in ["", "k", "-1", "1.5M", "12 parsecs", "99999999999G"] {
            assert!(parse_size(refused).is_err(), "{refused:?}");
        }
    }
}
