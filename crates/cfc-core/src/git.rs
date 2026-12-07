//! Git as the source of the changes of a project (the feature `git`): the only
//! file of the crate that starts a process.
//!
//! The crate reads the file system and links no library of a version control
//! system. What has changed since a commit is a question about the history of a
//! repository, which only git answers as git does (the index, renames, the ignore
//! rules of its configuration), so git is asked: the program `git` of the `PATH`,
//! run in the project directory. This file is what that takes and nothing else:
//!
//! - **A fixed number of processes per question**, whatever the number of files:
//!   one that resolves the revision, one that lists what differs from it (with the
//!   diff, if that is wanted), one that lists the files git has not been told
//!   about.
//! - **No shell, and nothing of the caller as an option.** The arguments are an
//!   array of this file's own words. The one text of a caller, the revision, must
//!   not begin with `-`, follows `--end-of-options`, and is handed on only as the
//!   commit git has resolved it to.
//! - **Paths as bytes.** Every listing is asked for with `-z` (names end with a
//!   NUL byte and are not quoted), and a name becomes a path of the project only
//!   if it is made of plain names: nothing absolute, no `..`.
//! - **Read-only.** The commands are ones that only read (`rev-parse`, `diff`,
//!   `ls-files`), and git is told not to refresh the index on the way
//!   (`--no-optional-locks`).
//! - **Nothing the repository configures is run on the way**: no file system
//!   monitor, no external diff, no text conversion, no pager, no prompt, no fetch
//!   of objects a partial clone lacks, and no submodule is entered.
//! - **The repository is the one the project lies in**, whatever the environment
//!   says (`GIT_DIR` and its kin are not passed on).
//!
//! A run that keeps to its project
//! ([`Concat::keep_to_project`](crate::Concat::keep_to_project)) asks git only
//! about a repository that begins where the run may read, and lets git read no
//! configuration and no ignore rules from elsewhere: see [`Confinement`].
//!
//! What git answers is parsed by pure functions ([`parse_raw`], [`split_patch`],
//! [`path_of`]), tested without a process.

use crate::changes::{Change, ChangeKind, ChangeQuery, ChangeSet, ChangedFile, ChangedFiles};
use crate::file_handler::decode_any_text;
use crate::ignore_files::usual_form;
use crate::{vcs, Boundary, CancellationToken, CoreError, Place};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// The program that is asked.
const GIT: &str = "git";

/// How long a run of git goes on at most before it is asked whether the question
/// was cancelled.
const PATIENCE: Duration = Duration::from_millis(20);

/// What git reads in the place of a file that is to say nothing. Git for Windows
/// knows the name as well.
const NO_FILE: &str = "/dev/null";

/// The variables of the environment that name a repository, a working tree or a
/// part of either, or a program to run for a diff: the question is about the
/// repository the project lies in, as it is.
const NOT_PASSED_ON: [&str; 12] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CEILING_DIRECTORIES",
    "GIT_EXTERNAL_DIFF",
    "GIT_DIFF_OPTS",
    "LANGUAGE",
];

/// The changes of the project of `query` that `request` asks for, as git tells
/// them.
///
/// Fails with [`CoreError::InvalidRevision`] if the revision of the request names
/// no commit, with [`CoreError::Git`] if git cannot be started, if the project
/// lies in no repository (or, for a run that keeps to its project, in none that
/// begins where it may read), or if git fails, and with [`CoreError::Cancelled`].
pub(crate) fn changes(
    query: &ChangeQuery<'_>,
    request: &ChangedFiles,
) -> Result<ChangeSet, CoreError> {
    if let Some(revision) = &request.since {
        if !may_be_a_revision(revision) {
            return Err(CoreError::InvalidRevision {
                revision: revision.clone(),
            });
        }
    }
    let git = Git {
        root: query.root,
        confinement: match query.keep_within {
            Some(readable) => Some(Confinement::of(query.root, readable)?),
            None => None,
        },
        cancel: query.cancel,
    };

    let mut changes = ChangeSet::new();
    let mut record = |name: &[u8], kind: ChangeKind, from: Option<&[u8]>, diff: Option<String>| {
        // A name that is no path of the project names no file of it.
        let Some(path) = path_of(name) else {
            return;
        };
        let change = Change {
            kind,
            renamed_from: from.and_then(path_of).map(|from| query.root.join(from)),
        };
        changes.insert(query.root.join(path), ChangedFile { change, diff });
    };

    match git.commit(request.since.as_deref())? {
        Some(commit) => {
            let output = git.read(&git.diff_arguments(&commit, request))?;
            let tracked = parse_tracked(&output, request.diff).map_err(|problem| {
                git.failure(format!("git diff answered unexpectedly: {problem}"))
            })?;
            for file in tracked {
                record(file.path, file.kind(), file.from, file.diff);
            }
        }
        // A repository without a commit: everything git has been told about is new.
        None => {
            let listed = git.read(&["ls-files", "--cached", "-z", "--"].map(OsString::from))?;
            for name in names(&listed) {
                record(name, ChangeKind::Added, None, None);
            }
        }
    }
    // After the tracked ones: a file git does not track any more and that is still
    // there is a file of the project, not one that is gone.
    let untracked = git.read(&git.untracked_arguments(query.ignore_files))?;
    for name in names(&untracked) {
        record(name, ChangeKind::Untracked, None, None);
    }
    Ok(changes)
}

/// `true` if `revision` may be handed to git as the name of a revision: it is not
/// empty, cannot be taken for an option, and holds no control character (no name
/// of a revision does).
fn may_be_a_revision(revision: &str) -> bool {
    !revision.is_empty() && !revision.starts_with('-') && !revision.chars().any(char::is_control)
}

/// What keeps git where a run that keeps to its project may read.
///
/// Such a run reads nothing outside of its project but the ignore files above it
/// inside the directories its caller names. Git, left alone, looks for a
/// repository in every directory above the project and reads the configuration and
/// the ignore rules of the user. So for such a run:
///
/// - The repository is found here, not by git: the nearest directory, from the
///   project upwards and no further than the run may read, that has a `.git`
///   entry. That entry has to be a directory: the file a worktree or a submodule
///   has in its place names a repository somewhere else.
/// - Git is kept from looking further up (`GIT_CEILING_DIRECTORIES`), in case what
///   was found is no repository after all.
/// - Git reads neither the configuration of the user nor that of the system, and
///   no ignore rules and attributes from outside the working tree: of the ignore
///   rules only the `.gitignore` files decide which new files are listed.
///
/// What the configuration *inside* the repository says, git follows (as far as
/// this file does not override it): whoever can write there can make git read
/// elsewhere. That is the limit of every check of this kind, see docs/mcp.md.
struct Confinement {
    /// The directory above the repository, which git must not search; `None` if
    /// the repository is a root of the file system.
    ceiling: Option<PathBuf>,
}

impl Confinement {
    /// The confinement of a run on the project at `root` that may read above it
    /// inside `readable`.
    fn of(root: &Path, readable: Option<&Boundary>) -> Result<Self, CoreError> {
        let resolved = root
            .canonicalize()
            .map_err(|error| CoreError::io(root, &error))?;
        for (level, directory) in resolved.ancestors().enumerate() {
            let may_be_read = level == 0
                || readable
                    .is_some_and(|readable| matches!(readable.locate(directory), Place::Inside(_)));
            if !may_be_read {
                break;
            }
            match vcs::git_directory(directory).symlink_metadata() {
                Ok(entry) if entry.is_dir() => {
                    return Ok(Self {
                        ceiling: directory.parent().map(usual_form),
                    })
                }
                Ok(_) => {
                    return Err(CoreError::Git {
                        path: root.to_path_buf(),
                        message: format!(
                            "The repository of {} is kept in another place (a worktree or a \
                             submodule), where this run does not read",
                            root.display()
                        ),
                    })
                }
                Err(_) => {}
            }
        }
        Err(CoreError::Git {
            path: root.to_path_buf(),
            message: format!(
                "Not in a git repository that begins where this run may read: {}",
                root.display()
            ),
        })
    }
}

/// Git, asked about one project.
struct Git<'a> {
    /// The project directory: where git is run.
    root: &'a Path,
    /// `Some` for a run that keeps to its project.
    confinement: Option<Confinement>,
    cancel: &'a CancellationToken,
}

/// What a run of git has left.
struct Output {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Git<'_> {
    /// The command every question begins with: git in the project directory, with
    /// what makes it answer the same whoever asks and run nothing on the way.
    fn command(&self) -> Command {
        let mut command = Command::new(GIT);
        command
            .current_dir(self.root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            // Messages in the words this file reads.
            .env("LC_ALL", "C");
        for variable in NOT_PASSED_ON {
            command.env_remove(variable);
        }
        command.args([
            "--no-pager",
            "--no-optional-locks",
            "-c",
            "core.quotePath=false",
            "-c",
            "core.fsmonitor=false",
            // A directory of the project that looks like a repository is none.
            "-c",
            "safe.bareRepository=explicit",
        ]);
        if let Some(confinement) = &self.confinement {
            command
                .env("GIT_CONFIG_GLOBAL", NO_FILE)
                .env("GIT_CONFIG_SYSTEM", NO_FILE)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .args(["-c", &format!("core.excludesFile={NO_FILE}")])
                .args(["-c", &format!("core.attributesFile={NO_FILE}")]);
            if let Some(ceiling) = &confinement.ceiling {
                command.env("GIT_CEILING_DIRECTORIES", ceiling);
            }
        }
        // No window for it where the caller has none of its own.
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
    }

    /// Runs git with `arguments` to its end, or until the question is cancelled.
    fn run(&self, arguments: &[OsString]) -> Result<Output, CoreError> {
        let mut command = self.command();
        command.args(arguments);
        let mut child = command.spawn().map_err(|error| {
            self.failure(format!(
                "git is needed to tell what has changed and could not be started ({error}): \
                 is it installed and on the PATH?"
            ))
        })?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        fn drained(pipe: Option<impl Read>) -> Vec<u8> {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                // What was read before a failure is what there is.
                let _ = pipe.read_to_end(&mut bytes);
            }
            bytes
        }
        thread::scope(|scope| {
            let worker = |error: std::io::Error| {
                CoreError::worker_failed(format!("no thread to read git with: {error}"))
            };
            // Both pipes are emptied while git runs, so that it never waits for a
            // reader; the threads end when git has closed them. The one that reads
            // what git answers says when it is through: git is at its end then.
            let (through, answered) = mpsc::channel::<()>();
            let reading = thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let bytes = drained(stdout);
                    drop(through);
                    bytes
                })
                .and_then(|out| {
                    let err =
                        thread::Builder::new().spawn_scoped(scope, move || drained(stderr))?;
                    Ok((out, err))
                });
            let (stdout, stderr) = match reading {
                Ok(threads) => threads,
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(worker(error));
                }
            };
            // Until git has answered, the question can be cancelled.
            while let Err(mpsc::RecvTimeoutError::Timeout) = answered.recv_timeout(PATIENCE) {
                if self.cancel.is_cancelled() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CoreError::Cancelled);
                }
            }
            // It has closed its output and is about to end, or has ended.
            let mut pause = Duration::from_micros(200);
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) => {}
                    Err(error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(self.failure(format!("git could not be waited for: {error}")));
                    }
                }
                if self.cancel.is_cancelled() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(CoreError::Cancelled);
                }
                thread::sleep(pause);
                pause = (pause * 2).min(PATIENCE);
            };
            let joined = |thread: thread::ScopedJoinHandle<'_, Vec<u8>>| {
                thread
                    .join()
                    .map_err(|_| CoreError::worker_failed("the thread that read git panicked"))
            };
            Ok(Output {
                status,
                stdout: joined(stdout)?,
                stderr: joined(stderr)?,
            })
        })
    }

    /// What git writes for `arguments`; a failure of git is one of the question.
    fn read(&self, arguments: &[OsString]) -> Result<Vec<u8>, CoreError> {
        let output = self.run(arguments)?;
        match output.status.success() {
            true => Ok(output.stdout),
            false => Err(self.failed(&output)),
        }
    }

    /// The commit `revision` names (`None`: the last one, `HEAD`), as git writes
    /// it. `Ok(None)` if the repository has no commit yet.
    fn commit(&self, revision: Option<&str>) -> Result<Option<String>, CoreError> {
        let named = format!("{}^{{commit}}", revision.unwrap_or("HEAD"));
        let output = self.run(
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &named,
            ]
            .map(OsString::from),
        )?;
        let commit = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let is_a_commit =
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
        match (output.status.code(), revision) {
            (Some(0), _) if is_a_commit => Ok(Some(commit)),
            // Quietly: there is a repository, and the name is none of a commit in it.
            (Some(1), Some(revision)) => Err(CoreError::InvalidRevision {
                revision: revision.to_string(),
            }),
            (Some(1), None) => Ok(None),
            _ => Err(self.failed(&output)),
        }
    }

    /// The arguments of the listing of what differs from `commit`, the working
    /// tree against it: one record per file (`--raw -z`), followed by the diff if
    /// the request wants one. Paths are those below the project directory, written
    /// from there (`--relative`).
    fn diff_arguments(&self, commit: &str, request: &ChangedFiles) -> Vec<OsString> {
        let mut arguments = vec![
            "diff",
            "--raw",
            "-z",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "--submodule=short",
            "--find-renames",
            "--relative",
            "--src-prefix=a/",
            "--dst-prefix=b/",
        ];
        if request.diff {
            arguments.push("--patch");
        }
        // Told from where the history of the working tree left the revision, see
        // `ChangedFiles::since`. (The last commit is its own merge base.)
        if request.since.is_some() {
            arguments.push("--merge-base");
        }
        arguments.extend(["--end-of-options", commit, "--"]);
        arguments.into_iter().map(OsString::from).collect()
    }

    /// The arguments of the listing of the files below the project directory git
    /// has not been told about. Which of them are none of the project's is for
    /// the ignore rules to say, as far as the run respects and may read them; the
    /// scan of the run decides about each file again, by its own reading of them.
    fn untracked_arguments(&self, ignore_files: bool) -> Vec<OsString> {
        let rules = match (ignore_files, &self.confinement) {
            (false, _) => None,
            (true, None) => Some("--exclude-standard"),
            (true, Some(_)) => Some("--exclude-per-directory=.gitignore"),
        };
        ["ls-files", "--others", "-z"]
            .into_iter()
            .chain(rules)
            .chain(["--"])
            .map(OsString::from)
            .collect()
    }

    /// A failure of the question, about this project.
    fn failure(&self, message: String) -> CoreError {
        CoreError::Git {
            path: self.root.to_path_buf(),
            message,
        }
    }

    /// The failure a run of git that did not succeed stands for.
    fn failed(&self, output: &Output) -> CoreError {
        let said = String::from_utf8_lossy(&output.stderr);
        if said.contains("not a git repository") {
            return self.failure(format!("Not in a git repository: {}", self.root.display()));
        }
        let said: Vec<&str> = said
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .take(3)
            .collect();
        self.failure(match said.is_empty() {
            true => format!("git failed ({})", output.status),
            false => format!("git failed: {}", said.join(" ")),
        })
    }
}

/// A file of the listing of what differs from a commit.
#[derive(Debug, PartialEq, Eq)]
struct Tracked<'a> {
    /// The letter git has for what became of the file (`A`, `M`, `D`, `R`, ...).
    status: u8,
    /// Its name, as git writes it: from the project directory, with `/`.
    path: &'a [u8],
    /// The name it had before, if it was renamed.
    from: Option<&'a [u8]>,
    /// Its part of the diff.
    diff: Option<String>,
}

impl Tracked<'_> {
    /// What became of the file. A change of its type and a conflict that is not
    /// resolved yet are changes of its content; a copy is a new file.
    fn kind(&self) -> ChangeKind {
        match self.status {
            b'A' | b'C' => ChangeKind::Added,
            b'D' => ChangeKind::Deleted,
            b'R' => ChangeKind::Renamed,
            _ => ChangeKind::Modified,
        }
    }
}

/// What `git diff --raw -z [--patch]` has written: the files, each with its part
/// of the diff if there is one.
///
/// The parts of the diff are told apart by their first lines and belong to the
/// records in their order; nothing is read from the names in the diff, which git
/// writes for readers (quoted where they hold what a line cannot).
fn parse_tracked(output: &[u8], with_diff: bool) -> Result<Vec<Tracked<'_>>, String> {
    let (mut files, patch) = parse_raw(output)?;
    if !with_diff {
        return Ok(files);
    }
    let parts = split_patch(patch);
    // A path with a conflict has a record, and may have a second one that carries
    // its diff: such records have no part of their own.
    let with_a_part = |files: &[Tracked<'_>], unmerged: bool| {
        files
            .iter()
            .filter(|file| unmerged || file.status != b'U')
            .count()
    };
    let unmerged = match parts.len() {
        parts if parts == with_a_part(&files, true) => true,
        parts if parts == with_a_part(&files, false) => false,
        parts => return Err(format!("{} files and {parts} parts of a diff", files.len())),
    };
    let mut parts = parts.into_iter();
    for file in &mut files {
        if unmerged || file.status != b'U' {
            file.diff = parts.next().map(|part| decode_any_text(part.to_vec()));
        }
    }
    Ok(files)
}

/// The records of `git diff --raw -z`, and what follows them: the diff, if one was
/// asked for.
///
/// A record is `:<modes and objects> <status>`, a NUL byte, the name and a NUL
/// byte; a rename or a copy has two names, the one before first. The diff is set
/// off by one more NUL byte.
fn parse_raw(output: &[u8]) -> Result<(Vec<Tracked<'_>>, &[u8]), String> {
    fn field<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8], String> {
        let end = memchr::memchr(0, rest).ok_or("a record that does not end")?;
        let field = &rest[..end];
        *rest = &rest[end + 1..];
        Ok(field)
    }
    let mut rest = output;
    let mut files = Vec::new();
    while rest.first() == Some(&b':') {
        let record = field(&mut rest)?;
        let status = record
            .rsplit(|&byte| byte == b' ')
            .next()
            .and_then(|status| status.first().copied())
            .ok_or("a record without a status")?;
        let first = field(&mut rest)?;
        let (path, from) = match status {
            b'R' | b'C' => (field(&mut rest)?, Some(first)),
            _ => (first, None),
        };
        files.push(Tracked {
            status,
            path,
            from,
            diff: None,
        });
    }
    Ok((files, rest.strip_prefix(b"\0").unwrap_or(rest)))
}

/// What begins the part of one file in a diff of git. No other line of a diff
/// begins this way: a line of content begins with a space, `+`, `-` or `\`.
const DIFF_OF_A_FILE: &[u8] = b"diff --git ";

/// The parts of `patch`, one per file, each from its first line to the line before
/// the next.
fn split_patch(patch: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<usize> = Vec::new();
    if patch.starts_with(DIFF_OF_A_FILE) {
        starts.push(0);
    }
    starts.extend(
        memchr::memchr_iter(b'\n', patch)
            .map(|line_end| line_end + 1)
            .filter(|&start| patch[start..].starts_with(DIFF_OF_A_FILE)),
    );
    starts
        .iter()
        .enumerate()
        .map(|(index, &start)| {
            let end = starts.get(index + 1).copied().unwrap_or(patch.len());
            &patch[start..end]
        })
        .collect()
}

/// The names of a listing whose names end with a NUL byte.
fn names(listing: &[u8]) -> impl Iterator<Item = &[u8]> {
    listing
        .split(|&byte| byte == 0)
        .filter(|name| !name.is_empty())
}

/// The path git names with `name`, from the directory it was asked in: names with
/// `/` between them. `None` if it is anything else (absolute, with a `..` or an
/// empty name in it, as the name of a directory ends, or no text where paths are
/// text): what is no path below the project is no file of it.
fn path_of(name: &[u8]) -> Option<PathBuf> {
    let mut path = PathBuf::new();
    for part in name.split(|&byte| byte == b'/') {
        if part.is_empty() || part == b"." || part == b".." {
            return None;
        }
        path.push(name_of(part)?);
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

/// One name of a path as the platform holds it.
#[cfg(unix)]
fn name_of(part: &[u8]) -> Option<&std::ffi::OsStr> {
    use std::os::unix::ffi::OsStrExt;
    Some(std::ffi::OsStr::from_bytes(part))
}

/// One name of a path as the platform holds it: git writes names as UTF-8 there. A
/// name with what separates names or drives on the platform in it is none.
#[cfg(not(unix))]
fn name_of(part: &[u8]) -> Option<&std::ffi::OsStr> {
    let name = std::str::from_utf8(part).ok()?;
    (!name.contains(['\\', ':'])).then(|| std::ffi::OsStr::new(name))
}

#[cfg(test)]
mod tests;
