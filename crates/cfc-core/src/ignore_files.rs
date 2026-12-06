//! The ignore files a scan reads itself, beside its walk: [`IgnoreFiles`].
//!
//! The walk of a scan (the `ignore` crate) reads the ignore files of the
//! directories it visits. That leaves two things for the scan to read:
//!
//! - **The ignore files above the project.** Git applies the `.gitignore` files of
//!   every directory from the root of the repository down, so a project that is a
//!   subdirectory of a repository is subject to the files above it: `.env` in the
//!   `.gitignore` of the repository hides `backend/.env` also for a scan of
//!   `backend`. The walk does not read them (it would not stop at the repository,
//!   see [`Above`]).
//! - **Every ignore file, for a scan that keeps to its project**
//!   ([`confinement`](crate::confinement)). The walk opens an ignore file by its
//!   path, whatever it is and wherever it leads. Such a scan tells the walk to
//!   read none, and reads the ones it may read here.
//!
//! The rules and the way they add up are those of the walk: a file decides about
//! what lies below its directory, the file of a deeper directory before the one of
//! a directory above it, `.ignore` before `.gitignore`, both before
//! `.git/info/exclude`, and a pattern that takes back (`!`) before what it takes
//! back. A test holds the two against each other.

use crate::boundary::{Boundary, Place};
use crate::confinement::{regular_file_within, Project};
use crate::vcs;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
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

impl IgnoreFiles {
    /// For a scan whose walk reads the ignore files of the project: the files
    /// above the project, up to the root of its repository ([`Above::of_repository`]).
    /// `None` if there is no rule above the project, so that nothing is to be
    /// asked.
    pub(crate) fn above_the_walk(root: &Path) -> Option<Self> {
        let above = Above::of_repository(root);
        (!above.is_empty()).then(|| Self::new(root, Inside::TheWalk, above))
    }

    /// For a scan that keeps to `project`, the project at `root`: the ignore files
    /// inside the project, and those above it as far as `readable_above` allows
    /// ([`Above::within`]; `None`: none of them).
    pub(crate) fn of_project(
        root: &Path,
        project: Project,
        readable_above: Option<&Boundary>,
    ) -> Self {
        let above =
            readable_above.map_or_else(Above::none, |boundary| Above::within(root, boundary));
        Self::new(root, Inside::TheScan(project), above)
    }

    fn new(root: &Path, inside: Inside, above: Above) -> Self {
        Self {
            root: root.to_path_buf(),
            inside,
            above,
            directories: Mutex::new(HashMap::new()),
            hidden_from_above: Mutex::new(BTreeMap::new()),
        }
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
        let Some(directory) = path
            .parent()
            .filter(|parent| parent.starts_with(&self.root))
        else {
            return false;
        };
        let above = self.above.matched(&self.root, path, is_dir);
        // What the walk has passed on is hidden only by a file it has not read.
        if matches!(self.inside, Inside::TheWalk) && !above.hides() {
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
        // The first that says anything decides. If that is a file above the
        // project and it hides the entry, the file is noted: its rule is one
        // nobody sees who looks at the project.
        let inside = |decided: Match<()>| decided.map(|()| None);
        let decided = inside(by_ignore)
            .or(above.by_ignore)
            .or(inside(by_gitignore))
            .or(above.by_gitignore)
            .or(above.by_exclude);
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
            Inside::TheWalk => path.exists().then_some(path),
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
/// Not reproduced: a pattern above the project that takes back (`!`) what the
/// global gitignore of the user hides. The walk reads the global file and has
/// dropped the entry before the files above are asked; the entry stays hidden.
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
fn usual_form(path: &Path) -> PathBuf {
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
    /// The global gitignore of the user is read by the walk, wherever a project
    /// lies.
    fn of_repository(root: &Path) -> Self {
        let Ok(resolved_root) = root.canonicalize() else {
            return Self::none();
        };
        if vcs::has_repository(&resolved_root) {
            return Self::none();
        }
        let Some(repository) = resolved_root
            .ancestors()
            .skip(1)
            .find(|directory| vcs::has_repository(directory))
        else {
            return Self::none();
        };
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
        // Where the walk looks for it in a directory of the project: a worktree
        // and a submodule, whose `.git` is a file, keep it elsewhere.
        let exclude_file = vcs::exclude_file(repository);
        let exclude = match exclude_file.is_file() {
            true => {
                let rules = rules_of_file(repository, &exclude_file);
                names.insert(exclude_file, vcs::exclude_file(&spelling.of(repository)));
                rules
            }
            false => Gitignore::empty(),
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
    /// `.git/info/exclude` is not read, as inside the project.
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
        for directory in resolved_root.ancestors().skip(1) {
            // The path is one without links: it is inside if it is one of the
            // directories or below one.
            if !matches!(readable.locate(directory), Place::Inside(_)) {
                break;
            }
            levels.extend(Level::of(directory, &mut read));
            if vcs::has_repository(directory) {
                break;
            }
        }
        Self {
            resolved_root,
            levels,
            exclude: Gitignore::empty(),
            names,
        }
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

    fn scanner() -> DirectoryScanner {
        DirectoryScanner::new(HashSet::new())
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
    /// may, and lists then what the other scan lists (but for what git keeps
    /// beside the project, which it does not read).
    #[test]
    fn a_scan_that_keeps_to_its_project_reads_above_it_only_where_it_may() {
        let (_dir, repo, backend) = repository();
        let mut as_git_but_for_the_exclude_file = sorted(&BACKEND_AS_GIT_SEES_IT);
        as_git_but_for_the_exclude_file.retain(|name| name != "local");

        // The repository may be read: its rules decide.
        assert_eq!(
            listed(&kept_within(&repo), &backend, &backend),
            as_git_but_for_the_exclude_file
        );
        // More may be read: the rules still end at the repository.
        assert_eq!(
            listed(&kept_within(repo.parent().unwrap()), &backend, &backend),
            as_git_but_for_the_exclude_file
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
        // What a scan may not read hides nothing, and the files of the project
        // itself are not files above it.
        assert_eq!(
            hidden(kept_within(&repo), &backend),
            [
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
}
