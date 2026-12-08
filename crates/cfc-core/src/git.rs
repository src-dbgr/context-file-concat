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
//!   one that resolves the revision, one that lists what differs from it, one that
//!   lists the files git has not been told about, and, when a document with the
//!   diff is built, one that writes the diff. One more hashes the binary files
//!   that may only have been touched, if there are any. (A run that keeps to its project
//!   asks two more questions first, see [`Confinement`].)
//! - **No shell, and nothing of the caller as an option.** The arguments are an
//!   array of this file's own words. The one text of a caller, the revision, must
//!   not begin with `-`, follows `--end-of-options`, and is handed on only as the
//!   commit git has resolved it to.
//! - **Paths as bytes.** Every listing is asked for with `-z` (names end with a
//!   NUL byte and are not quoted), and a name becomes a path of the project only
//!   if it is made of plain names: nothing absolute, no `..`.
//! - **Nothing is written.** The commands are ones that read (`rev-parse`, `diff`,
//!   `ls-files`, `config`, `version`). Of these `git diff` would bring the index
//!   up to date for files whose time stamp has changed and whose content has not,
//!   and write it: it is told not to (`diff.autoRefreshIndex`), and the files it
//!   then lists although nothing in them differs are told from the others by what
//!   git counts for them ([`parse_listing`]).
//! - **Nothing is fetched.** No transport is allowed to anyone
//!   (`protocol.*.allow`, set here for each by name, which outranks what a
//!   repository says about it): that is what keeps git from fetching the objects
//!   a partial clone lacks, with every git. A git that knows `GIT_NO_LAZY_FETCH`
//!   (2.45, and the later maintenance releases of older versions) does not even
//!   try.
//! - **The repository is the one the project lies in**, whatever the environment
//!   says (`GIT_DIR` and its kin are not passed on).
//!
//! **What a repository can still make git run.** A repository configures programs
//! for git to run. Those that are switched off for every run: hooks
//! (`core.hooksPath`), the file system monitor, external diffs, text conversions,
//! the pager; there is no prompt, and no submodule is entered. One kind is left
//! to a run that reads wherever it is led (the command line tool, on the
//! repository of its user): the **filters** of the repository (`filter.<name>.clean`
//! and `.process`, which `.gitattributes` assigns to files; git-lfs is one), which
//! git runs to compare a file of the working tree with what it has recorded.
//! Without them the diff of such a file would be wrong, and they are what every
//! `git status` in that repository runs. A run that keeps to its project
//! ([`Concat::keep_to_project`](crate::Concat::keep_to_project): the paths of
//! its caller are written by a program) runs none of them: see [`Confinement`].
//!
//! What git answers is parsed by pure functions ([`parse_listing`], [`header`],
//! [`path_of`], [`wanted_parts`]), tested without a process.

use crate::changes::{
    Change, ChangeKind, ChangeQuery, ChangeSet, ChangedFiles, Changes, DiffQuery, KeepWithin,
};
use crate::file_handler::decode_any_text;
use crate::ignore_files::usual_form;
use crate::{vcs, CancellationToken, CoreError, Place};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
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

/// What git reads in the place of a file that is to say nothing, and where it
/// finds no hook. Git for Windows knows the name as well.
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

/// The transports git knows by name. None is allowed: nothing is to be fetched,
/// and a repository can name a program as a transport (`ext::`).
const TRANSPORTS: [&str; 9] = [
    "ext", "fd", "file", "ftp", "ftps", "git", "http", "https", "ssh",
];

/// Where git is told to look for hooks, so that it finds none: this program, a
/// file, below which there is nothing on any platform. (A name like `/dev/null`
/// is a path only where there is such a thing.) Should the program not know where
/// it is, the name that is nothing where it is one.
fn no_hooks() -> OsString {
    std::env::current_exe()
        .ok()
        .filter(|program| program.is_file())
        .map_or_else(|| OsString::from(NO_FILE), OsString::from)
}

/// The oldest git a run that keeps to its project asks: the first that can be
/// told where the configuration of the user is, and so that there is none
/// (`GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`). An older one would read it
/// whatever it is told. (Every run needs 2.30, for `git diff --merge-base` and
/// `--end-of-options` of `git rev-parse`: an older git fails by itself.)
const OLDEST_FOR_A_CONFINED_RUN: (u32, u32) = (2, 32);

/// The first git that can be told where to read the attributes of files from
/// (`--attr-source`).
const FIRST_WITH_A_SOURCE_OF_ATTRIBUTES: (u32, u32) = (2, 40);

/// The tree without entries, by the length of the object names of a repository
/// (SHA-1, SHA-256): where git is told to read the attributes of files from, so
/// that it reads none.
fn empty_tree(commit: &str) -> &'static str {
    match commit.len() {
        64 => "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
        _ => "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
    }
}

/// The changes of the project of `query` that `request` asks for, as git tells
/// them.
///
/// Fails with [`CoreError::InvalidRevision`] if the revision of the request names
/// no commit (or one whose history has nothing in common with that of the working
/// tree), with [`CoreError::Git`] if git cannot be started, if the project lies in
/// no repository (or, for a run that keeps to its project, in none that begins
/// where it may read), or if git fails, and with [`CoreError::Cancelled`].
pub(crate) fn changes(
    query: &ChangeQuery<'_>,
    request: &ChangedFiles,
) -> Result<Changes, CoreError> {
    if let Some(revision) = &request.since {
        if !may_be_a_revision(revision) {
            return Err(CoreError::InvalidRevision {
                revision: revision.clone(),
            });
        }
    }
    let cancel = query.cancel;
    let mut git = Git::asked_by(query)?;
    let commit = git.commit(request.since.as_deref(), cancel)?;
    if let (Some(_), Some(commit)) = (&git.confinement, &commit) {
        if git.version >= Some(FIRST_WITH_A_SOURCE_OF_ATTRIBUTES) {
            git.attributes_from = Some(empty_tree(commit));
        }
    }
    let told_from_the_merge_base = request.since.is_some();

    let mut set = ChangeSet::new();
    // The first line of the part a file has in the diff, for the files git can
    // compare.
    let mut headers: HashMap<Vec<u8>, PathBuf> = HashMap::new();
    match &commit {
        Some(commit) => {
            let listing = git.listing(commit, request.since.as_deref(), cancel)?;
            let mut tracked = parse_listing(&listing).map_err(|problem| {
                git.failure(format!("git diff answered unexpectedly: {problem}"))
            })?;
            git.without_the_untouched(&mut tracked, cancel)?;
            for file in tracked {
                // A name that is no path of the project names no file of it.
                let Some(path) = path_of(file.path).map(|path| git.root.join(path)) else {
                    continue;
                };
                let renamed_from = match file.kind() {
                    ChangeKind::Renamed => {
                        file.from.and_then(path_of).map(|from| git.root.join(from))
                    }
                    _ => None,
                };
                headers.insert(
                    header(file.from.unwrap_or(file.path), file.path),
                    path.clone(),
                );
                set.insert(
                    path,
                    Change {
                        kind: file.kind(),
                        renamed_from,
                    },
                );
            }
            // What git could not compare for being no file has changed: it was
            // one. It has no part in a diff, and the scan says what it is.
            for path in git.aside.iter().filter_map(|name| path_of(name)) {
                set.insert(git.root.join(path), new_file(ChangeKind::Modified));
            }
        }
        // A repository without a commit: everything git has been told about is new,
        // and there is nothing to compare it with.
        None => {
            let listed = git.read(&words(&["ls-files", "--cached", "-z", "--"]), cancel)?;
            for path in names(&listed).filter_map(path_of) {
                set.insert(git.root.join(path), new_file(ChangeKind::Added));
            }
        }
    }
    // After the tracked ones: a file git does not track any more and that is still
    // there is a file of the project, not one that is gone.
    let untracked = git.read(&git.untracked_arguments(query.ignore_files), cancel)?;
    for path in names(&untracked).filter_map(path_of) {
        set.insert(git.root.join(path), new_file(ChangeKind::Untracked));
    }
    headers.retain(|_, path| {
        set.get(path)
            .is_some_and(|change| change.kind != ChangeKind::Untracked)
    });

    let diff = match (request.diff, commit) {
        (true, Some(commit)) => Some(Box::new(move |query: &DiffQuery<'_>| {
            git.diff(&commit, told_from_the_merge_base, &headers, query)
        }) as crate::changes::DiffSource),
        _ => None,
    };
    Ok(Changes { set, diff })
}

/// The change of a file that was not there before.
fn new_file(kind: ChangeKind) -> Change {
    Change {
        kind,
        renamed_from: None,
    }
}

/// `words` as the arguments of a command.
fn words(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

/// `true` if `revision` may be handed to git as the name of a revision: it is not
/// empty, cannot be taken for an option, and holds no control character (no name
/// of a revision does).
fn may_be_a_revision(revision: &str) -> bool {
    !revision.is_empty() && !revision.starts_with('-') && !revision.chars().any(char::is_control)
}

/// What keeps git where a run that keeps to its project may read, and from
/// running what the repository names.
///
/// Such a run reads nothing outside of its project but the ignore files above it
/// inside the directories its caller names, and its paths are written by a
/// program. Git, left alone, looks for a repository in every directory above the
/// project, reads the configuration and the ignore rules of the user, and runs
/// the filters the repository configures. So for such a run:
///
/// - The repository is found here, not by git: the nearest directory, from the
///   project upwards and no further than the run may read, that has a `.git`
///   entry. That entry has to be a directory: the file a worktree or a submodule
///   has in its place names a repository somewhere else.
/// - Git is kept from looking further up (`GIT_CEILING_DIRECTORIES`), in case what
///   was found is no repository after all, and the working tree is that directory
///   whatever the repository says (`GIT_WORK_TREE`, which outranks
///   `core.worktree`).
/// - Git reads neither the configuration of the user nor that of the system, and
///   no ignore rules and attributes from outside the working tree: of the ignore
///   rules only the `.gitignore` files decide which new files are listed.
/// - **No filter is run.** The filters the repository configures are asked for
///   (`git config`, which runs nothing) and each is switched off by name
///   ([`overriding`]): that is what keeps them from running, with every
///   git. A git that can be told so (2.40 and newer) also reads the attributes
///   of files, which assign the filters, from the empty tree instead of the
///   working tree (`--attr-source`). A file that a filter would have changed is
///   compared as it is.
/// - **No transport the repository allows.** Every transport is refused by every
///   run; a repository can allow one of its own (`protocol.<name>.allow`), which
///   would outrank the refusal of all. Those are asked for with the filters and
///   refused by name as well.
/// - Git has to be 2.32 or newer: the first that reads no configuration of the
///   user when it is told so.
///
/// What is left to the configuration *inside* the repository: it can name further
/// object stores (`objects/info/alternates`) and include further files of
/// configuration. Whoever can write there can make git read elsewhere; see
/// docs/mcp.md.
struct Confinement {
    /// The directory above the repository, which git must not search; `None` if
    /// the repository is a root of the file system.
    ceiling: Option<PathBuf>,
    /// The directory of the repository: its working tree.
    work_tree: PathBuf,
}

impl Confinement {
    /// The confinement of a run on the project at `root` that may read above it
    /// where `may_be_read` says so.
    fn of(root: &Path, may_be_read: impl Fn(&Path) -> bool) -> Result<Self, CoreError> {
        let resolved = root
            .canonicalize()
            .map_err(|error| CoreError::io(root, &error))?;
        for (level, directory) in resolved.ancestors().enumerate() {
            if level > 0 && !may_be_read(directory) {
                break;
            }
            match vcs::git_directory(directory).symlink_metadata() {
                Ok(entry) if entry.is_dir() => {
                    return Ok(Self {
                        ceiling: directory.parent().map(usual_form),
                        work_tree: usual_form(directory),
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
struct Git {
    /// The project directory: where git is run.
    root: PathBuf,
    /// `Some` for a run that keeps to its project.
    confinement: Option<Confinement>,
    /// The settings that switch off the filters of the repository and refuse the
    /// transports it allows, for a run that keeps to its project
    /// ([`overriding`]).
    overrides: Vec<String>,
    /// The tree git reads the attributes of files from, for a run that keeps to
    /// its project and a git that can be told: the empty one.
    attributes_from: Option<&'static str>,
    /// The version of git, for a run that keeps to its project (no other asks).
    version: Option<(u32, u32)>,
    /// The tracked files git cannot compare because what is in their place is
    /// neither a file nor a link (a FIFO, a socket, a device), as git names
    /// them: left out of every comparison, and left to the scan
    /// ([`Git::listing`]).
    aside: Vec<Vec<u8>>,
}

/// What a run of git has left.
struct Finished<T> {
    status: ExitStatus,
    /// What was made of what git wrote.
    answer: T,
    stderr: Vec<u8>,
}

impl Git {
    /// Git for the project of `query`: for a run that keeps to its project, with
    /// what keeps git there ([`Confinement`]).
    fn asked_by(query: &ChangeQuery<'_>) -> Result<Self, CoreError> {
        let confinement = match query.keep_within {
            KeepWithin::Anywhere => None,
            KeepWithin::Project => Some(Confinement::of(query.root, |_| false)?),
            KeepWithin::Directories(readable) => Some(Confinement::of(query.root, |directory| {
                matches!(readable.locate(directory), Place::Inside(_))
            })?),
        };
        let mut git = Self {
            root: query.root.to_path_buf(),
            confinement,
            overrides: Vec::new(),
            attributes_from: None,
            version: None,
            aside: Vec::new(),
        };
        if git.confinement.is_some() {
            let version = git.version(query.cancel)?;
            git.version = Some(version);
            if version < OLDEST_FOR_A_CONFINED_RUN {
                let (major, minor) = OLDEST_FOR_A_CONFINED_RUN;
                return Err(git.failure(format!(
                    "git {major}.{minor} or newer is needed to tell what has changed where \
                     this run may read; this is git {}.{}",
                    version.0, version.1
                )));
            }
            let configured = git.run(
                &words(&[
                    "config",
                    "-z",
                    "--name-only",
                    "--get-regexp",
                    NAMES_PROGRAMS,
                ]),
                query.cancel,
                everything,
            )?;
            git.overrides = match configured.status.code() {
                Some(0) => overriding(&configured.answer).map_err(|name| {
                    git.failure(format!(
                        "The repository configures a filter or a transport that cannot be \
                         switched off by its name: {name}"
                    ))
                })?,
                // Nothing matches: there is none.
                Some(1) => Vec::new(),
                _ => return Err(git.failed(&configured.stderr, configured.status)),
            };
        }
        Ok(git)
    }

    /// The command every question begins with: git in the project directory, with
    /// what makes it answer the same whoever asks, write nothing, fetch nothing
    /// and run as little as it can be told to.
    fn command(&self) -> Command {
        let mut command = Command::new(GIT);
        command
            .current_dir(&self.root)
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
        // The tests answer the same on every machine: whatever its user has
        // configured for git is not asked.
        #[cfg(test)]
        command
            .env("GIT_CONFIG_GLOBAL", NO_FILE)
            .env("GIT_CONFIG_SYSTEM", NO_FILE)
            .env("GIT_CONFIG_NOSYSTEM", "1");
        command.args(["--no-pager", "--no-optional-locks"]);
        // No hook: git runs one where it writes the index.
        let mut hooks = OsString::from("core.hooksPath=");
        hooks.push(no_hooks());
        command.arg("-c").arg(hooks);
        let mut set = |setting: &str| {
            command.args(["-c", setting]);
        };
        set("core.quotePath=false");
        // No program that watches the files. Empty, not `false`: to a git before
        // 2.36 the value is the program, and `false` is one.
        set("core.fsmonitor=");
        // And it does not write the index, see `parse_listing`.
        set("diff.autoRefreshIndex=false");
        // A directory of the project that looks like a repository is none.
        set("safe.bareRepository=explicit");
        // A setting for one transport outranks what the repository says about it.
        set("protocol.allow=never");
        for transport in TRANSPORTS {
            set(&format!("protocol.{transport}.allow=never"));
        }
        if let Some(confinement) = &self.confinement {
            set(&format!("core.excludesFile={NO_FILE}"));
            set(&format!("core.attributesFile={NO_FILE}"));
            for setting in &self.overrides {
                set(setting);
            }
            if let Some(tree) = self.attributes_from {
                command.arg(format!("--attr-source={tree}"));
            }
            command
                .env("GIT_CONFIG_GLOBAL", NO_FILE)
                .env("GIT_CONFIG_SYSTEM", NO_FILE)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_WORK_TREE", &confinement.work_tree);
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

    /// Runs git with `arguments` to its end, or until the question is cancelled or
    /// `consume`, which is handed what git writes while it writes it, fails: git
    /// is ended then, and the failure returned.
    fn run<T: Send>(
        &self,
        arguments: &[OsString],
        cancel: &CancellationToken,
        consume: impl FnOnce(&mut dyn BufRead) -> Result<T, CoreError> + Send,
    ) -> Result<Finished<T>, CoreError> {
        self.run_fed(arguments, &[], cancel, consume)
    }

    /// [`run`](Self::run), with `input` for git to read, if there is any.
    fn run_fed<T: Send>(
        &self,
        arguments: &[OsString],
        input: &[u8],
        cancel: &CancellationToken,
        consume: impl FnOnce(&mut dyn BufRead) -> Result<T, CoreError> + Send,
    ) -> Result<Finished<T>, CoreError> {
        let mut command = self.command();
        command.args(arguments);
        if !input.is_empty() {
            command.stdin(Stdio::piped());
        }
        let mut child = command.spawn().map_err(|error| {
            self.failure(format!(
                "git is needed to tell what has changed and could not be started ({error}): \
                 is it installed and on the PATH?"
            ))
        })?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        let stdin = child.stdin.take();
        let end = |child: &mut std::process::Child| {
            let _ = child.kill();
            let _ = child.wait();
        };
        thread::scope(|scope| {
            // Both pipes are emptied while git runs, so that it never waits for a
            // reader. The thread that reads what git answers says when it is
            // through: git is at its end then, or its answer is not wanted any more
            // (the pipe is closed with the thread).
            let (through, answered) = mpsc::channel::<()>();
            if let Some(mut stdin) = stdin {
                // Written beside the reading, and closed when all of it is written.
                // Without the thread git reads nothing, and says so by failing.
                let _ = thread::Builder::new().spawn_scoped(scope, move || {
                    use std::io::Write;
                    let _ = stdin.write_all(input);
                });
            }
            let reading = thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let _through = through;
                    match stdout {
                        Some(stdout) => consume(&mut BufReader::new(stdout)),
                        None => consume(&mut std::io::empty()),
                    }
                })
                .and_then(|answer| {
                    let said = thread::Builder::new().spawn_scoped(scope, move || {
                        let mut bytes = Vec::new();
                        if let Some(mut stderr) = stderr {
                            // What was read before a failure is what there is.
                            let _ = stderr.read_to_end(&mut bytes);
                        }
                        bytes
                    })?;
                    Ok((answer, said))
                });
            let (answer, said) = match reading {
                Ok(threads) => threads,
                Err(error) => {
                    end(&mut child);
                    return Err(CoreError::worker_failed(format!(
                        "no thread to read git with: {error}"
                    )));
                }
            };
            // Until git has answered, the question can be cancelled.
            while let Err(mpsc::RecvTimeoutError::Timeout) = answered.recv_timeout(PATIENCE) {
                if cancel.is_cancelled() {
                    end(&mut child);
                    return Err(CoreError::Cancelled);
                }
            }
            let panicked = |_| CoreError::worker_failed("the thread that read git panicked");
            let answer = match answer.join().map_err(panicked) {
                Ok(Ok(answer)) => answer,
                Ok(Err(error)) | Err(error) => {
                    end(&mut child);
                    return Err(error);
                }
            };
            // It has closed its output and is about to end, or has ended.
            let mut pause = Duration::from_micros(200);
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break status,
                    Ok(None) => {}
                    Err(error) => {
                        end(&mut child);
                        return Err(self.failure(format!("git could not be waited for: {error}")));
                    }
                }
                if cancel.is_cancelled() {
                    end(&mut child);
                    return Err(CoreError::Cancelled);
                }
                thread::sleep(pause);
                pause = (pause * 2).min(PATIENCE);
            };
            Ok(Finished {
                status,
                answer,
                stderr: said.join().map_err(panicked)?,
            })
        })
    }

    /// What git writes for `arguments`; a failure of git is one of the question.
    fn read(
        &self,
        arguments: &[OsString],
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, CoreError> {
        let finished = self.run(arguments, cancel, everything)?;
        match finished.status.success() {
            true => Ok(finished.answer),
            false => Err(self.failed(&finished.stderr, finished.status)),
        }
    }

    /// The version of git: its first two numbers.
    fn version(&self, cancel: &CancellationToken) -> Result<(u32, u32), CoreError> {
        let written = self.read(&words(&["version"]), cancel)?;
        version_of(&String::from_utf8_lossy(&written)).ok_or_else(|| {
            self.failure(format!(
                "git does not say which version it is: {}",
                String::from_utf8_lossy(&written).trim()
            ))
        })
    }

    /// The commit `revision` names (`None`: the last one, `HEAD`), as git writes
    /// it. `Ok(None)` if the repository has no commit yet.
    fn commit(
        &self,
        revision: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, CoreError> {
        let named = format!("{}^{{commit}}", revision.unwrap_or("HEAD"));
        let finished = self.run(
            &words(&[
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &named,
            ]),
            cancel,
            everything,
        )?;
        let commit = String::from_utf8_lossy(&finished.answer).trim().to_string();
        let is_a_commit =
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
        match (finished.status.code(), revision) {
            (Some(0), _) if is_a_commit => Ok(Some(commit)),
            // Quietly: there is a repository, and the name is none of a commit in it.
            (Some(1), Some(revision)) => Err(CoreError::InvalidRevision {
                revision: revision.to_string(),
            }),
            (Some(1), None) => Ok(None),
            _ => Err(self.failed(&finished.stderr, finished.status)),
        }
    }

    /// What every comparison of the working tree with a commit is asked with:
    /// paths below the project directory, written from there (`--relative`), and
    /// nothing a repository or a user configures for a diff.
    ///
    /// The files that were set aside ([`Git::listing`]) are no part of it: each is
    /// named as a path to leave out, taken as it is written.
    fn comparison(
        &self,
        format: &[&'static str],
        commit: &str,
        told_from_the_merge_base: bool,
    ) -> Vec<OsString> {
        let mut arguments = vec!["diff"];
        arguments.extend(format);
        arguments.extend([
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=all",
            "--find-renames",
            "--relative",
        ]);
        // Told from where the history of the working tree left the revision, see
        // `ChangedFiles::since`.
        if told_from_the_merge_base {
            arguments.push("--merge-base");
        }
        arguments.extend(["--end-of-options", commit, "--"]);
        let mut arguments = words(&arguments);
        if !self.aside.is_empty() {
            arguments.push(OsString::from("."));
            arguments.extend(self.aside.iter().filter_map(|name| {
                let mut left_out = OsString::from(":(exclude,literal)");
                // As it is written there, with `/` on every platform.
                path_of(name)?;
                left_out.push(name_of(name)?);
                Some(left_out)
            }));
        }
        arguments
    }

    /// The listing of what differs from `commit`, the working tree against it: one
    /// record per file, and what git counts for each ([`parse_listing`]). `since`
    /// is the revision the commit was named by, if it was named.
    ///
    /// Git compares files and links, and gives up on the whole comparison where
    /// something else lies in the place of a file it tracks (a FIFO, a socket, a
    /// device: `unsupported file type`). A project that is not trusted can hold
    /// one, and a run that keeps to its project is not to fail for it: it does
    /// not open such an entry, and says so (`SkipReason::SpecialFile`). So for
    /// such a run the entries of that kind among the files git lists are set
    /// aside ([`Git::aside`]) and the comparison is asked again without them;
    /// [`changes`] names them as modified, and what they are is for the scan to
    /// say. A run that reads wherever it is led would open them, and keeps the
    /// failure of git.
    fn listing(
        &mut self,
        commit: &str,
        since: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, CoreError> {
        let format = ["--raw", "--no-abbrev", "--numstat", "-z"];
        let arguments = self.comparison(&format, commit, since.is_some());
        let mut finished = self.run(&arguments, cancel, everything)?;
        if finished.status.success() {
            return Ok(finished.answer);
        }
        let gave_up_on_a_file = String::from_utf8_lossy(&finished.stderr).contains(NO_FILE_TYPE);
        if self.confinement.is_some() && gave_up_on_a_file {
            // The records alone are written without a file being read.
            let records = ["--raw", "--no-abbrev", "-z"];
            let arguments = self.comparison(&records, commit, since.is_some());
            let listed = self.run(&arguments, cancel, everything)?;
            if listed.status.success() {
                self.aside = recorded_names(&listed.answer)
                    .filter(|name| {
                        path_of(name).is_some_and(|path| is_special(&self.root.join(path)))
                    })
                    .map(<[u8]>::to_vec)
                    .collect();
            }
            if !self.aside.is_empty() {
                let arguments = self.comparison(&format, commit, since.is_some());
                finished = self.run(&arguments, cancel, everything)?;
                if finished.status.success() {
                    return Ok(finished.answer);
                }
            }
        }
        // A revision whose history has nothing in common with that of the working
        // tree: there is no point the changes could be told from.
        match since {
            Some(revision)
                if String::from_utf8_lossy(&finished.stderr).contains("no merge base") =>
            {
                Err(CoreError::InvalidRevision {
                    revision: revision.to_string(),
                })
            }
            _ => Err(self.failed(&finished.stderr, finished.status)),
        }
    }

    /// Takes out of `files` those that [`parse_listing`] could not tell to have
    /// changed and that have not: binary files that are listed as modified, for
    /// which git has a count whatever is in them. Git is asked what each of them
    /// would be recorded as now, all of them in one process, and a file that would
    /// be recorded as what it was has not changed. No process if there is no
    /// such file.
    ///
    /// The files are hashed as the comparison reads them: by a run that reads
    /// wherever it is led with the filters of the repository, by one that keeps
    /// to its project without any. A question git cannot answer (a file is gone
    /// since it was listed) leaves the files listed.
    fn without_the_untouched(
        &self,
        files: &mut Vec<Tracked<'_>>,
        cancel: &CancellationToken,
    ) -> Result<(), CoreError> {
        let mut names = Vec::new();
        for file in files.iter().filter(|file| file.unchanged_if.is_some()) {
            c_quoted(b"", file.path, &mut names);
            names.push(b'\n');
        }
        if names.is_empty() {
            return Ok(());
        }
        let arguments: &[&str] = match self.confinement {
            Some(_) => &["hash-object", "--no-filters", "--stdin-paths"],
            None => &["hash-object", "--stdin-paths"],
        };
        let finished = self.run_fed(&words(arguments), &names, cancel, everything)?;
        if !finished.status.success() {
            return Ok(());
        }
        let mut recorded_now = finished
            .answer
            .split(|&byte| byte == b'\n')
            .map(|object| object.strip_suffix(b"\r").unwrap_or(object));
        // One object per name, in the order of the names.
        files.retain(|file| match file.unchanged_if {
            Some(recorded) => recorded_now.next() != Some(recorded),
            None => true,
        });
        Ok(())
    }

    /// The diff of the wanted files of `query`, each by its path: the parts of
    /// what git writes that begin with one of `headers`, read while git writes
    /// them. The parts of other files are passed over, and beyond the limit of the
    /// query nothing more is read.
    fn diff(
        &self,
        commit: &str,
        told_from_the_merge_base: bool,
        headers: &HashMap<Vec<u8>, PathBuf>,
        query: &DiffQuery<'_>,
    ) -> Result<HashMap<PathBuf, String>, CoreError> {
        let wanted: HashMap<&[u8], &PathBuf> = headers
            .iter()
            .filter(|(_, path)| query.wanted.contains(*path))
            .map(|(header, path)| (header.as_slice(), path))
            .collect();
        if wanted.is_empty() {
            return Ok(HashMap::new());
        }
        let arguments = self.comparison(
            &[
                "--patch",
                "--submodule=short",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ],
            commit,
            told_from_the_merge_base,
        );
        let limit = query.limit;
        let finished = self.run(&arguments, query.cancel, |written| {
            wanted_parts(written, &wanted, limit)
        })?;
        if !finished.status.success() {
            return Err(self.failed(&finished.stderr, finished.status));
        }
        Ok(finished
            .answer
            .into_iter()
            .map(|(path, part)| (path.clone(), decode_any_text(part)))
            .collect())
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
            path: self.root.clone(),
            message,
        }
    }

    /// The failure a run of git that did not succeed stands for, by what it said.
    fn failed(&self, said: &[u8], status: ExitStatus) -> CoreError {
        let said = String::from_utf8_lossy(said);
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
            true => format!("git failed ({status})"),
            false => format!("git failed: {}", said.join(" ")),
        })
    }
}

/// What git says, in the language it is asked in, when it gives up on a
/// comparison because the entry in the place of a tracked file is neither a file
/// nor a link.
const NO_FILE_TYPE: &str = "unsupported file type";

/// `true` if the entry at `path` is neither a file nor a directory nor a link:
/// a FIFO, a socket, a device. Asked of the entry itself; nothing is opened.
fn is_special(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|entry| {
        let kind = entry.file_type();
        !kind.is_file() && !kind.is_dir() && !kind.is_symlink()
    })
}

/// The names of the records of `git diff --raw -z`, as git writes them: of a
/// file that was renamed or copied the name it has now.
fn recorded_names(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut fields = output.split(|&byte| byte == 0);
    std::iter::from_fn(move || {
        let record = fields.next().filter(|record| record.starts_with(b":"))?;
        let status = record.rsplit(|&byte| byte == b' ').next()?.first().copied();
        let first = fields.next()?;
        match status {
            Some(b'R' | b'C') => fields.next(),
            _ => Some(first),
        }
    })
}

/// Everything git writes.
fn everything(written: &mut dyn BufRead) -> Result<Vec<u8>, CoreError> {
    let mut bytes = Vec::new();
    // What was read before a failure is what there is.
    let _ = written.read_to_end(&mut bytes);
    Ok(bytes)
}

/// The first two numbers of what `git version` writes (`git version 2.45.1`).
fn version_of(written: &str) -> Option<(u32, u32)> {
    let mut numbers = written
        .trim()
        .strip_prefix("git version ")?
        .split('.')
        .map(|number| number.parse::<u32>().ok());
    Some((numbers.next()??, numbers.next()??))
}

/// What the configuration of a repository is asked for, by a run that keeps to its
/// project: the names of its settings about filters and about transports.
const NAMES_PROGRAMS: &str = r"^(filter|protocol)\.";

/// The settings that take back what the settings `configured` names would let git
/// run (what `git config -z --name-only --get-regexp` writes for
/// [`NAMES_PROGRAMS`]: names, each followed by a NUL byte):
///
/// - For every filter (`filter.<name>.<setting>`): no program to clean a file
///   with, none to convert it back, no process that does both, and no demand
///   that there be one.
/// - For every transport the repository says something about
///   (`protocol.<name>.allow`): that it is not allowed. A transport is a program
///   (`git-remote-<name>`, whatever is found under that name), and the ones
///   git knows by itself ([`TRANSPORTS`]) are not all there can be. A transport
///   nobody says anything about is not allowed either (`protocol.allow`, which a
///   setting for one transport outranks: hence these).
///
/// A setting is handed to git as `name=value`, so a filter or a transport whose
/// name holds a `=` or what is no text cannot be named this way: it is returned
/// as the error, and its repository is one git is not asked about.
fn overriding(configured: &[u8]) -> Result<Vec<String>, String> {
    let (mut filters, mut transports): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
    for setting in names(configured) {
        let unnamable = || String::from_utf8_lossy(setting).into_owned();
        let setting = std::str::from_utf8(setting).map_err(|_| unnamable())?;
        let (about, rest) = match setting.split_once('.') {
            Some(("filter", rest)) => (&mut filters, rest),
            Some(("protocol", rest)) => (&mut transports, rest),
            _ => continue,
        };
        // `protocol.allow` is about no transport in particular.
        let Some((name, _)) = rest.rsplit_once('.') else {
            continue;
        };
        if name.contains('=') || name.chars().any(char::is_control) {
            return Err(unnamable());
        }
        if !about.contains(&name) {
            about.push(name);
        }
    }
    let filters = filters.iter().flat_map(|name| {
        [
            format!("filter.{name}.clean="),
            format!("filter.{name}.smudge="),
            format!("filter.{name}.process="),
            format!("filter.{name}.required=false"),
        ]
    });
    let transports = transports
        .iter()
        .map(|name| format!("protocol.{name}.allow=never"));
    Ok(filters.chain(transports).collect())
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
    /// For a file the listing cannot tell to have changed (a binary file that is
    /// listed as modified): the object it was recorded as. It has changed unless
    /// it would be recorded as that again.
    unchanged_if: Option<&'a [u8]>,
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

/// What `git diff --raw --numstat -z` has written: the files that differ.
///
/// The records come first, one per file: `:<mode> <mode> <object> <object>
/// <status>`, a NUL byte, the name and a NUL byte; a rename or a copy has two
/// names, the one before first. Then what git counts for each file whose content
/// it has compared: `<added>\t<deleted>\t<name>` and a NUL byte (for a rename
/// `<added>\t<deleted>\t`, a NUL byte, and the two names).
///
/// Git is told not to bring the index up to date (it would write it), so it has a
/// record for every file whose time stamp differs from the one the index knows,
/// also where the content is what it was. Those are told by the count: git has
/// none for a file that is listed as modified and in which nothing differs, mode
/// included. Such a record is no change and is left out. A binary file is not
/// compared line by line and has a count whatever is in it: for one that is listed
/// as modified the listing cannot tell, and says so ([`Tracked::unchanged_if`]).
fn parse_listing(output: &[u8]) -> Result<Vec<Tracked<'_>>, String> {
    fn field<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8], String> {
        let end = memchr::memchr(0, rest).ok_or("a record that does not end")?;
        let field = &rest[..end];
        *rest = &rest[end + 1..];
        Ok(field)
    }
    let mut rest = output;
    // The records, each with whether it could be one of a file in which nothing
    // differs: listed as modified, with the mode it had. And with the object it
    // was recorded as, if git has not said what it is now (it does not, for a
    // file it has not hashed) and it is a file (what a link is recorded as is
    // where it leads, not what is there).
    let mut files: Vec<(Tracked<'_>, bool, Option<&[u8]>)> = Vec::new();
    while rest.first() == Some(&b':') {
        let record = field(&mut rest)?;
        let mut words = record[1..].split(|&byte| byte == b' ');
        let (before, after) = (words.next(), words.next());
        let (recorded, now) = (words.next(), words.next());
        let status = words
            .next()
            .and_then(|status| status.first().copied())
            .ok_or("a record without a status")?;
        let first = field(&mut rest)?;
        let (path, from) = match status {
            b'R' | b'C' => (field(&mut rest)?, Some(first)),
            _ => (first, None),
        };
        let may_be_the_same = status == b'M' && before.is_some() && before == after;
        let not_hashed = now.is_some_and(|now| now.iter().all(|&digit| digit == b'0'));
        let recorded = recorded.filter(|_| not_hashed && before != Some(b"120000"));
        let file = Tracked {
            status,
            path,
            from,
            unchanged_if: None,
        };
        files.push((file, may_be_the_same, recorded));
    }
    // The files git has a count for, each with whether the count is that of a
    // binary file, which is none (`-`).
    let mut counted: HashMap<&[u8], bool> = HashMap::new();
    while rest
        .first()
        .is_some_and(|byte| byte.is_ascii_digit() || *byte == b'-')
    {
        let count = field(&mut rest)?;
        let binary = count.starts_with(b"-");
        let name = count
            .splitn(3, |&byte| byte == b'\t')
            .nth(2)
            .ok_or("a count without a name")?;
        match name.is_empty() {
            // A rename: the two names follow, and it is listed whatever its count.
            true => {
                field(&mut rest)?;
                counted.insert(field(&mut rest)?, binary);
            }
            false => {
                counted.insert(name, binary);
            }
        }
    }
    if !rest.is_empty() {
        return Err("what follows the listing is none of it".to_string());
    }
    Ok(files
        .into_iter()
        .filter_map(|(mut file, may_be_the_same, recorded)| {
            if !may_be_the_same {
                return Some(file);
            }
            // Counted as a binary file: whether it has changed is yet to be told.
            if *counted.get(file.path)? {
                file.unchanged_if = recorded;
            }
            Some(file)
        })
        .collect())
}

/// What begins the part of one file in a diff of git. No other line of a diff
/// begins this way: a line of content begins with a space, `+`, `-` or `\`.
const DIFF_OF_A_FILE: &[u8] = b"diff --git ";

/// What git writes into a diff for a path with a conflict that is not resolved,
/// beside the part of the file: a line that is none of any part.
const UNMERGED: &[u8] = b"* Unmerged path ";

/// The first line of the part a file has in a diff of git that is asked for the
/// prefixes `a/` and `b/`: `diff --git a/<before> b/<after>`, without its line
/// end. `before` and `after` are the names git lists the file by.
///
/// Git writes a name as it is, unless it holds what a line cannot (a control
/// character) or what its quoting is written with (`"`, `\`): then the name is
/// put in double quotes with its prefix, and such bytes are escaped as C writes
/// them. (Bytes beyond ASCII are left alone: git is asked not to quote them.)
fn header(before: &[u8], after: &[u8]) -> Vec<u8> {
    let mut line = DIFF_OF_A_FILE.to_vec();
    c_quoted(b"a/", before, &mut line);
    line.push(b' ');
    c_quoted(b"b/", after, &mut line);
    line
}

/// Appends `name` behind `prefix` to `line` as git writes a name where it is one
/// of a line, and as it reads one there: as it is, or in double quotes (with its
/// prefix) if it holds a control character, `"` or `\`.
fn c_quoted(prefix: &[u8], name: &[u8], line: &mut Vec<u8>) {
    let plain = |byte: &u8| *byte >= 0x20 && *byte != 0x7f && *byte != b'"' && *byte != b'\\';
    if name.iter().all(plain) {
        line.extend_from_slice(prefix);
        line.extend_from_slice(name);
        return;
    }
    line.push(b'"');
    line.extend_from_slice(prefix);
    for &byte in name {
        match byte {
            0x07 => line.extend_from_slice(b"\\a"),
            0x08 => line.extend_from_slice(b"\\b"),
            b'\t' => line.extend_from_slice(b"\\t"),
            b'\n' => line.extend_from_slice(b"\\n"),
            0x0b => line.extend_from_slice(b"\\v"),
            0x0c => line.extend_from_slice(b"\\f"),
            b'\r' => line.extend_from_slice(b"\\r"),
            b'"' => line.extend_from_slice(b"\\\""),
            b'\\' => line.extend_from_slice(b"\\\\"),
            byte if plain(&byte) => line.push(byte),
            byte => line.extend_from_slice(format!("\\{byte:03o}").as_bytes()),
        }
    }
    line.push(b'"');
}

/// The most of a line of a diff that is read at once: a line may be as long as a
/// file.
const PIECE_OF_A_LINE: u64 = 64 * 1024;

/// Reads a diff of git from `written` and keeps the parts whose first line is one
/// of `wanted`, each for the file that line stands for. Everything else is read
/// and dropped, so what is held is what is wanted and one piece of a line.
///
/// A file whose type has changed (a file that became a link) has two parts with
/// the same first line, one that takes the old away and one that adds the new:
/// both are its diff. Fails with [`CoreError::OutputTooLarge`] as soon as the
/// parts that are kept weigh more than `limit` bytes.
fn wanted_parts<'a>(
    written: &mut dyn BufRead,
    wanted: &HashMap<&[u8], &'a PathBuf>,
    limit: u64,
) -> Result<HashMap<&'a PathBuf, Vec<u8>>, CoreError> {
    let mut parts: HashMap<&PathBuf, Vec<u8>> = HashMap::new();
    let mut kept = 0u64;
    // The file the lines that are read belong to, if it is a wanted one.
    let mut current: Option<&PathBuf> = None;
    let mut at_the_start_of_a_line = true;
    let mut piece = Vec::new();
    loop {
        piece.clear();
        let read = (&mut *written)
            .take(PIECE_OF_A_LINE)
            .read_until(b'\n', &mut piece);
        if !matches!(read, Ok(read) if read > 0) {
            // The end, or a pipe that broke: what was read is what there is.
            break;
        }
        let begins_a_line = at_the_start_of_a_line;
        at_the_start_of_a_line = piece.ends_with(b"\n");
        if begins_a_line && piece.starts_with(DIFF_OF_A_FILE) {
            let line = piece.strip_suffix(b"\n").unwrap_or(&piece);
            current = wanted.get(line).copied();
        } else if begins_a_line && piece.starts_with(UNMERGED) {
            continue;
        }
        if let Some(path) = current {
            kept = kept.saturating_add(piece.len() as u64);
            if kept > limit {
                return Err(CoreError::OutputTooLarge { limit });
            }
            parts.entry(path).or_default().extend_from_slice(&piece);
        }
    }
    Ok(parts)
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
