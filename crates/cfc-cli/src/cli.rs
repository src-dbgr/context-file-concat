//! The command line: what `cfc` accepts, and how that becomes the options of a run.
//!
//! Nothing here decides what a file is, which files are taken or how a document is
//! laid out; every option becomes the option of [`RunOptions`] that it names, and
//! those become a run of the facade.

use cfc_core::{Format, Header, TreeScope};
use cfc_interface::error::Failure;
use cfc_interface::options::{changed_files, tree_scope, within_repository, Narrowed, RunOptions};
use cfc_interface::size::{parse_size, parse_token_count};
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
        cfc tokens [FILE]\n       \
        cfc version",
    after_help = "`cfc <ROOT>` is `cfc concat <ROOT>`; its options: cfc concat --help.\n\
        Exit codes: 0 success, 1 failure at run time, 2 invalid arguments, \
        3 the document would exceed --max-output or does not fit --token-budget, \
        130 interrupted, \
        141 standard output was closed.\n\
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
    let definition = Cli::command();
    // The options every command takes, as the command line writes them.
    let before_a_command: Vec<String> = definition
        .get_arguments()
        .filter(|argument| argument.is_global_set())
        .flat_map(|argument| {
            let long = argument.get_long().map(|long| format!("--{long}"));
            let short = argument.get_short().map(|short| format!("-{short}"));
            long.into_iter().chain(short)
        })
        .collect();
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
                .is_some_and(|argument| before_a_command.iter().any(|option| option == argument))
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

    /// Report the progress of concat and plan on standard error, as one JSON
    /// object per line (see docs/cli.md); nothing else is written there then
    #[arg(long, global = true, conflicts_with = "quiet")]
    pub progress: bool,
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
    /// Tell the version, and with --json what this cfc can do: the version of the
    /// JSON schema, the formats, the encoding of the token count
    Version,
}

/// The names of the commands, as the command line knows them.
pub fn command_names() -> Vec<String> {
    Cli::command()
        .get_subcommands()
        .map(|command| command.get_name().to_string())
        .collect()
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

    /// Read nothing but regular files inside ROOT, for a project that is not
    /// trusted: a symbolic link that leads out of ROOT is left out and reported
    /// (link_out_of_project), a FIFO, socket or device is not opened
    /// (special_file), nothing of .git, .hg, .svn or .jj is read even if it is
    /// named (vcs_metadata), and no ignore file is read through a link that
    /// leads out (the .gitignore and .ignore files of the repository apply,
    /// its .git/info/exclude where that is a regular file, and the global
    /// gitignore of the user). With --changed git reads no configuration of the
    /// user and runs no filter of the repository. An --output in ROOT is not
    /// written through a link out of it. See docs/cli.md
    #[arg(long, help_heading = "Selection")]
    pub keep_to_project: bool,

    /// Embed only files the patterns match (gitignore syntax)
    #[arg(long, value_name = "PATTERN", help_heading = "Selection")]
    pub include: Vec<String>,

    /// Embed only this file, or the files below this directory (a path of the
    /// project, relative to ROOT)
    #[arg(long, value_name = "PATH", help_heading = "Selection")]
    pub file: Vec<PathBuf>,

    /// Embed only the files and directories this file names, one path per line
    /// (`-`: standard input); adds to --file. Paths as --file takes them
    #[arg(long, value_name = "FILE", help_heading = "Selection")]
    pub files_from: Option<PathBuf>,

    /// The paths of --files-from end with a NUL byte instead of a line end
    #[arg(short = '0', long, requires = "files_from", help_heading = "Selection")]
    pub null: bool,

    /// Embed only files that have changed, as git tells them: what differs from
    /// the last commit in the working tree (staged or not), and the files git has
    /// not been told about and does not ignore. Deleted files are reported
    #[arg(long, help_heading = "Selection")]
    pub changed: bool,

    /// With --changed: tell the changes from this revision instead of the last
    /// commit (a commit, a tag, a branch): what the work has changed since it
    /// left that revision, committed or not
    #[arg(
        long,
        value_name = "REVISION",
        requires = "changed",
        help_heading = "Selection"
    )]
    pub since: Option<String>,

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

    /// With --changed: show how the files have changed as well, as a unified diff
    /// after the list of the changes
    #[arg(long, requires = "changed", help_heading = "Document")]
    pub diff: bool,

    /// No directory tree
    #[arg(long, help_heading = "Document")]
    pub no_tree: bool,

    /// What the directory tree shows: project (every entry of the project,
    /// whatever is selected) or selection (the files of the document and the
    /// directories that lead to them) [default: project; with --changed
    /// or --token-budget: selection]
    #[arg(
        long,
        value_name = "SCOPE",
        value_parser = parse_tree_scope,
        conflicts_with = "no_tree",
        help_heading = "Document"
    )]
    pub tree: Option<TreeScope>,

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

    /// Make the document of the files that fit into this many tokens
    /// (cl100k_base; a number, or with k, M: 100k), the header, the tree and the
    /// changes included. Files that were named come first, then the README and
    /// the manifests of the project; lock files, generated files and data last;
    /// in between, files near the root and small files first. What does not fit
    /// is left out and reported (over_budget). Exit code 3 if not even the
    /// document without a file fits
    #[arg(
        long,
        value_name = "TOKENS",
        value_parser = parse_token_count,
        help_heading = "Document"
    )]
    pub token_budget: Option<u64>,
}

impl ProjectArgs {
    /// The file of `--files-from`; `None` for standard input.
    pub fn files_from_file(&self) -> Option<&PathBuf> {
        self.files_from.as_ref().filter(|path| !is_dash(path))
    }

    /// The run these arguments describe. `listed_files` is what `--files-from`
    /// named (`None` without the option): reading it is for the caller, as it may
    /// be standard input.
    pub fn run_options(&self, listed_files: Option<Vec<PathBuf>>) -> Result<RunOptions, Failure> {
        // No file named: all of them are candidates, which is not "none of them".
        // A list that names none is a list: none of them is a candidate.
        let files = match (self.file.is_empty(), listed_files) {
            (true, None) => None,
            (_, listed) => Some(
                self.file
                    .iter()
                    .cloned()
                    .chain(listed.unwrap_or_default())
                    .collect(),
            ),
        };
        let header = match (&self.timestamp, self.no_header) {
            (_, true) => Header::None,
            (Some(timestamp), false) => Header::Timestamp(timestamp.clone()),
            (None, false) => Header::default(),
        };
        let mut options = RunOptions::new(&self.root);
        options.format = self.format;
        options.ignore = self.ignore.clone();
        options.ignore_files = !self.no_ignore_files;
        options.keep_to_project = self.keep_to_project;
        // Whoever runs `cfc` has chosen the project: the ignore files above it
        // are read as far as its repository reaches, as without the option.
        if self.keep_to_project {
            options.parent_ignore_files_within = within_repository(&self.root);
        }
        options.include = self.include.clone();
        options.files = files;
        options.changed = changed_files(self.changed, self.since.as_deref(), self.diff)?;
        options.extensions = self.ext.clone();
        options.name_contains = self.name.clone();
        options.content_contains = self.grep.clone();
        options.case_sensitive = self.case_sensitive;
        options.max_file_size = self.max_file_size;
        options.binary_markers = self.binary_markers;
        options.tree = !self.no_tree;
        options.tree_scope = tree_scope(
            self.tree,
            Narrowed {
                to_changed_files: self.changed,
                to_token_budget: self.token_budget.is_some(),
            },
        );
        options.tree_ignore = self.tree_ignore.clone();
        options.prune_empty_dirs = self.prune_empty_dirs;
        options.relative_paths = !self.absolute;
        options.header = header;
        options.max_output = self.max_output;
        options.token_budget = self.token_budget;
        Ok(options)
    }
}

/// A format by the names the core knows.
fn parse_format(text: &str) -> Result<Format, String> {
    text.parse::<Format>()
        .map_err(|unknown| unknown.to_string())
}

/// What a tree shows, by the names the core knows.
fn parse_tree_scope(text: &str) -> Result<TreeScope, String> {
    text.parse::<TreeScope>()
        .map_err(|unknown| unknown.to_string())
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
            with_default(&["cfc", "--json", "-q", "--progress", "p", "--tokens"]),
            [
                "cfc",
                "--json",
                "-q",
                "--progress",
                "concat",
                "p",
                "--tokens"
            ]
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
            "version",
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
        assert!(parse(&["p", "-0"]).is_err());
        assert!(parse(&["p", "-0", "--files-from", "-"]).is_ok());
        assert!(parse(&["p", "--progress", "--quiet"]).is_err());
        assert!(parse(&["version", "p"]).is_err());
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

    /// What the arguments say and what the options of a run say are the same
    /// thing, where the command line writes it the other way round as well.
    #[test]
    fn the_arguments_become_the_options_of_a_run() {
        let project = |args: &[&str]| match parse(args).unwrap().0 {
            Command::Concat(concat) => concat.project,
            _ => panic!("{args:?} is concat"),
        };
        let plain = project(&["p"]).run_options(None).unwrap();
        assert_eq!(plain, RunOptions::new("p"));
        assert_eq!(plain.header, Header::Now);

        let options = project(&[
            "p",
            "--format",
            "xml",
            "--ignore",
            "*.log",
            "--no-ignore-files",
            "--keep-to-project",
            "--include",
            "src/",
            "--file",
            "a.txt",
            "--ext",
            "rs",
            "--name",
            "main",
            "--grep",
            "fn",
            "--case-sensitive",
            "--max-file-size",
            "1K",
            "--binary-markers",
            "--no-tree",
            "--tree-ignore",
            "docs/",
            "--prune-empty-dirs",
            "--absolute",
            "--timestamp",
            "then",
            "--max-output",
            "2M",
            "--token-budget",
            "100k",
        ])
        .run_options(Some(vec![PathBuf::from("b.txt")]))
        .unwrap();
        assert_eq!(options, {
            let mut options = RunOptions::new("p");
            options.format = Format::Xml;
            options.ignore = vec!["*.log".to_string()];
            options.ignore_files = false;
            options.keep_to_project = true;
            options.include = vec!["src/".to_string()];
            options.files = Some(vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]);
            options.extensions = vec!["rs".to_string()];
            options.name_contains = Some("main".to_string());
            options.content_contains = Some("fn".to_string());
            options.case_sensitive = true;
            options.max_file_size = Some(1024);
            options.binary_markers = true;
            options.tree = false;
            options.tree_ignore = vec!["docs/".to_string()];
            options.prune_empty_dirs = true;
            options.relative_paths = false;
            options.header = Header::Timestamp("then".to_string());
            options.max_output = Some(2 << 20);
            options.token_budget = Some(100_000);
            // (What a tree would show under a budget, had it not been left out.)
            options.tree_scope = TreeScope::Selection;
            options
        });

        assert_eq!(
            project(&["p", "--no-header"])
                .run_options(None)
                .unwrap()
                .header,
            Header::None
        );
        // A run keeps to its project when it is asked to, and a plan as a run:
        // nothing else about the options changes. (The project of this test is
        // not there, so it lies in no repository whose ignore files it could be
        // told to read.)
        for args in [
            &["p", "--keep-to-project"][..],
            &["plan", "p", "--keep-to-project"][..],
        ] {
            let project = match parse(args).unwrap().0 {
                Command::Concat(concat) => concat.project,
                Command::Plan(plan) => plan.project,
                _ => panic!("{args:?} has a project"),
            };
            let mut expected = RunOptions::new("p");
            expected.keep_to_project = true;
            assert_eq!(project.run_options(None).unwrap(), expected);
            assert_eq!(expected.parent_ignore_files_within, None);
        }
        assert!(parse(&["tokens", "f", "--keep-to-project"]).is_err());
        // What the tree shows: the project, unless the selection is asked for. A
        // tree cannot be asked for and left out.
        assert_eq!(
            project(&["p"]).run_options(None).unwrap().tree_scope,
            TreeScope::Project
        );
        let selection = project(&["p", "--tree", "selection"])
            .run_options(None)
            .unwrap();
        assert!(selection.tree && selection.tree_scope == TreeScope::Selection);
        assert!(
            project(&["p", "--tree=project"])
                .run_options(None)
                .unwrap()
                .tree
        );
        assert!(parse(&["p", "--tree", "selection", "--no-tree"]).is_err());
        // A document with a budget of tokens shows the tree of what fits, unless
        // another tree is asked for; a plan takes a budget as a run does.
        let budget = project(&["p", "--token-budget", "5000"])
            .run_options(None)
            .unwrap();
        assert_eq!(budget.token_budget, Some(5000));
        assert!(budget.tree && budget.tree_scope == TreeScope::Selection);
        let of_project = project(&["p", "--token-budget", "5000", "--tree", "project"]);
        assert_eq!(
            of_project.run_options(None).unwrap().tree_scope,
            TreeScope::Project
        );
        assert!(parse(&["plan", "p", "--token-budget", "1M"]).is_ok());
        assert!(parse(&["p", "--token-budget", "many"]).is_err());
        assert!(parse(&["p", "--token-budget", "1MiB"]).is_err());
        assert!(parse(&["p", "--tree", "files"]).is_err());
        // A list that names no file is a list.
        assert_eq!(
            project(&["p"]).run_options(Some(Vec::new())).unwrap().files,
            Some(Vec::new())
        );
        assert_eq!(
            project(&["p", "--file", "a"])
                .run_options(None)
                .unwrap()
                .files,
            Some(vec![PathBuf::from("a")])
        );
    }

    #[test]
    fn the_changed_files_are_one_option_of_a_run() {
        use cfc_core::ChangedFiles;
        let project = |args: &[&str]| match parse(args).unwrap().0 {
            Command::Concat(concat) => concat.project,
            _ => panic!("{args:?} is concat"),
        };
        assert_eq!(project(&["p"]).run_options(None).unwrap().changed, None);
        assert_eq!(
            project(&["p", "--changed"])
                .run_options(None)
                .unwrap()
                .changed,
            Some(ChangedFiles::in_working_tree())
        );
        assert_eq!(
            project(&["p", "--changed", "--since", "v1", "--diff"])
                .run_options(None)
                .unwrap()
                .changed,
            Some(ChangedFiles::in_working_tree().since("v1").with_diff(true))
        );
        // The tree of such a run is that of the selection, unless another is
        // asked for.
        let scope = |args: &[&str]| project(args).run_options(None).unwrap().tree_scope;
        assert_eq!(scope(&["p"]), TreeScope::Project);
        assert_eq!(scope(&["p", "--changed"]), TreeScope::Selection);
        assert_eq!(
            scope(&["p", "--changed", "--tree", "project"]),
            TreeScope::Project
        );
        assert_eq!(scope(&["p", "--tree", "selection"]), TreeScope::Selection);
        // What says something about the changed files needs them.
        assert!(parse(&["p", "--since", "v1"]).is_err());
        assert!(parse(&["p", "--diff"]).is_err());
        // What looks like an option is none of a revision: it is not read as one
        // here, and where it is written as a value the core refuses it.
        assert!(parse(&["p", "--changed", "--since", "-x"]).is_err());
        assert_eq!(
            project(&["p", "--changed", "--since=-x"])
                .run_options(None)
                .unwrap()
                .changed,
            Some(ChangedFiles::in_working_tree().since("-x"))
        );
    }

    #[test]
    fn the_commands_are_named() {
        assert_eq!(command_names(), ["concat", "plan", "tokens", "version"]);
        let (command, global) = parse(&["version", "--json"]).unwrap();
        assert!(matches!(command, Command::Version) && global.json);
    }

    #[test]
    fn a_list_of_files_comes_from_a_file_or_from_standard_input() {
        let project = |args: &[&str]| match parse(args).unwrap().0 {
            Command::Concat(concat) => concat.project,
            Command::Plan(plan) => plan.project,
            _ => panic!("{args:?} has a project"),
        };
        let from_file = project(&["p", "--files-from", "list.txt"]);
        assert_eq!(
            from_file.files_from_file(),
            Some(&PathBuf::from("list.txt"))
        );
        assert!(!from_file.null);
        let from_stdin = project(&["plan", "p", "--files-from", "-", "--null", "--progress"]);
        assert!(from_stdin.files_from.is_some() && from_stdin.null);
        assert_eq!(from_stdin.files_from_file(), None);
        assert!(project(&["p"]).files_from.is_none());
    }
}
