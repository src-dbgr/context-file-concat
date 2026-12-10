//! The ignore files a scan reads itself, beside its walk: [`IgnoreFiles`].
//!
//! The walk of a scan (the `ignore` crate) reads the `.ignore` and `.gitignore`
//! files of the directories it visits. That leaves this for the scan to read:
//!
//! - **The ignore files above the project.** Git applies the `.gitignore` files of
//!   every directory from the root of the repository down, so a project that is a
//!   subdirectory of a repository is subject to the files above it: `.env` in the
//!   `.gitignore` of the repository hides `backend/.env` also for a scan of
//!   `backend`. The walk does not read them (it would not stop at the repository,
//!   see [`Above`]).
//! - **The exclude files** (`info/exclude`) of the repositories that begin at the
//!   project or inside it, where the walk does not find them. Where a repository
//!   keeps that file is for one place to know ([`vcs::exclude_file`]): the walk
//!   finds it only in a `.git` directory, not for a linked worktree or a
//!   submodule, whose `.git` is a file. Those are read here, so that a scan of a
//!   repository and a scan of a directory of it go by the same file. The walk
//!   goes on reading the ones in a `.git` directory, in its own chain, where it
//!   takes back what the global gitignore hides; where the global file is read
//!   here (next point), those are read here as well, for the same reason. An
//!   exclude file both have read says the same to both.
//! - **The global gitignore of the user, where something this reads can take back
//!   what it hides.** It is the last to decide. The walk would drop what it hides
//!   before a file above the project or an exclude file, which decide before it,
//!   could take it back (`!`). So where one of those has such a pattern, the
//!   global file is read here and the walk is told not to read it; everywhere
//!   else the walk reads it, and an entry it hides costs nothing here.
//! - **Every ignore file, for a scan that keeps to its project**
//!   ([`confinement`](crate::confinement)). The walk opens an ignore file by its
//!   path, whatever it is and wherever it leads. Such a scan tells the walk to
//!   read none, and reads the ones it may read here: the `.ignore` and
//!   `.gitignore` files, an exclude file that is kept in its working tree
//!   ([`vcs::exclude_file_kept_in_place`]), and the global gitignore of the user
//!   ([`global_gitignore_of_the_user`]). See "Whose rules a scan that keeps to
//!   its project reads" below.
//!
//! The rules and the way they add up are those of the walk, and of git: a file
//! decides about what lies below its directory, the file of a deeper directory
//! before the one of a directory above it, `.ignore` before `.gitignore`, both
//! before `info/exclude`, that before the global gitignore of the user, and a
//! pattern that takes back (`!`) before what it takes back. A test holds the two
//! against each other, and others hold a scan against git.
//!
//! # Whose rules a scan that keeps to its project reads
//!
//! An ignore rule hides an entry; it never lists one, and it opens none. So the
//! question for such a scan is not what a rule may do, but which file may be
//! read as rules: what a scan lists tells, pattern by pattern, what that file
//! says.
//!
//! - **The global gitignore is the user's, and is read.** It is the file the
//!   configuration *of the user* names (`core.excludesFile` in `~/.gitconfig` or
//!   `$XDG_CONFIG_HOME/git/config`), or `$XDG_CONFIG_HOME/git/ignore`. The
//!   project has no say in where it is: the configuration of the repository
//!   (`.git/config`) is never read for it, and git is not run to find it. One
//!   thing of the place is refused: a path that is not absolute would be looked
//!   for below the directory the process runs in, which may be the project, so
//!   such a setting names no file here, and neither does an environment whose
//!   home directory or `XDG_CONFIG_HOME` is not absolute (the configuration
//!   itself would be read from the project). What the file says is the user's own
//!   list of what is to stay out of everything (`.env`, the files of an editor);
//!   not reading it would embed exactly those files in the document of a
//!   project the user does not trust.
//! - **An exclude file is the repository's, and is read where it lies in the
//!   working tree**: `.git/info/exclude` as a regular file in directories that
//!   are directories. Whoever prepared the project wrote it, as they wrote its
//!   `.gitignore` files, and it can do no more than those. Where `.git` is a
//!   file (a linked worktree, a submodule) the rules are kept elsewhere and are
//!   not followed, and neither is a link anywhere on the way.
//!
//! # What is read, and how often
//!
//! The global gitignore is read once per scan, here or by the walk. The exclude
//! file of a linked worktree or a submodule is read once, here. That of a `.git`
//! directory is read by the walk, and a second time here in two cases: the one of
//! the repository that begins at the project (to tell whether it takes anything
//! back), and all of them where the global gitignore or another exclude file
//! that decides after them is read here. A scan asks
//! each directory it enters for a `.git` entry, one look beside the one the walk
//! takes for `.git/info/exclude`. That look is the price of finding a worktree
//! or a submodule inside the project: one `stat` per directory, in every scan
//! that respects ignore files and does not keep to its project. Measured on a
//! tree of 15,500 directories and 94,000 files it is about 25 ms of 1.25 s,
//! around 2 %, at the edge of what the measurement can tell from noise.
//!
//! The `.ignore` and `.gitignore` files of a directory of the project are another
//! matter. The walk reads them, and what it passes on is an entry they do not
//! hide; it does not say whether they said nothing or took the entry back. Where
//! a file that is read here hides an entry (a file above the project, an exclude
//! file, the global gitignore if it is read here), that has to be known: a
//! pattern inside the project decides before those. So the files of that
//! directory, and of the directories between it and the project root, are read
//! **a second time**, here, once per directory and only for directories that
//! hold such an entry. A scan nothing of this hides anything in reads no ignore
//! file of the project twice.

use crate::boundary::{Boundary, Place};
use crate::confinement::{regular_file_within, Project};
use crate::vcs;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The ignore files a scan of the project at `root` reads itself.
///
/// The files of a directory of the project are read when the first entry of the
/// directory is asked about, and kept; those above the project are read when this
/// is made.
#[derive(Debug)]
pub(crate) struct IgnoreFiles {
    root: PathBuf,
    /// Who reads the ignore files inside the project.
    inside: Inside,
    above: Above,
    /// The exclude files of the repositories that begin at the project or inside
    /// it.
    excludes: Excludes,
    /// The global gitignore of the user, if this reads it and not the walk
    /// ([`IgnoreFiles::reads_global`]): the last to decide. It is asked about a
    /// path as the scan names it, as the walk asks it.
    global: Option<Gitignore>,
    directories: Mutex<HashMap<PathBuf, Arc<Rules>>>,
    /// How many entries each ignore file above the project has hidden so far.
    hidden_from_above: Mutex<BTreeMap<PathBuf, usize>>,
}

/// An ignore file above a project that has hidden entries of it in a scan
/// ([`ScanListing::hidden_from_above`](crate::ScanListing::hidden_from_above)).
/// More fields may follow.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HiddenFromAbove {
    /// The ignore file: a `.gitignore` or `.ignore` of a directory above the
    /// project, or the `.git/info/exclude` of its repository. It is named the way
    /// the project was named to the scan, as far as that spelling leads to its
    /// directory (`/var/repo/.gitignore` for a project `/var/repo/src`, also
    /// where the file system resolves `/var` to `/private/var`), and by the path
    /// the file system resolves it to otherwise, never in the verbatim form of
    /// Windows (`\\?\C:\...`).
    pub ignore_file: PathBuf,
    /// How many entries of the project it hid. A directory counts once, whatever
    /// lies in it: a scan does not enter it.
    pub entries: usize,
}

/// Who reads the ignore files inside a project, and so who decides by them.
#[derive(Debug)]
enum Inside {
    /// The walk: an entry it passes on is not hidden by them. They are read here
    /// only to tell whether one of them takes back what a file above the project
    /// hides, as the walk reads them: by their paths.
    TheWalk,
    /// The scan, which keeps to this project: an ignore file is read only if it is
    /// a regular file inside the project (or a link to one).
    TheScan(Project),
}

/// The rules of the ignore files of one directory of the project, and those of
/// the directory above it.
#[derive(Debug)]
struct Rules {
    ignore: Gitignore,
    gitignore: Gitignore,
    above: Option<Arc<Rules>>,
}

/// The exclude files (`info/exclude`) of the repositories that begin at a project
/// or inside it and that are read here: those that have a rule, each with the
/// directory its repository
/// begins at, as the scan names it. A directory comes after the ones above it
/// (the walk is top-down), so the nearest repository of an entry is the last one
/// that lies above it.
#[derive(Debug, Default)]
struct Excludes {
    /// `true` once there is one: most scans have none, and ask nothing.
    any: AtomicBool,
    repositories: Mutex<Vec<(PathBuf, Gitignore)>>,
}

impl Excludes {
    /// Notes the rules of the exclude file of the repository at `repository`, if
    /// there are any.
    fn add(&self, repository: &Path, rules: Gitignore) {
        if rules.is_empty() {
            return;
        }
        self.repositories
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((repository.to_path_buf(), rules));
        self.any.store(true, Ordering::Release);
    }

    /// What the exclude files say about the entry at `path`: the file of the
    /// nearest repository that says anything decides.
    fn matched(&self, path: &Path, is_dir: bool) -> Match<()> {
        if !self.any.load(Ordering::Acquire) {
            return Match::None;
        }
        self.repositories
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .rev()
            .filter(|(repository, _)| path.starts_with(repository))
            .map(|(_, rules)| rules.matched(path, is_dir).map(|_| ()))
            .find(|decided| !decided.is_none())
            .unwrap_or(Match::None)
    }
}

/// The global gitignore of the user for a scan that keeps to its project: the
/// rules of the file [`ignore::gitignore::gitconfig_excludes_path`] names, which
/// is what the walk of every other scan reads (`git_global`), under one more
/// condition ([`global_gitignore_at`]).
///
/// The place is taken from the configuration of the user alone:
/// `core.excludesFile` of `~/.gitconfig`, else of `$XDG_CONFIG_HOME/git/config`,
/// else the file `$XDG_CONFIG_HOME/git/ignore` (`~/.config` where the variable is
/// not set). No configuration of a repository is read and git is not run, so a
/// project cannot name the file. The file is the user's and is read wherever it
/// is, through a link as well.
///
/// All of that holds only where the environment names absolute places
/// ([`the_place_is_the_users`]); where it does not, there is no global
/// gitignore for such a scan, and the log says so.
#[cfg_attr(test, allow(dead_code))]
pub(crate) fn global_gitignore_of_the_user() -> Gitignore {
    #[allow(deprecated)] // The home directory the `ignore` crate asks for.
    let home = std::env::home_dir();
    let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME");
    if !the_place_is_the_users(home.as_deref(), xdg_config_home.as_deref()) {
        tracing::warn!(
            "The global gitignore is not read by a run that keeps to its project: the home \
             directory or XDG_CONFIG_HOME is not an absolute path."
        );
        return Gitignore::empty();
    }
    let path = ignore::gitignore::gitconfig_excludes_path();
    if path.as_ref().is_some_and(|path| !path.is_absolute()) {
        tracing::warn!(
            "The global gitignore is not read by a run that keeps to its project: \
             core.excludesFile of the user is not an absolute path."
        );
    }
    global_gitignore_at(path)
}

/// `true` if the places the configuration of the user is read from are the
/// user's whatever directory the process runs in: the home directory is known
/// and absolute, and `XDG_CONFIG_HOME` is not set, empty (which is not set, to
/// git and to the `ignore` crate) or absolute.
///
/// The `ignore` crate opens `<home>/.gitconfig` and
/// `$XDG_CONFIG_HOME/git/config` as they are named. With `HOME=.` or
/// `XDG_CONFIG_HOME=.config` those are files of the directory the process runs
/// in, which may be the project: the project would then say where the global
/// gitignore is. An environment like that is nobody's wish, and such a scan does
/// not go by it. (That crate, in the version this workspace pins, reads nothing
/// else to find the file: not `GIT_CONFIG_GLOBAL`, no included file.)
fn the_place_is_the_users(home: Option<&Path>, xdg_config_home: Option<&std::ffi::OsStr>) -> bool {
    home.is_some_and(Path::is_absolute)
        && xdg_config_home
            .is_none_or(|directory| directory.is_empty() || Path::new(directory).is_absolute())
}

/// The rules of the global gitignore at `path`, for a scan that keeps to its
/// project; none if there is no such file, or if `path` is not absolute. A path
/// that is not absolute is looked for below the directory the process runs in:
/// that may be the project, whose entry of that name (a link, to any file) is
/// not the user's.
///
/// The rules are asked about a path as the scan names it, from no directory, as
/// the walk asks the global gitignore it reads ([`Above`], "Known differences
/// from git").
fn global_gitignore_at(path: Option<PathBuf>) -> Gitignore {
    match path {
        Some(path) if path.is_absolute() && path.is_file() => rules_of_file(Path::new(""), &path),
        _ => Gitignore::empty(),
    }
}

/// The rules of the exclude file of the repository that begins at `repository`
/// for a scan that keeps to its project: those of a file that is kept in the
/// working tree ([`vcs::exclude_file_kept_in_place`]), and no other.
fn exclude_rules_kept_in_place(repository: &Path) -> Option<Gitignore> {
    let file = vcs::exclude_file_kept_in_place(repository)?;
    Some(rules_of_file(repository, &file))
}

/// The rules of the exclude file of the repository that begins at `repository`,
/// and what its `.git` entry is; `None` if none begins there, if it has no such
/// file, or if the file is one `wanted` does not ask for (it is not read then).
/// One look at the `.git` entry of a directory that is no repository.
fn exclude_rules(
    repository: &Path,
    wanted: impl FnOnce(vcs::GitEntry) -> bool,
) -> Option<(Gitignore, vcs::GitEntry)> {
    let (file, entry) = vcs::located_exclude_file(repository)?;
    (wanted(entry) && file.is_file()).then(|| (rules_of_file(repository, &file), entry))
}

impl IgnoreFiles {
    /// For a scan whose walk reads the `.ignore` and `.gitignore` files of the
    /// project: the files above the project, up to the root of its repository
    /// ([`Above::of_repository`]), the exclude file of a repository that begins
    /// at the project (those of repositories inside it are found on the way,
    /// [`enter`](Self::enter)), and the global gitignore if one of these can take
    /// back what it hides ([`reads_global`](Self::reads_global)).
    ///
    /// `global` is the global gitignore of a caller that has one of its own (a
    /// test, which must not depend on the machine): it is then read here in any
    /// case, and the file of the user is not looked at.
    pub(crate) fn beside_the_walk(root: &Path, global: Option<Gitignore>) -> Self {
        let above = Above::of_repository(root);
        let of_the_root = exclude_rules(root, |_| true);
        // Only a pattern that takes back needs the global file after it.
        let takes_back = above.takes_back()
            || of_the_root
                .as_ref()
                .is_some_and(|(rules, _)| rules.num_whitelists() > 0);
        let global = global.or_else(|| takes_back.then(|| Gitignore::global().0));
        let files = Self::new(root, Inside::TheWalk, above, Excludes::default(), global);
        if let Some((rules, entry)) = of_the_root {
            if files.reads_exclude_file_of(entry) {
                files.excludes.add(root, rules);
            }
        }
        files
    }

    /// For a scan that keeps to `project`, the project at `root`: the ignore files
    /// inside the project, and those above it as far as `readable_above` allows
    /// ([`Above::within`]; `None`: none of them). Beside them the exclude file
    /// of a repository that begins at the project, if it is kept in the working
    /// tree (those of repositories inside it are found on the way,
    /// [`enter`](Self::enter)), and `global`, the global gitignore of the user
    /// ([`global_gitignore_of_the_user`]): the last to decide, as ever.
    pub(crate) fn of_project(
        root: &Path,
        project: Project,
        readable_above: Option<&Boundary>,
        global: Gitignore,
    ) -> Self {
        let above =
            readable_above.map_or_else(Above::none, |boundary| Above::within(root, boundary));
        let files = Self::new(
            root,
            Inside::TheScan(project),
            above,
            Excludes::default(),
            // One without a rule has nothing to be asked.
            Some(global).filter(|global| !global.is_empty()),
        );
        if let Some(rules) = exclude_rules_kept_in_place(root) {
            files.excludes.add(root, rules);
        }
        files
    }

    fn new(
        root: &Path,
        inside: Inside,
        above: Above,
        excludes: Excludes,
        global: Option<Gitignore>,
    ) -> Self {
        Self {
            root: root.to_path_buf(),
            inside,
            above,
            excludes,
            global,
            directories: Mutex::new(HashMap::new()),
            hidden_from_above: Mutex::new(BTreeMap::new()),
        }
    }

    /// `true` if the global gitignore of the user is read here, so that the walk
    /// must not read it: something that decides before it and is read here (a
    /// file above the project, the exclude file of its repository) has a pattern
    /// that takes back, or the scan was given a global gitignore of its own.
    /// Otherwise the walk reads it, as the last of its own chain.
    pub(crate) fn reads_global(&self) -> bool {
        self.global.is_some()
    }

    /// The scan enters `directory`, a directory of the project it lists. If a
    /// repository begins there, its exclude file decides about what lies below.
    ///
    /// A scan that keeps to its project reads that file only where it is kept in
    /// the working tree ([`vcs::exclude_file_kept_in_place`]); nobody else reads
    /// it for such a scan, so every one of them decides here.
    pub(crate) fn enter(&self, directory: &Path) {
        if !matches!(self.inside, Inside::TheWalk) {
            if let Some(rules) = exclude_rules_kept_in_place(directory) {
                self.excludes.add(directory, rules);
            }
            return;
        }
        let read_here = |entry| self.reads_exclude_file_of(entry);
        if let Some((rules, _)) = exclude_rules(directory, read_here) {
            self.excludes.add(directory, rules);
        }
    }

    /// `true` if the exclude file of a repository with such a `.git` entry
    /// decides here. The one of a linked worktree or a submodule always does:
    /// the walk does not find it. The one in a `.git` directory is the walk's,
    /// which has it in its chain before the global gitignore. It decides here as
    /// well wherever something that is read here decides after it, which it may
    /// take back from (the nearest repository first): the global gitignore, the
    /// exclude file of the repository above the project, or an exclude file
    /// that was found on the way (that of a submodule around it). A scan with
    /// none of these, as most are, reads no exclude file of a `.git` directory.
    /// Both say the same about an entry, so asking twice changes nothing.
    fn reads_exclude_file_of(&self, entry: vcs::GitEntry) -> bool {
        entry == vcs::GitEntry::File
            || self.global.is_some()
            || !self.above.exclude.is_empty()
            || self.excludes.any.load(Ordering::Acquire)
    }

    /// The ignore files above the project that have hidden entries so far, by
    /// their paths, each with the number of entries it hid.
    pub(crate) fn hidden_from_above(&self) -> Vec<HiddenFromAbove> {
        let hidden = self
            .hidden_from_above
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut hidden: Vec<HiddenFromAbove> = hidden
            .iter()
            .map(|(read_from, entries)| HiddenFromAbove {
                ignore_file: self.above.name_of(read_from),
                entries: *entries,
            })
            .collect();
        hidden.sort_by(|a, b| a.ignore_file.cmp(&b.ignore_file));
        hidden
    }

    /// `true` if the ignore files hide the entry at `path`, a path below the root.
    /// The walk is top-down, so the directories above the entry are not hidden.
    pub(crate) fn ignore(&self, path: &Path, is_dir: bool) -> bool {
        let beside_the_walk = matches!(self.inside, Inside::TheWalk);
        // Most scans beside a walk have nothing to ask: no rule above the
        // project, no exclude file with a rule, the global gitignore with the walk.
        if beside_the_walk
            && self.above.is_empty()
            && !self.excludes.any.load(Ordering::Acquire)
            && self.global.is_none()
        {
            return false;
        }
        let Some(directory) = path
            .parent()
            .filter(|parent| parent.starts_with(&self.root))
        else {
            return false;
        };
        let above = self.above.matched(&self.root, path, is_dir);
        let by_exclude = self.excludes.matched(path, is_dir);
        // No rule of the project: none of its files is named for it.
        let by_global = self
            .global
            .as_ref()
            .map_or(Match::None, |global| global.matched(path, is_dir))
            .map(|_| None);
        // What the walk has passed on is hidden only by a file it has not read.
        // Only then is it asked what the files it has read said (they are read
        // again for that): one of them may take the entry back.
        if beside_the_walk && !above.hides() && !by_exclude.is_ignore() && !by_global.is_ignore() {
            return false;
        }
        let rules = self.rules_of(directory);
        let (mut by_ignore, mut by_gitignore) = (Match::None, Match::None);
        let mut level = Some(&rules);
        while let Some(rules) = level {
            if by_ignore.is_none() {
                by_ignore = rules.ignore.matched(path, is_dir).map(|_| ());
            }
            if by_gitignore.is_none() {
                by_gitignore = rules.gitignore.matched(path, is_dir).map(|_| ());
            }
            level = rules.above.as_ref();
        }
        // The first that says anything decides, in the order git and the walk
        // have: the ignore files of the directories, the exclude files of the
        // repositories, the global gitignore. If that is a file above the project
        // and it hides the entry, the file is noted: its rule is one nobody sees
        // who looks at the project.
        let inside = |decided: Match<()>| decided.map(|()| None);
        let decided = inside(by_ignore)
            .or(above.by_ignore)
            .or(inside(by_gitignore))
            .or(above.by_gitignore)
            .or(inside(by_exclude))
            .or(above.by_exclude)
            .or(by_global);
        if let Match::Ignore(Some(ignore_file)) = decided {
            let mut hidden = self
                .hidden_from_above
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match hidden.get_mut(ignore_file) {
                Some(entries) => *entries += 1,
                None => {
                    hidden.insert(ignore_file.to_path_buf(), 1);
                }
            }
        }
        decided.is_ignore()
    }

    /// The rules of `directory`, a directory of the project.
    fn rules_of(&self, directory: &Path) -> Arc<Rules> {
        let mut directories = self
            .directories
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.rules_in(&mut directories, directory)
    }

    fn rules_in(
        &self,
        directories: &mut HashMap<PathBuf, Arc<Rules>>,
        directory: &Path,
    ) -> Arc<Rules> {
        if let Some(rules) = directories.get(directory) {
            return Arc::clone(rules);
        }
        let above = directory
            .parent()
            .filter(|_| directory != self.root)
            .filter(|parent| parent.starts_with(&self.root))
            .map(|parent| self.rules_in(directories, parent));
        let rules = Arc::new(Rules {
            ignore: self.read(directory, ".ignore"),
            gitignore: self.read(directory, ".gitignore"),
            above,
        });
        directories.insert(directory.to_path_buf(), Arc::clone(&rules));
        rules
    }

    /// The rules of the ignore file `name` of `directory`, a directory of the
    /// project; none if there is no such file, or none that may be read.
    fn read(&self, directory: &Path, name: &str) -> Gitignore {
        let path = directory.join(name);
        let file = match &self.inside {
            // As the walk reads it: by its path. A file that is not there has no
            // rules, which reading it tells as well as asking first.
            Inside::TheWalk => Some(path),
            Inside::TheScan(project) => regular_file_within(project.boundary(), &path),
        };
        file.map_or_else(Gitignore::empty, |file| rules_of_file(directory, &file))
    }
}

/// The rules of the ignore file `file`, which decides about what lies below
/// `directory`. A line that is no pattern is no rule, and a file that cannot be
/// read has none, as for the walk that reads the files otherwise.
fn rules_of_file(directory: &Path, file: &Path) -> Gitignore {
    let mut builder = GitignoreBuilder::new(directory);
    let _ = builder.add(file);
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

/// The rules of the ignore files of the directories above a project.
///
/// Git applies the ignore files of every directory from the root of a repository
/// down to a file, so the files above a project decide about its entries as far up
/// as its repository reaches, and no further: a `.gitignore` above the repository,
/// or above a project that is in no repository, is no rule of the project. The
/// repository is the nearest directory above the project (as the file system
/// resolves it, the way git finds its repository) that has a `.git` entry, be it a
/// directory or a file ([`vcs::has_repository`]).
///
/// That is why the walk is not asked to read them (`parents` of the `ignore`
/// crate): it would read the `.ignore` files of every directory up to the root of
/// the file system, and, as this crate sets it up (`require_git(false)`: the
/// ignore files of a project decide whether or not it is a repository), their
/// `.gitignore` files as well.
///
/// The files above decide about the entries of the project, not about the project:
/// a project is the directory that was named, also where a rule above it hides
/// that directory (`cfc node_modules/some-package`).
///
/// The exclude file of the repository is read from where git keeps it
/// ([`vcs::exclude_file`]): `.git/info/exclude`, or, where `.git` is a file, the
/// `info/exclude` of the common directory of a linked worktree and of the
/// directory of a submodule.
///
/// # Known differences from git
///
/// All of them in what is rare:
///
/// - What the environment and the configuration of git say about ignore files is
///   not asked beyond the global gitignore (`core.excludesFile` of the user, or
///   its default place): no `GIT_DIR`, no `GIT_COMMON_DIR`, no
///   `core.excludesFile` of the configuration of the repository.
/// - A pattern of the global gitignore that is anchored (`/build`) does not
///   apply. Git reads it from the root of the repository; the walk asks the
///   global file about the path as the scan names it, from no directory, and
///   where the file is read here it is asked the same way, so that a scan does
///   not depend on who reads it. Patterns that are not anchored (`*.log`,
///   `.DS_Store`, `build/`), which is what such a file holds, apply as for git.
/// - The exclude file of a linked worktree or a submodule *inside* the project
///   (a `.git` file, found on the way) that takes back (`!`) what the global
///   gitignore hides does not take it back, unless the global file is read here
///   ([`IgnoreFiles::reads_global`]): the walk, which reads the global file
///   otherwise, does not know that exclude file. Every other exclude file does:
///   the one of the repository the project lies in or begins at, and the one in
///   the `.git` directory of a repository inside the project.
/// - For git a repository inside a repository (a submodule) is a world of its
///   own. A scan goes on into it with the rules of the directories above it, as
///   its walk does.
/// - A scan that keeps to its project reads an exclude file only where it is
///   kept in the working tree, not that of a linked worktree or a submodule, and
///   no global gitignore whose path is not absolute, on purpose (see the
///   [module](self)).
#[derive(Debug)]
struct Above {
    /// The project as the file system resolves it: the rules above it are asked
    /// about the paths below this.
    resolved_root: PathBuf,
    /// The directories above the project that have a rule, the nearest first.
    levels: Vec<Level>,
    /// `.git/info/exclude` of the repository.
    exclude: Gitignore,
    /// The ignore files that were read, by the paths they were read from, each
    /// with the path it is named by to a caller ([`Spelling`]).
    names: HashMap<PathBuf, PathBuf>,
}

/// How the directories above a project are named to a caller.
///
/// The rules above a project are those of directories as the file system
/// resolves them: that is where git finds a repository, and what a boundary is
/// made of. A resolved path is not one to show: it need not be the path the
/// caller knows the project by (`/private/var/...` for `/var/...`), and on
/// Windows it has a form (`\\?\C:\...`) hardly a tool takes. So a directory above
/// the project is named the way the caller spelled the project, as far as that
/// spelling leads to it: by the path that has as many names less than the
/// project as was given as the resolved directory has less than the resolved
/// project, if that is the same directory. Where it is not (the project was named
/// through a link that leads elsewhere), the resolved path is shown, in its usual
/// form.
struct Spelling<'a> {
    /// The project as it was given, absolute.
    root: PathBuf,
    resolved_root: &'a Path,
    /// Who says what a path above the project as it was given resolves to: the
    /// file system, or, for a scan that keeps to its project and looks at nothing
    /// it has not placed inside what it may read, the boundary around that.
    asked: Option<&'a Boundary>,
}

impl Spelling<'_> {
    /// The name to show for `directory`, a directory above the project as the
    /// file system resolves it.
    fn of(&self, directory: &Path) -> PathBuf {
        let levels_up = self
            .resolved_root
            .ancestors()
            .position(|above| above == directory);
        let as_given = levels_up.and_then(|levels_up| self.root.ancestors().nth(levels_up));
        let resolved = usual_form(directory);
        let leads_there = |as_given: &Path| match self.asked {
            None => as_given
                .canonicalize()
                .is_ok_and(|leads_to| leads_to == directory),
            Some(boundary) => {
                matches!(boundary.locate(as_given), Place::Inside(leads_to) if leads_to == directory)
            }
        };
        match as_given {
            Some(as_given) if usual_form(as_given) == resolved || leads_there(as_given) => {
                as_given.to_path_buf()
            }
            _ => resolved,
        }
    }
}

/// `path`, a path the file system has resolved, in the form paths usually have.
/// On Windows that is `C:\dir` for `\\?\C:\dir` and `\\server\share\dir` for
/// `\\?\UNC\server\share\dir` (the verbatim form, which resolving produces);
/// everywhere else it is the path.
pub(crate) fn usual_form(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let mut components = path.components();
        let usual_prefix = match components.next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::VerbatimDisk(letter) => Some(format!("{}:", char::from(letter))),
                Prefix::VerbatimUNC(server, share) => Some(format!(
                    r"\\{}\{}",
                    server.to_string_lossy(),
                    share.to_string_lossy()
                )),
                _ => None,
            },
            _ => None,
        };
        if let Some(prefix) = usual_prefix {
            let mut usual = PathBuf::from(prefix);
            usual.extend(components);
            return usual;
        }
    }
    path.to_path_buf()
}

/// The rules of the ignore files of one directory above a project.
#[derive(Debug)]
struct Level {
    ignore: Gitignore,
    gitignore: Gitignore,
}

/// What the rules above a project say about one of its entries: for each kind of
/// file whether one of them decides, and which (the file a rule was read from).
struct Verdict<'a> {
    by_ignore: Match<Option<&'a Path>>,
    by_gitignore: Match<Option<&'a Path>>,
    by_exclude: Match<Option<&'a Path>>,
}

impl Verdict<'_> {
    /// `true` if one of the files hides the entry, unless a file that decides
    /// before it says otherwise.
    fn hides(&self) -> bool {
        self.by_ignore.is_ignore() || self.by_gitignore.is_ignore() || self.by_exclude.is_ignore()
    }
}

impl Above {
    /// No rule above the project.
    fn none() -> Self {
        Self {
            resolved_root: PathBuf::new(),
            levels: Vec::new(),
            exclude: Gitignore::empty(),
            names: HashMap::new(),
        }
    }

    /// The path the ignore file that was read from `read_from` is named by to a
    /// caller.
    fn name_of(&self, read_from: &Path) -> PathBuf {
        self.names
            .get(read_from)
            .cloned()
            .unwrap_or_else(|| usual_form(read_from))
    }

    /// The rules above the project at `root` as git has them: the `.ignore` and
    /// `.gitignore` files of the directories above it up to the root of its
    /// repository, and the `.git/info/exclude` of that. None if the project is the
    /// root of its repository, or in no repository.
    ///
    /// The files are read as the walk reads those of the project: by their paths.
    /// The global gitignore of the user is no rule of a repository: whoever has
    /// these rules reads it beside them, where one of them can take back what it
    /// hides ([`IgnoreFiles::beside_the_walk`]).
    fn of_repository(root: &Path) -> Self {
        let Ok(resolved_root) = root.canonicalize() else {
            return Self::none();
        };
        // The project is the root of its repository, or lies in none: no rule
        // above it.
        let repository = match vcs::repository_root(&resolved_root) {
            Some(repository) if repository != resolved_root => repository,
            _ => return Self::none(),
        };
        let repository = repository.as_path();
        let spelling = Spelling {
            root: std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf()),
            resolved_root: &resolved_root,
            asked: None,
        };
        let mut names = HashMap::new();
        let mut read = |directory: &Path, name: &str| {
            let file = directory.join(name);
            match file.exists() {
                true => {
                    let rules = rules_of_file(directory, &file);
                    names.insert(file, spelling.of(directory).join(name));
                    rules
                }
                false => Gitignore::empty(),
            }
        };
        let levels = resolved_root
            .ancestors()
            .skip(1)
            .take_while(|directory| directory.starts_with(repository))
            .filter_map(|directory| Level::of(directory, &mut read))
            .collect();
        // Where git keeps it: in `.git`, or, for a worktree and a submodule
        // (whose `.git` is a file), in the directory that file leads to.
        let exclude = match vcs::exclude_file(repository).filter(|file| file.is_file()) {
            Some(file) => {
                let rules = rules_of_file(repository, &file);
                // Named below the repository as the caller spells that, where it
                // lies there; a file elsewhere by its own path.
                let name = match file.strip_prefix(repository) {
                    Ok(below) => spelling.of(repository).join(below),
                    Err(_) => usual_form(&file),
                };
                names.insert(file, name);
                rules
            }
            None => Gitignore::empty(),
        };
        Self {
            resolved_root,
            levels,
            exclude,
            names,
        }
    }

    /// The rules above the project at `root` for a scan that keeps to its project
    /// and may read ignore files inside `readable`: the `.ignore` and `.gitignore`
    /// files of the directories above the project, as far up as they lie inside
    /// `readable` and no further than the root of the repository. Each of them is
    /// read only if it is a regular file inside `readable` (or a link to one).
    ///
    /// Nothing outside `readable` is looked at, not even to tell whether there is
    /// a repository: the answer would tell what lies out there. So where no
    /// repository begins inside `readable`, the files of every directory above the
    /// project that lies inside it decide, as if the repository began further up.
    /// That hides what git hides wherever `readable` lies inside a repository; in
    /// no repository at all it hides what an ignore file above the project names,
    /// which errs on the side of the caller that must not read too much.
    ///
    /// The exclude file of the repository is read where the repository begins
    /// inside `readable` and keeps the file in its working tree
    /// ([`vcs::exclude_file_kept_in_place`]), as inside the project.
    fn within(root: &Path, readable: &Boundary) -> Self {
        let resolved_root = match std::path::absolute(root).map(|root| readable.locate(&root)) {
            Ok(Place::Inside(resolved)) => resolved,
            _ => return Self::none(),
        };
        if vcs::has_repository(&resolved_root) {
            return Self::none();
        }
        let spelling = Spelling {
            root: std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf()),
            resolved_root: &resolved_root,
            asked: Some(readable),
        };
        let mut names = HashMap::new();
        let mut read = |directory: &Path, name: &str| match regular_file_within(
            readable,
            &directory.join(name),
        ) {
            Some(file) => {
                let rules = rules_of_file(directory, &file);
                // Named as the ignore file of its directory, also where it is a
                // link and was read from the file the link leads to.
                names.insert(file, spelling.of(directory).join(name));
                rules
            }
            None => Gitignore::empty(),
        };
        let mut levels = Vec::new();
        let mut repository = None;
        for directory in resolved_root.ancestors().skip(1) {
            // The path is one without links: it is inside if it is one of the
            // directories or below one.
            if !matches!(readable.locate(directory), Place::Inside(_)) {
                break;
            }
            levels.extend(Level::of(directory, &mut read));
            if vcs::has_repository(directory) {
                repository = Some(directory);
                break;
            }
        }
        // The repository lies inside `readable`, and there is no link on the way
        // from it to the file: the file lies inside `readable` as well.
        let kept_in_place = repository.and_then(|repository| {
            Some((repository, vcs::exclude_file_kept_in_place(repository)?))
        });
        let exclude = match kept_in_place {
            Some((repository, file)) => {
                let rules = rules_of_file(repository, &file);
                let name = match file.strip_prefix(repository) {
                    Ok(below) => spelling.of(repository).join(below),
                    Err(_) => usual_form(&file),
                };
                names.insert(file, name);
                rules
            }
            None => Gitignore::empty(),
        };
        Self {
            resolved_root,
            levels,
            exclude,
            names,
        }
    }

    /// `true` if one of the files above the project has a pattern that takes back
    /// (`!`): only then can what a file that decides after them hides (the global
    /// gitignore) be listed all the same.
    fn takes_back(&self) -> bool {
        self.exclude.num_whitelists() > 0
            || self.levels.iter().any(|level| {
                level.ignore.num_whitelists() > 0 || level.gitignore.num_whitelists() > 0
            })
    }

    /// `true` if there is no rule above the project.
    fn is_empty(&self) -> bool {
        self.levels.is_empty() && self.exclude.is_empty()
    }

    /// What the rules say about the entry at `path`, a path below `root`, the
    /// project as the scan names it.
    fn matched(&self, root: &Path, path: &Path, is_dir: bool) -> Verdict<'_> {
        let mut verdict = Verdict {
            by_ignore: Match::None,
            by_gitignore: Match::None,
            by_exclude: Match::None,
        };
        if self.is_empty() {
            return verdict;
        }
        let Ok(below) = path.strip_prefix(root) else {
            return verdict;
        };
        // The rules are those of directories as the file system resolves them.
        let path = self.resolved_root.join(below);
        for level in &self.levels {
            if verdict.by_ignore.is_none() {
                verdict.by_ignore = level.ignore.matched(&path, is_dir).map(|rule| rule.from());
            }
            if verdict.by_gitignore.is_none() {
                verdict.by_gitignore = level
                    .gitignore
                    .matched(&path, is_dir)
                    .map(|rule| rule.from());
            }
        }
        verdict.by_exclude = self.exclude.matched(&path, is_dir).map(|rule| rule.from());
        verdict
    }
}

impl Level {
    /// The rules of the ignore files of `directory`, which `read` reads; `None`
    /// if it has none.
    fn of(directory: &Path, mut read: impl FnMut(&Path, &str) -> Gitignore) -> Option<Self> {
        let level = Self {
            ignore: read(directory, ".ignore"),
            gitignore: read(directory, ".gitignore"),
        };
        (!level.ignore.is_empty() || !level.gitignore.is_empty()).then_some(level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CancellationToken, DirectoryScanner, ScanRequest};
    use std::collections::HashSet;
    use std::fs;

    fn write(root: &Path, file: &str, content: &str) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// The paths a scan of `root` by `scanner` lists, below `base`, with `/`,
    /// sorted.
    fn listed(scanner: &DirectoryScanner, root: &Path, base: &Path) -> Vec<String> {
        let listing = scanner
            .scan(
                &ScanRequest::project(root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();
        let mut names: Vec<String> = listing
            .items
            .iter()
            .filter_map(|item| {
                let below = item.path.strip_prefix(base).ok()?;
                (!below.as_os_str().is_empty()).then(|| below.to_string_lossy().replace('\\', "/"))
            })
            .collect();
        names.sort();
        names
    }

    /// A scanner whose global gitignore is an empty one, not that of whoever
    /// runs the tests.
    fn scanner() -> DirectoryScanner {
        DirectoryScanner::new(HashSet::new()).with_global_gitignore(Gitignore::empty())
    }

    /// A global gitignore with these patterns.
    fn global_gitignore(patterns: &[&str]) -> Gitignore {
        let mut builder = GitignoreBuilder::new("");
        for pattern in patterns {
            builder.add_line(None, pattern).unwrap();
        }
        builder.build().unwrap()
    }

    /// The files a scan of `root` lists, below `root`, with `/`, sorted.
    fn listed_files(root: &Path) -> Vec<String> {
        let listing = scanner()
            .scan(
                &ScanRequest::project(root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();
        let mut names: Vec<String> = listing
            .items
            .iter()
            .filter(|item| !item.is_directory)
            .map(|item| {
                let below = item.path.strip_prefix(root).unwrap();
                below.to_string_lossy().replace('\\', "/")
            })
            .collect();
        names.sort();
        names
    }

    /// What `git` prints when it is run in `directory` with `arguments`; `None`
    /// where there is no git to run, which leaves a comparison with it out.
    ///
    /// Nothing of the machine or of the process that runs the tests has a say:
    /// git finds its configuration and its global gitignore in `home`, an empty
    /// directory of the test, and no variable names a repository or a setting.
    fn git(home: &Path, directory: &Path, arguments: &[&str]) -> Option<String> {
        let output = std::process::Command::new("git")
            .current_dir(directory)
            .args([
                "-c",
                "user.name=cfc",
                "-c",
                "user.email=cfc@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=",
            ])
            .args(arguments)
            .env("HOME", home)
            .env("USERPROFILE", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GIT_CONFIG_SYSTEM")
            .env_remove("GIT_CONFIG_COUNT")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .output()
            .ok()?;
        assert!(
            output.status.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Some(String::from_utf8(output.stdout).unwrap())
    }

    /// The files of `directory` that git neither tracks nor ignores, below it,
    /// sorted: what a scan of it is to list. `None` without git.
    fn untracked_as_git_sees_them(home: &Path, directory: &Path) -> Option<Vec<String>> {
        let listed = git(
            home,
            directory,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?;
        let mut names: Vec<String> = listed
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        names.sort();
        Some(names)
    }

    /// A scan that keeps to its project and may read the ignore files inside
    /// `readable`.
    fn kept_within(readable: &Path) -> DirectoryScanner {
        let mut boundary = Boundary::new();
        boundary.add(readable).unwrap();
        scanner()
            .with_keep_to_project(true)
            .with_parent_ignore_files_within(boundary)
    }

    /// A repository whose ignore files above `backend` do everything ignore files
    /// do to what lies below it, in a directory that has ignore files of its own
    /// (which are no rules of the repository):
    ///
    /// ```text
    /// outer/.gitignore, outer/.ignore       above the repository
    /// outer/repo/.git/info/exclude
    /// outer/repo/.gitignore, .ignore
    /// outer/repo/services/.gitignore
    /// outer/repo/services/backend/…         the project
    /// ```
    fn repository() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("outer");
        let repo = outer.join("repo");
        let backend = repo.join("services/backend");
        for file in [
            ".env",
            "server.pem",
            "main.rs",
            "main.log",
            "kept.log",
            "notes.tmp",
            "draft.md",
            "build/out.bin",
            "local/settings.json",
            "src/lib.rs",
            "src/.env",
            "src/deep/key.pem",
            "src/deep/trace.log",
            "src/generated/code.rs",
            "src/generated/keep.rs",
            "vendor/lib.rs",
            "excluded-by-git.txt",
            "outer-only.txt",
            "outer-ignored.txt",
        ] {
            write(&backend, file, "content\n");
        }
        write(&repo, "frontend/app.js", "content\n");
        write(&repo, ".git/HEAD", "ref: refs/heads/main\n");
        write(&repo, ".git/info/exclude", "excluded-by-git.txt\n");
        write(
            &repo,
            ".gitignore",
            ".env\n*.pem\n*.log\n/services/backend/build/\nvendor/\n*.tmp\n**/generated/*\n",
        );
        // `.ignore` decides before `.gitignore`, whichever directory they are in.
        write(&repo, ".ignore", "draft.md\n!*.tmp\n");
        write(&repo, "services/.gitignore", "/backend/local/\n");
        // Inside the project: a file takes back what a file above hides.
        write(&backend, ".gitignore", "!kept.log\n");
        write(&backend, "src/.gitignore", "!generated/keep.rs\n");
        // Above the repository: no rules of it.
        write(&outer, ".gitignore", "outer-only.txt\nmain.rs\n");
        write(&outer, ".ignore", "outer-ignored.txt\n");
        (dir, repo, backend)
    }

    const BACKEND_AS_GIT_SEES_IT: [&str; 14] = [
        ".gitignore",
        "local",
        "main.rs",
        "kept.log",
        "notes.tmp",
        "outer-ignored.txt",
        "outer-only.txt",
        "src",
        "src/.gitignore",
        "src/deep",
        "src/generated",
        "src/generated/keep.rs",
        "src/lib.rs",
        "excluded-by-git.txt",
    ];

    fn sorted(names: &[&str]) -> Vec<String> {
        let mut names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
        names.sort();
        names
    }

    /// A scan of a directory of a repository lists what a scan of the repository
    /// lists below that directory: the ignore files above it decide as git has
    /// them decide, up to the repository and not beyond.
    #[test]
    fn a_project_below_its_repository_is_listed_as_the_repository_lists_it() {
        let (_dir, repo, backend) = repository();
        let of_the_repository = listed(&scanner(), &repo, &backend);
        let of_the_project = listed(&scanner(), &backend, &backend);
        assert_eq!(of_the_project, of_the_repository);

        // And that is what git would list. `local` is hidden by the repository
        // (services/.gitignore) and `excluded-by-git.txt` by its exclude file.
        let mut expected = sorted(&BACKEND_AS_GIT_SEES_IT);
        expected.retain(|name| name != "local" && name != "excluded-by-git.txt");
        assert_eq!(of_the_project, expected);
        for hidden in [".env", "server.pem", "src/.env", "src/deep/key.pem"] {
            assert!(!of_the_project.contains(&hidden.to_string()), "{hidden}");
        }

        // A directory between the two, and the project named through a link.
        let services = repo.join("services");
        assert_eq!(listed(&scanner(), &services, &backend), of_the_repository);
        #[cfg(unix)]
        {
            let link = repo.parent().unwrap().join("link-to-backend");
            std::os::unix::fs::symlink(&backend, &link).unwrap();
            assert_eq!(listed(&scanner(), &link, &link), of_the_repository);
        }
    }

    /// Without the ignore files, the ones above the project decide nothing either.
    #[test]
    fn the_ignore_files_above_a_project_are_switched_off_with_the_others() {
        let (_dir, repo, backend) = repository();
        let all = listed(&scanner().with_ignore_files(false), &backend, &backend);
        assert_eq!(
            all,
            listed(&scanner().with_ignore_files(false), &repo, &backend)
        );
        for shown in [".env", "server.pem", "build/out.bin", "vendor/lib.rs"] {
            assert!(all.contains(&shown.to_string()), "{shown}");
        }
        let kept = kept_within(&repo).with_ignore_files(false);
        assert_eq!(listed(&kept, &backend, &backend), all);
    }

    /// A directory that is in no repository has no rules above it, whatever the
    /// ignore files up there say: a repository is where they end.
    #[test]
    fn a_project_in_no_repository_has_no_rules_above_it() {
        let (_dir, repo, backend) = repository();
        fs::remove_dir_all(repo.join(".git")).unwrap();
        let names = listed(&scanner(), &backend, &backend);
        for shown in [".env", "server.pem", "main.log", "build/out.bin", "main.rs"] {
            assert!(names.contains(&shown.to_string()), "{shown}");
        }
        // Its own files decide as ever.
        assert!(names.contains(&"kept.log".to_string()));
    }

    /// The root of a repository is where its rules begin: nothing above it is read.
    #[test]
    fn the_root_of_a_repository_has_no_rules_above_it() {
        let (_dir, repo, backend) = repository();
        let names = listed(&scanner(), &repo, &backend);
        assert!(names.contains(&"main.rs".to_string()));
        assert!(names.contains(&"outer-only.txt".to_string()));
        assert!(names.contains(&"outer-ignored.txt".to_string()));
        // A worktree and a submodule have a file in the place of the directory.
        let (_dir, repo, backend) = repository();
        fs::remove_dir_all(repo.join(".git")).unwrap();
        fs::write(repo.join(".git"), "gitdir: /elsewhere/.git/worktrees/x\n").unwrap();
        let names = listed(&scanner(), &backend, &backend);
        assert!(!names.contains(&".env".to_string()));
        assert!(names.contains(&"main.rs".to_string()));
    }

    /// The rules above a project decide about its entries, not about the project:
    /// a directory that is named is scanned, also where the repository ignores it.
    #[test]
    fn a_project_the_repository_ignores_is_scanned_all_the_same() {
        let (_dir, repo, backend) = repository();
        assert_eq!(
            listed(&scanner(), &backend.join("vendor"), &backend),
            ["vendor/lib.rs"]
        );
        assert_eq!(
            listed(&scanner(), &backend.join("build"), &backend),
            ["build/out.bin"]
        );
        // What the repository hides below it stays hidden.
        write(&backend, "vendor/secret.pem", "key\n");
        assert_eq!(
            listed(&scanner(), &backend.join("vendor"), &backend),
            ["vendor/lib.rs"]
        );
        let _ = repo;
    }

    /// A scan that keeps to its project reads the ignore files above it where it
    /// may, and lists then what the other scan lists: the exclude file of the
    /// repository is one of them, kept in the working tree as it is here.
    #[test]
    fn a_scan_that_keeps_to_its_project_reads_above_it_only_where_it_may() {
        let (_dir, repo, backend) = repository();
        let mut as_git = sorted(&BACKEND_AS_GIT_SEES_IT);
        as_git.retain(|name| name != "local" && name != "excluded-by-git.txt");

        // The repository may be read: its rules decide.
        assert_eq!(listed(&kept_within(&repo), &backend, &backend), as_git);
        // More may be read: the rules still end at the repository.
        assert_eq!(
            listed(&kept_within(repo.parent().unwrap()), &backend, &backend),
            as_git
        );

        // Nothing above the project may be read: only its own files decide.
        let own_rules_only = listed(&kept_within(&backend), &backend, &backend);
        assert_eq!(
            own_rules_only,
            listed(&scanner().with_keep_to_project(true), &backend, &backend)
        );
        for shown in [".env", "server.pem", "build/out.bin", "local/settings.json"] {
            assert!(own_rules_only.contains(&shown.to_string()), "{shown}");
        }

        // A part of the way up may be read: the files on that part decide, and
        // nothing is learned about what lies above it.
        let services = repo.join("services");
        let part_of_the_way = listed(&kept_within(&services), &backend, &backend);
        assert!(!part_of_the_way.contains(&"local".to_string()));
        assert!(part_of_the_way.contains(&".env".to_string()));
        fs::write(repo.join(".gitignore"), "main.rs\n").unwrap();
        fs::remove_dir_all(repo.join(".git")).unwrap();
        assert_eq!(
            listed(&kept_within(&services), &backend, &backend),
            part_of_the_way
        );
    }

    /// An ignore file above the project that is a link out of what may be read is
    /// not read: what a scan lists says nothing about what the file holds.
    #[cfg(unix)]
    #[test]
    fn an_ignore_file_above_the_project_that_leads_out_of_reach_is_not_read() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let repo = base.join("repo");
        let project = repo.join("project");
        write(&project, "hunter2", "content\n");
        write(&project, "other.txt", "content\n");
        write(&repo, ".git/HEAD", "ref: refs/heads/main\n");
        write(&base, "outside/secret.txt", "hunter2\n");
        symlink("../outside/secret.txt", repo.join(".gitignore")).unwrap();

        // The walk reads it.
        assert_eq!(listed(&scanner(), &project, &project), ["other.txt"]);
        let kept = listed(&kept_within(&repo), &project, &project);
        assert_eq!(kept, ["hunter2", "other.txt"]);
        // Whatever the file says, or whether it is there.
        fs::write(base.join("outside/secret.txt"), "other.txt\n").unwrap();
        assert_eq!(listed(&kept_within(&repo), &project, &project), kept);
        fs::remove_file(base.join("outside/secret.txt")).unwrap();
        assert_eq!(listed(&kept_within(&repo), &project, &project), kept);

        // A link to a file that may be read is an ignore file.
        fs::remove_file(repo.join(".gitignore")).unwrap();
        write(&repo, "rules/shared", "other.txt\n");
        symlink("rules/shared", repo.join(".gitignore")).unwrap();
        assert_eq!(listed(&kept_within(&repo), &project, &project), ["hunter2"]);
    }

    /// A scan says which ignore files above the project hid entries of it, and how
    /// many: whoever reads the listing cannot see those rules in the project.
    #[test]
    fn a_scan_names_the_ignore_files_above_the_project_that_hid_entries() {
        let (_dir, repo, backend) = repository();
        let hidden = |scanner: DirectoryScanner, root: &Path| {
            let listing = scanner
                .scan(
                    &ScanRequest::project(root, None),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap();
            let hidden: Vec<(PathBuf, usize)> = listing
                .hidden_from_above
                .into_iter()
                .map(|hidden| (hidden.ignore_file, hidden.entries))
                .collect();
            hidden
        };
        // The files are named as the project was named, not as the file system
        // resolves the way to them (which need not be the same: `/var` on macOS).
        let resolved = &repo;
        // `.env`, `server.pem`, `main.log`, `build`, `vendor`, `src/.env`,
        // `src/deep/key.pem`, `src/deep/trace.log`, `src/generated/code.rs` by the
        // `.gitignore` of the repository (`kept.log` and `keep.rs` are taken back
        // inside the project, `notes.tmp` by the `.ignore` above), `draft.md` by
        // its `.ignore`, `local` by that of `services`, one file by the exclude
        // file.
        assert_eq!(
            hidden(scanner(), &backend),
            [
                (resolved.join(".git/info/exclude"), 1),
                (resolved.join(".gitignore"), 9),
                (resolved.join(".ignore"), 1),
                (resolved.join("services/.gitignore"), 1),
            ]
        );
        // A scan that keeps to its project and may read the repository names
        // the same files. What a scan may not read hides nothing, and the files
        // of the project itself are not files above it.
        assert_eq!(
            hidden(kept_within(&repo), &backend),
            [
                (resolved.join(".git/info/exclude"), 1),
                (resolved.join(".gitignore"), 9),
                (resolved.join(".ignore"), 1),
                (resolved.join("services/.gitignore"), 1),
            ]
        );
        assert_eq!(hidden(kept_within(&backend), &backend), []);
        assert_eq!(hidden(scanner(), &repo), []);
        assert_eq!(hidden(scanner().with_ignore_files(false), &backend), []);
    }

    /// An ignore file above the project is named the way the project was named,
    /// as far as that spelling leads to it; where the project was named through
    /// a link that leads elsewhere, by the path the file system resolves it to.
    /// A scan that keeps to its project asks the boundary it may read inside, not
    /// the file system.
    #[cfg(unix)]
    #[test]
    fn an_ignore_file_above_the_project_is_named_as_the_project_was_named() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let resolved = dir.path().canonicalize().unwrap();
        // A spelling of the temporary directory that is not the resolved one.
        let spelled = resolved.join("spelled");
        symlink(&resolved, &spelled).unwrap();
        for base in [&resolved, &spelled] {
            write(base, "repo/.git/HEAD", "ref: refs/heads/main\n");
            write(base, "repo/.gitignore", "*.log\n");
            write(base, "repo/project/a.log", "log\n");
        }
        symlink(resolved.join("repo/project"), resolved.join("elsewhere")).unwrap();
        let named = |scanner: DirectoryScanner, root: &Path| {
            let listing = scanner
                .scan(
                    &ScanRequest::project(root, None),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap();
            let files: Vec<PathBuf> = listing
                .hidden_from_above
                .into_iter()
                .map(|hidden| hidden.ignore_file)
                .collect();
            files
        };

        for base in [&resolved, &spelled] {
            assert_eq!(
                named(scanner(), &base.join("repo/project")),
                [base.join("repo/.gitignore")]
            );
        }
        // The link is no spelling of the directory above the project.
        assert_eq!(
            named(scanner(), &resolved.join("elsewhere")),
            [resolved.join("repo/.gitignore")]
        );
        // Keeping to the project: the same, by the rule of the boundary.
        for base in [&resolved, &spelled] {
            assert_eq!(
                named(kept_within(&resolved), &base.join("repo/project")),
                [base.join("repo/.gitignore")]
            );
        }
        assert_eq!(
            named(kept_within(&resolved), &resolved.join("elsewhere")),
            [resolved.join("repo/.gitignore")]
        );
    }

    /// The form a resolved path is shown in is the one paths usually have.
    #[test]
    fn a_resolved_path_is_shown_in_its_usual_form() {
        #[cfg(windows)]
        for (resolved, usual) in [
            (
                r"\\?\C:\Users\me\repo\.gitignore",
                r"C:\Users\me\repo\.gitignore",
            ),
            (r"\\?\C:\", r"C:\"),
            (r"\\?\UNC\server\share\repo", r"\\server\share\repo"),
            (r"C:\Users\me", r"C:\Users\me"),
            (r"\\server\share\repo", r"\\server\share\repo"),
        ] {
            assert_eq!(
                usual_form(Path::new(resolved)),
                Path::new(usual),
                "{resolved}"
            );
        }
        #[cfg(not(windows))]
        assert_eq!(
            usual_form(Path::new("/private/var/repo")),
            Path::new("/private/var/repo")
        );
        // On every system: what a scan names is never in the verbatim form.
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().canonicalize().unwrap().join("repo");
        write(&repo, ".git/HEAD", "ref: refs/heads/main\n");
        write(&repo, ".gitignore", "*.log\n");
        write(&repo, "project/a.log", "log\n");
        let listing = scanner()
            .scan(
                &ScanRequest::project(usual_form(&repo.join("project")), None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap();
        assert_eq!(listing.hidden_from_above.len(), 1);
        let named = listing.hidden_from_above[0].ignore_file.to_string_lossy();
        assert!(!named.starts_with(r"\\?\"), "{named}");
        assert_eq!(
            listing.hidden_from_above[0].ignore_file,
            usual_form(&repo.join(".gitignore"))
        );
    }

    /// The global gitignore is the last to decide: an ignore file above the
    /// project takes back what it hides, as one inside the project does, and as
    /// the exclude file of a repository does. What nothing takes back stays
    /// hidden, and is not counted as hidden from above.
    #[test]
    fn a_file_above_the_project_takes_back_what_the_global_gitignore_hides() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let backend = repo.join("backend");
        write(&repo, ".git/HEAD", "ref: refs/heads/main\n");
        write(&repo, ".git/info/exclude", "!by-exclude.secret\n");
        write(&repo, ".gitignore", "!by-repository.secret\n*.tmp\n");
        write(&backend, ".gitignore", "!by-project.secret\n");
        // A repository inside the project, with an exclude file of its own.
        write(&backend, "nested/.git/HEAD", "ref: refs/heads/main\n");
        write(&backend, "nested/.git/info/exclude", "!by-nested.secret\n");
        let global = || global_gitignore(&["*.secret", "generated/"]);

        let files = IgnoreFiles::beside_the_walk(&backend, Some(global()));
        assert!(files.reads_global());
        let hidden = |below: &str, is_dir: bool| files.ignore(&backend.join(below), is_dir);
        // As the scan does when it goes on into a directory.
        assert!(!hidden("nested", true));
        files.enter(&backend.join("nested"));
        for taken_back in [
            "by-repository.secret",
            "src/by-repository.secret",
            "by-project.secret",
            "by-exclude.secret",
            "nested/by-nested.secret",
            "main.rs",
        ] {
            assert!(!hidden(taken_back, false), "{taken_back}");
        }
        for stays_hidden in [
            "other.secret",
            "src/other.secret",
            "nested/other.secret",
            // The exclude file of a repository is no rule beside it.
            "by-nested.secret",
        ] {
            assert!(hidden(stays_hidden, false), "{stays_hidden}");
        }
        assert!(hidden("generated", true));
        assert!(!hidden("generated", false));
        assert!(hidden("notes.tmp", false));
        // The global file is no file above the project: only the one that is.
        let from_above = files.hidden_from_above();
        assert_eq!(from_above.len(), 1, "{from_above:?}");
        assert_eq!(from_above[0].entries, 1);
        assert!(from_above[0].ignore_file.ends_with("repo/.gitignore"));

        // The same for a scan, of the directory and of the repository.
        for file in [
            "by-repository.secret",
            "by-project.secret",
            "by-exclude.secret",
            "other.secret",
            "nested/by-nested.secret",
            "nested/other.secret",
            "generated/code.rs",
            "main.rs",
        ] {
            write(&backend, file, "content\n");
        }
        let scan = |root: &Path| {
            listed(
                &DirectoryScanner::new(HashSet::new()).with_global_gitignore(global()),
                root,
                &backend,
            )
        };
        let of_the_project = scan(&backend);
        assert_eq!(
            of_the_project,
            [
                ".gitignore",
                "by-exclude.secret",
                "by-project.secret",
                "by-repository.secret",
                "main.rs",
                "nested",
                "nested/by-nested.secret",
            ]
        );
        assert_eq!(scan(&repo), of_the_project);
    }

    /// The exclude file of the nearest repository decides first, also where the
    /// walk reads the global gitignore: a repository inside the project takes
    /// back (`!`) what the exclude file of the repository above the project
    /// hides, or that of a submodule around it, for what lies in it.
    #[test]
    fn the_exclude_file_of_the_nearest_repository_decides_first() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let backend = repo.join("backend");
        write(&repo, ".git/HEAD", "ref: refs/heads/main\n");
        write(&repo, ".git/info/exclude", "local.txt\n");
        write(&backend, "nested/.git/info/exclude", "!local.txt\n");
        // A submodule inside the project, and a repository inside that.
        write(&repo, ".git/modules/module/info/exclude", "private.txt\n");
        write(
            &backend,
            "module/.git",
            "gitdir: ../../.git/modules/module\n",
        );
        write(&backend, "module/inner/.git/info/exclude", "!private.txt\n");

        let files = IgnoreFiles::beside_the_walk(&backend, None);
        assert!(!files.reads_global());
        for directory in ["nested", "module", "module/inner"] {
            assert!(!files.ignore(&backend.join(directory), true));
            files.enter(&backend.join(directory));
        }
        let hidden = |below: &str| files.ignore(&backend.join(below), false);
        assert!(hidden("local.txt"));
        assert!(!hidden("nested/local.txt"));
        assert!(hidden("module/local.txt"));
        assert!(hidden("module/private.txt"));
        assert!(!hidden("module/inner/private.txt"));
        assert!(!hidden("private.txt"));

        // A scan with no exclude rule of its own leaves the exclude files of
        // `.git` directories to the walk.
        let alone = dir.path().join("alone");
        write(&alone, "nested/.git/info/exclude", "local.txt\n");
        let files = IgnoreFiles::beside_the_walk(&alone, None);
        files.enter(&alone.join("nested"));
        assert!(!files.excludes.any.load(Ordering::Acquire));
    }

    /// The global gitignore is read here only where something that is read here
    /// can take back what it hides; everywhere else the walk reads it, and an
    /// entry it hides is never asked about here.
    #[test]
    fn the_global_gitignore_is_read_here_only_where_a_pattern_can_take_back() {
        let dir = tempfile::tempdir().unwrap();
        let repository = |name: &str, gitignore: &str, exclude: &str| {
            let repo = dir.path().join(name);
            write(&repo, ".git/HEAD", "ref: refs/heads/main\n");
            write(&repo, ".git/info/exclude", exclude);
            write(&repo, ".gitignore", gitignore);
            fs::create_dir_all(repo.join("backend")).unwrap();
            repo
        };
        let reads_global = |root: &Path| IgnoreFiles::beside_the_walk(root, None).reads_global();

        // Rules that only hide: the walk reads the global file, as for a project
        // without any rule above it.
        let hiding = repository("hiding", "*.log\n.env\n", "# a comment\nlocal.txt\n");
        assert!(!reads_global(&hiding));
        assert!(!reads_global(&hiding.join("backend")));
        let alone = dir.path().join("alone");
        fs::create_dir_all(&alone).unwrap();
        assert!(!reads_global(&alone));

        // A pattern that takes back, in an ignore file above the project or in
        // the exclude file of its repository: read here. For the root of the
        // repository its `.gitignore` is the walk's, its exclude file is not.
        let by_gitignore = repository("by-gitignore", "*.log\n!kept.log\n", "");
        assert!(reads_global(&by_gitignore.join("backend")));
        assert!(!reads_global(&by_gitignore));
        let by_exclude = repository("by-exclude", "*.log\n", "!kept.log\n");
        assert!(reads_global(&by_exclude.join("backend")));
        assert!(reads_global(&by_exclude));
    }

    /// The files a scan that keeps to its project lists below `root`, with the
    /// ignore files inside `readable` at its disposal.
    fn listed_files_kept_within(readable: &Path, root: &Path) -> Vec<String> {
        listed(&kept_within(readable), root, root)
            .into_iter()
            .filter(|name| root.join(name).is_file())
            .collect()
    }

    /// A linked worktree and a submodule have a file where a repository has its
    /// `.git` directory, and their exclude file is where that file leads: the
    /// common directory of the repository of a worktree, the directory of a
    /// submodule. It decides for a scan of the working tree, of a directory of
    /// it and of a directory above it alike, and is named by its own path.
    #[test]
    fn the_exclude_file_of_a_worktree_and_of_a_submodule_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let main = base.join("main");
        let files = ["kept.txt", "private.txt", "src/private.txt", "src/lib.rs"];

        // A linked worktree, as `git worktree add` lays it out, and one that
        // names its directory from where it lies.
        let linked = base.join("linked");
        let relative = base.join("relative");
        write(&main, ".git/HEAD", "ref: refs/heads/main\n");
        write(&main, ".git/info/exclude", "private.txt\n");
        for name in ["linked", "relative"] {
            let its_git_dir = main.join(".git/worktrees").join(name);
            write(&its_git_dir, "commondir", "../..\n");
            // Not the file of a worktree: its rules are those of the repository.
            write(&its_git_dir, "info/exclude", "kept.txt\n");
        }
        write(
            &linked,
            ".git",
            &format!("gitdir: {}\n", main.join(".git/worktrees/linked").display()),
        );
        write(
            &relative,
            ".git",
            "gitdir: ../main/.git/worktrees/relative\n",
        );
        // A submodule: a directory of its own, named from where it lies.
        let module = main.join("vendor/module");
        write(&main, ".git/modules/module/info/exclude", "private.txt\n");
        write(&module, ".git", "gitdir: ../../.git/modules/module\n");

        for (repository, exclude) in [
            (&linked, main.join(".git/info/exclude")),
            (&relative, main.join(".git/info/exclude")),
            (&module, main.join(".git/modules/module/info/exclude")),
        ] {
            let app = repository.join("app");
            for file in files {
                write(&app, file, "content\n");
            }
            // A directory of the working tree, a directory of that, and the
            // working tree itself.
            assert_eq!(listed_files(&app), ["kept.txt", "src/lib.rs"]);
            assert_eq!(listed_files(&app.join("src")), ["lib.rs"]);
            assert_eq!(listed_files(repository), ["app/kept.txt", "app/src/lib.rs"]);

            let listing = scanner()
                .scan(
                    &ScanRequest::project(&app, None),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap();
            let from_above = listing.hidden_from_above;
            assert_eq!(from_above.len(), 1, "{from_above:?}");
            assert_eq!(from_above[0].ignore_file, usual_form(&exclude));
            // `private.txt`, and `src/private.txt`.
            assert_eq!(from_above[0].entries, 2);

            // A scan that keeps to its project reads nothing of `.git`: neither
            // the file nor what it leads to, wherever it may read ignore files.
            for readable in [&app, repository, &base] {
                assert_eq!(
                    listed_files_kept_within(readable, &app),
                    sorted(&files),
                    "{}",
                    readable.display()
                );
            }
        }

        // A scan of the repository goes on into the submodule, and lists there
        // what a scan of the submodule lists: by the exclude file of the
        // submodule, for what lies in it and for nothing beside it.
        write(&main, "private.txt", "content\n");
        write(&main, ".git/info/exclude", "");
        let of_the_repository = listed_files(&main);
        assert_eq!(
            of_the_repository,
            [
                "private.txt",
                "vendor/module/app/kept.txt",
                "vendor/module/app/src/lib.rs"
            ]
        );
    }

    /// A repository inside the project whose `.git` is a directory has its
    /// exclude file as before, for a scan of it and of a directory above it.
    #[test]
    fn the_exclude_file_of_a_repository_inside_the_project_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let nested = project.join("tools/nested");
        write(&nested, ".git/HEAD", "ref: refs/heads/main\n");
        write(&nested, ".git/info/exclude", "private.txt\n!kept.log\n");
        write(&project, ".gitignore", "*.log\n");
        for file in ["kept.txt", "private.txt", "kept.log", "src/private.txt"] {
            write(&nested, file, "content\n");
        }
        write(&project, "private.txt", "content\n");

        assert_eq!(listed_files(&nested), ["kept.log", "kept.txt"]);
        // From above, the `.gitignore` of the project decides before the exclude
        // file of the repository inside it, as for the walk.
        assert_eq!(
            listed_files(&project),
            [".gitignore", "private.txt", "tools/nested/kept.txt"]
        );
    }

    /// A `.git` file that leads nowhere, or says nothing, names no repository
    /// with rules: the scan lists what is there, of the working tree and of a
    /// directory of it.
    #[test]
    fn a_git_file_that_leads_nowhere_hides_nothing() {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in [
            ("gone", "gitdir: ../no/such/directory\n"),
            ("gone-absolute", "gitdir: /no/such/directory\n"),
            ("garbage", "not a git file\n"),
            ("empty", ""),
        ] {
            let tree = dir.path().join(name);
            write(&tree, ".git", content);
            write(&tree, ".gitignore", "*.log\n");
            for file in ["app/kept.txt", "app/private.txt", "app/trace.log"] {
                write(&tree, file, "content\n");
            }
            assert_eq!(
                listed_files(&tree),
                [".gitignore", "app/kept.txt", "app/private.txt"],
                "{name}"
            );
            // The file makes the directory the root of a repository all the
            // same: its `.gitignore` decides for the directory below it.
            assert_eq!(
                listed_files(&tree.join("app")),
                ["kept.txt", "private.txt"],
                "{name}"
            );
        }
    }

    /// The same against git, in repositories git has made: a linked worktree and
    /// a repository that keeps its directory elsewhere (as a submodule does) list
    /// what git lists, in the working tree and in a directory of it, with the
    /// exclude file of the repository at work. Left out where there is no git.
    #[test]
    fn a_worktree_is_listed_as_git_lists_it() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("work");
        let home = dir.path().join("home");
        let main = base.join("main");
        fs::create_dir_all(&main).unwrap();
        fs::create_dir_all(&home).unwrap();
        if git(&home, &main, &["init", "--quiet"]).is_none() {
            eprintln!("no git: the comparison with it is left out");
            return;
        }
        git(
            &home,
            &main,
            &["commit", "--quiet", "--allow-empty", "--message", "first"],
        )
        .unwrap();
        git(&home, &main, &["worktree", "add", "--quiet", "../linked"]).unwrap();
        fs::create_dir_all(base.join("elsewhere")).unwrap();
        git(
            &home,
            &base,
            &[
                "init",
                "--quiet",
                "--separate-git-dir",
                "elsewhere/module.git",
                "module",
            ],
        )
        .unwrap();
        // The rules of the repository of the worktree are those of `main`.
        let exclude = "private.txt\n/app/local/\n!taken-back.log\n";
        write(&main, ".git/info/exclude", exclude);
        write(&base, "elsewhere/module.git/info/exclude", exclude);

        for repository in [base.join("linked"), base.join("module")] {
            assert!(repository.join(".git").is_file());
            write(&repository, ".gitignore", "*.log\n!app/kept.log\n");
            let app = repository.join("app");
            for file in [
                "kept.txt",
                "kept.log",
                "trace.log",
                "taken-back.log",
                "private.txt",
                "local/settings.json",
                "src/lib.rs",
                "src/private.txt",
                "src/local/kept.txt",
            ] {
                write(&app, file, "content\n");
            }
            let of_the_scan = listed_files(&app);
            assert_eq!(
                of_the_scan,
                ["kept.log", "kept.txt", "src/lib.rs", "src/local/kept.txt"]
            );
            assert_eq!(Some(of_the_scan), untracked_as_git_sees_them(&home, &app));
            for directory in [app.join("src"), repository.clone()] {
                assert_eq!(
                    Some(listed_files(&directory)),
                    untracked_as_git_sees_them(&home, &directory),
                    "{}",
                    directory.display()
                );
            }
        }
    }

    /// The custom patterns of a scan are reported as active by the entries they
    /// decide about, and an entry a file above the project hides is none of them.
    #[test]
    fn what_a_file_above_the_project_hides_activates_no_pattern() {
        let (_dir, repo, backend) = repository();
        let active = |scanner: DirectoryScanner| {
            scanner
                .scan(
                    &ScanRequest::project(&backend, None),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap()
                .active_ignore_patterns
        };
        let patterns =
            || HashSet::from(["*.pem".to_string(), "*.rs".to_string(), ".env".to_string()]);
        let expected = HashSet::from(["*.rs".to_string()]);
        assert_eq!(active(DirectoryScanner::new(patterns())), expected);
        let mut boundary = Boundary::new();
        boundary.add(&repo).unwrap();
        assert_eq!(
            active(
                DirectoryScanner::new(patterns())
                    .with_keep_to_project(true)
                    .with_parent_ignore_files_within(boundary)
            ),
            expected
        );
    }

    /// The global gitignore of a scan that keeps to its project is a file at an
    /// absolute path. A path that is not absolute would be looked for below the
    /// directory the process runs in, where a project may have put a file of
    /// that name: it names no file, also where there is one.
    #[test]
    fn a_global_gitignore_that_is_not_named_by_an_absolute_path_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("rules");
        fs::write(&file, "*.log\n").unwrap();

        let rules = global_gitignore_at(Some(file.clone()));
        assert!(rules.matched(Path::new("a.log"), false).is_ignore());
        assert!(rules
            .matched(dir.path().join("deep").join("b.log"), false)
            .is_ignore());
        assert!(rules.matched(Path::new("a.txt"), false).is_none());

        // A file of the workspace, whatever directory the tests run in: there or
        // not, it is not asked.
        for relative in ["Cargo.toml", "rules", ".gitignore"] {
            assert!(global_gitignore_at(Some(PathBuf::from(relative))).is_empty());
        }
        assert!(global_gitignore_at(Some(dir.path().join("missing"))).is_empty());
        assert!(global_gitignore_at(Some(dir.path().to_path_buf())).is_empty());
        assert!(global_gitignore_at(None).is_empty());
    }

    /// Where the configuration of the user is looked for has to be a place of
    /// the user: a home directory or an `XDG_CONFIG_HOME` that is not absolute
    /// names a directory below the one the process runs in.
    #[test]
    fn a_home_directory_that_is_not_absolute_is_no_place_of_the_user() {
        use std::ffi::OsStr;

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let config = home.join(".config");
        assert!(the_place_is_the_users(Some(home), None));
        assert!(the_place_is_the_users(Some(home), Some(OsStr::new(""))));
        assert!(the_place_is_the_users(Some(home), Some(config.as_os_str())));

        for relative in [".", "", "home", "../home"] {
            assert!(!the_place_is_the_users(Some(Path::new(relative)), None));
            assert!(!the_place_is_the_users(
                Some(Path::new(relative)),
                Some(config.as_os_str())
            ));
        }
        for relative in [".", ".config", "../config"] {
            assert!(!the_place_is_the_users(
                Some(home),
                Some(OsStr::new(relative))
            ));
        }
        assert!(!the_place_is_the_users(None, None));
        assert!(!the_place_is_the_users(None, Some(config.as_os_str())));
    }
}
