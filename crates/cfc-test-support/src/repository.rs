//! A git repository for a test: made in a directory of the test, by the `git` of the
//! machine, with nothing of the machine's configuration in it.
//!
//! A test that needs one begins with [`Repository::init`], which answers `None`
//! where there is no git: the test then has nothing to test and returns. Where
//! tests must not be skipped (CI, which sets `CI`), a machine without git fails
//! the test instead.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A repository in a directory of a test.
#[derive(Debug, Clone)]
pub struct Repository {
    root: PathBuf,
}

impl Repository {
    /// Makes `root` (and the directories above it) and a repository in it, on the
    /// branch `main`, with an author for its commits and without the conversion of
    /// line ends (so that a file holds what a test wrote, on every platform).
    /// `None` if this machine has no git.
    pub fn init(root: &Path) -> Option<Self> {
        if !available() {
            assert!(
                std::env::var_os("CI").is_none(),
                "git is not installed, and CI does not skip tests"
            );
            eprintln!("skipped: git is not installed");
            return None;
        }
        std::fs::create_dir_all(root).unwrap();
        let repository = Self {
            root: root.to_path_buf(),
        };
        repository.git(&["init", "--quiet"]);
        repository.git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
        for (key, value) in [
            ("user.name", "A Test"),
            ("user.email", "test@example.invalid"),
            ("core.autocrlf", "false"),
            ("core.safecrlf", "false"),
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
        ] {
            repository.git(&["config", key, value]);
        }
        Some(repository)
    }

    /// The directory of the repository.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Runs git in the repository and returns what it wrote. Panics, with what git
    /// said, if it fails.
    pub fn git(&self, arguments: &[&str]) -> String {
        let output = at_no_home("git")
            .current_dir(&self.root)
            .args(arguments)
            .output()
            .unwrap_or_else(|error| panic!("git {arguments:?} could not be started: {error}"));
        assert!(
            output.status.success(),
            "git {arguments:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Writes `content` to the file at `path` (relative to the root, with `/`),
    /// making the directories above it.
    pub fn write(&self, path: &str, content: impl AsRef<[u8]>) {
        let file = self.root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }

    /// Commits everything there is, as git sees it.
    pub fn commit_all(&self, message: &str) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--allow-empty", "-m", message]);
    }
}

/// The version of the git of this machine, its first two numbers; `None` without
/// git. For a test of what takes a git of some age.
pub fn version() -> Option<(u32, u32)> {
    let output = at_no_home("git").arg("version").output().ok()?;
    let written = String::from_utf8_lossy(&output.stdout);
    let mut numbers = written
        .trim()
        .strip_prefix("git version ")?
        .split('.')
        .map(|number| number.parse::<u32>().ok());
    Some((numbers.next()??, numbers.next()??))
}

/// `true` if this machine has a git that runs.
pub fn available() -> bool {
    at_no_home("git")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// A command that runs in a home directory of the test, for git and for every
/// program that asks git (`cfc`, the MCP server) alike: the configuration of git
/// and the global gitignore are those of `home`, and nothing of the machine, of
/// its user or of the process that runs the tests has a say. A test answers the
/// same on every machine.
///
/// The configuration of the user is `home/.gitconfig`, the global ignore file
/// `home/.config/git/ignore`; a test writes them if it wants any. There is none
/// of the system, and no repository named by the environment (a test may run
/// inside a hook of git).
pub fn at_home(home: &Path, program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    for variable in [
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_CEILING_DIRECTORIES",
        "GIT_PREFIX",
    ] {
        command.env_remove(variable);
    }
    command
}

/// [`at_home`] in a home directory that is not there, for a test that has nothing
/// to configure: there is no configuration at all.
pub fn at_no_home(program: impl AsRef<OsStr>) -> Command {
    at_home(
        &std::env::temp_dir().join("cfc-tests-home-that-is-not-there"),
        program,
    )
}
