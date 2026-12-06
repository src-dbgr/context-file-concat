//! A run that keeps to its project: what it does not read.
//!
//! By default a project is whatever its directory leads to. A link to a file is a
//! file of the project wherever it leads, a FIFO is a file like any other, and the
//! ignore files that decide what is listed are those git would read, the user's own
//! included. That is right for somebody who works on their own machine.
//!
//! A caller that reads a project on behalf of somebody who must not read anything
//! else, and must not be held up by what the project holds (a server that answers
//! the requests of a program), asks for a run that keeps to its project
//! ([`Concat::keep_to_project`](crate::Concat::keep_to_project),
//! [`DirectoryScanner::with_keep_to_project`](crate::DirectoryScanner::with_keep_to_project)).
//! Such a run opens nothing but regular files inside the project directory:
//!
//! - **No link out of the project.** Where a link leads is decided by a
//!   [`Boundary`] around the project directory, step by step and without looking at
//!   what lies outside.
//! - **Nothing that is no file.** A FIFO, a socket or a device (or a link to one)
//!   can hold a reader for as long as it likes, or forever.
//! - **No rules from outside.** Of the ignore files only the `.gitignore` and
//!   `.ignore` files inside the project are read, and none of them through a link
//!   that leads out of it ([`IgnoreFiles`]).
//!
//! Everything here says what is so when it is asked. It is no protection against a
//! project that is changed while it is read.

use crate::boundary::{Boundary, Place};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::Match;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// What an entry of a project is to a run that keeps to its project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    /// Something a run may open: a regular file, a directory, or a link that leads
    /// to one of them inside the project. (Also: nothing that is there, which a run
    /// cannot open and says so.)
    Ordinary,
    /// A link that leads out of the project.
    LinkOutOfProject,
    /// Neither a file nor a directory, or a link to such a thing.
    Special,
}

/// The project a run keeps to.
#[derive(Debug, Clone)]
pub(crate) struct Project {
    /// Around the project directory. Without a directory, if the project directory
    /// cannot be resolved: nothing is inside then.
    boundary: Boundary,
}

impl Project {
    /// The project at `root`.
    pub(crate) fn at(root: &Path) -> Self {
        let mut boundary = Boundary::new();
        // A root that is not there has nothing in it to keep to.
        let _ = boundary.add(root);
        Self { boundary }
    }

    /// What the entry at `path` is that a caller names: a path of the project the
    /// scan has not listed.
    pub(crate) fn named_entry(&self, path: &Path) -> Entry {
        match path.symlink_metadata() {
            Ok(metadata) => self.entry(path, metadata.file_type()),
            // Not there: nothing to open.
            Err(_) => Entry::Ordinary,
        }
    }

    /// What the entry at `path` is, an entry of the project that is of the type
    /// `file_type` (its own, not that of what a link leads to: what a walk that
    /// follows no links knows of its entries).
    pub(crate) fn entry(&self, path: &Path, file_type: std::fs::FileType) -> Entry {
        if file_type.is_file() || file_type.is_dir() {
            return Entry::Ordinary;
        }
        if !file_type.is_symlink() {
            return Entry::Special;
        }
        match self.where_it_leads(path) {
            Place::Outside => Entry::LinkOutOfProject,
            // `metadata` would follow links again; the path is one without them.
            Place::Inside(target) => match target.symlink_metadata() {
                Ok(target) if !target.is_file() && !target.is_dir() => Entry::Special,
                _ => Entry::Ordinary,
            },
            // To nothing, inside the project: there is nothing to open.
            _ => Entry::Ordinary,
        }
    }

    /// Where `path`, a path of the project, leads.
    fn where_it_leads(&self, path: &Path) -> Place {
        match std::path::absolute(path) {
            Ok(path) => self.boundary.locate(&path),
            Err(_) => Place::Outside,
        }
    }

    /// The regular file inside the project that `path` is or leads to, if it is or
    /// leads to one: what may be opened in its place.
    fn file(&self, path: &Path) -> Option<PathBuf> {
        // Most directories have no ignore file, and most ignore files are files.
        let file_type = path.symlink_metadata().ok()?.file_type();
        if file_type.is_file() {
            return Some(path.to_path_buf());
        }
        if !file_type.is_symlink() {
            return None;
        }
        match self.where_it_leads(path) {
            Place::Inside(file) => file
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_file())
                .then_some(file),
            _ => None,
        }
    }
}

/// The ignore files of a project, as a run reads them that keeps to its project:
/// the `.gitignore` and `.ignore` files of its directories, each of them only if it
/// is a regular file inside the project (or a link to one).
///
/// The rules and the way they add up are those of the walk that reads the ignore
/// files otherwise (the `ignore` crate): a file decides about what lies below its
/// directory, the file of a deeper directory before the one of a directory above
/// it, `.ignore` before `.gitignore`, and a pattern that takes back (`!`) before
/// what it takes back. What is not read here is everything from outside the
/// project: the global gitignore of the user, `.git/info/exclude` (which a
/// worktree keeps elsewhere), and an ignore file that is a link out of the project.
///
/// The files of a directory are read when the first entry of the directory is
/// asked about, and kept.
#[derive(Debug)]
pub(crate) struct IgnoreFiles {
    project: Project,
    root: PathBuf,
    directories: Mutex<HashMap<PathBuf, Arc<Rules>>>,
}

/// The rules of the ignore files of one directory, and those of the directory
/// above it.
#[derive(Debug)]
struct Rules {
    ignore: Gitignore,
    gitignore: Gitignore,
    above: Option<Arc<Rules>>,
}

impl IgnoreFiles {
    /// The ignore files of the project at `root`.
    pub(crate) fn of(root: &Path, project: Project) -> Self {
        Self {
            project,
            root: root.to_path_buf(),
            directories: Mutex::new(HashMap::new()),
        }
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
        by_ignore.or(by_gitignore).is_ignore()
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

    /// The rules of the ignore file `name` of `directory`; none if there is no such
    /// file, or none that a run may read which keeps to its project.
    fn read(&self, directory: &Path, name: &str) -> Gitignore {
        let Some(file) = self.project.file(&directory.join(name)) else {
            return Gitignore::empty();
        };
        let mut builder = GitignoreBuilder::new(directory);
        // A line that is no pattern is no rule, as for the walk that reads the
        // files otherwise.
        let _ = builder.add(file);
        builder.build().unwrap_or_else(|_| Gitignore::empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CancellationToken, DirectoryScanner, ScanListing, ScanRequest};
    use std::collections::HashSet;
    use std::fs;

    /// The scan of the project at `root`, keeping to it or not.
    fn scan(root: &Path, keep: bool) -> ScanListing {
        DirectoryScanner::new(HashSet::new())
            .with_keep_to_project(keep)
            .scan(
                &ScanRequest::project(root, None),
                &CancellationToken::new(),
                |_| {},
            )
            .unwrap()
    }

    /// The paths of `items` below `root`, with `/`, sorted.
    fn names(root: &Path, items: &[crate::FileItem]) -> Vec<String> {
        let mut names: Vec<String> = items
            .iter()
            .map(|item| {
                let below = item.path.strip_prefix(root).unwrap();
                below.to_string_lossy().replace('\\', "/")
            })
            .collect();
        names.sort();
        names
    }

    fn write(root: &Path, file: &str, content: &str) {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// A project whose ignore files do everything ignore files do: hide files and
    /// directories, from the root and from below, take back what a file above has
    /// hidden, and disagree with each other.
    fn project_with_ignore_files() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        for file in [
            "keep.txt",
            "debug.log",
            "important.log",
            "build/out.bin",
            "build/.gitignore",
            "src/main.rs",
            "src/main.log",
            "src/generated/code.rs",
            "src/generated/keep.rs",
            "src/deep/er/trace.log",
            "src/deep/er/kept.log",
            "src/deep/notes.tmp",
            "docs/guide.md",
            "docs/draft.md",
            "docs/drafts/a.md",
            "vendor/lib/x.rs",
            "vendor/lib/README.md",
            "only-here/a.txt",
        ] {
            write(&root, file, "content\n");
        }
        write(
            &root,
            ".gitignore",
            "*.log\n!important.log\n/build/\nvendor/\n*.tmp\n",
        );
        write(&root, "src/.gitignore", "generated/*\n!generated/keep.rs\n");
        write(
            &root,
            "src/deep/er/.gitignore",
            "!kept.log\n# a comment\n\n",
        );
        // `.ignore` decides before `.gitignore`, whichever directory they are in.
        write(&root, ".ignore", "draft.md\n!*.tmp\n");
        write(&root, "docs/.ignore", "drafts/\n");
        write(&root, "only-here/.gitignore", "/a.txt\n");
        (dir, root)
    }

    /// What a scan lists does not depend on who reads the ignore files: the walk,
    /// or the scan that keeps to its project.
    #[test]
    fn the_ignore_files_decide_the_same_whoever_reads_them() {
        let (_dir, root) = project_with_ignore_files();
        let by_the_walk = names(&root, &scan(&root, false).items);
        let kept = names(&root, &scan(&root, true).items);
        assert_eq!(kept, by_the_walk);
        // And they have decided something.
        for listed in [
            "important.log",
            "src/generated/keep.rs",
            "src/deep/er/kept.log",
            "src/deep/notes.tmp",
            "docs/guide.md",
        ] {
            assert!(kept.contains(&listed.to_string()), "{listed}: {kept:?}");
        }
        for hidden in [
            "debug.log",
            "build",
            "vendor",
            "src/main.log",
            "src/generated/code.rs",
            "src/deep/er/trace.log",
            "docs/draft.md",
            "docs/drafts",
            "only-here/a.txt",
        ] {
            assert!(!kept.contains(&hidden.to_string()), "{hidden}: {kept:?}");
        }

        // Switched off, they decide nothing, for either.
        let all = |keep: bool| {
            let listing = DirectoryScanner::new(HashSet::new())
                .with_ignore_files(false)
                .with_keep_to_project(keep)
                .scan(
                    &ScanRequest::project(&root, None),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap();
            names(&root, &listing.items)
        };
        assert_eq!(all(true), all(false));
        assert!(all(true).contains(&"debug.log".to_string()));
    }

    /// The custom patterns of a scan are reported as active by the entries they
    /// decide about, and an entry an ignore file hides is none of them: that, too,
    /// is the same whoever reads the ignore files.
    #[test]
    fn the_active_patterns_are_the_same_whoever_reads_the_ignore_files() {
        let (_dir, root) = project_with_ignore_files();
        let active = |keep: bool| {
            let patterns = ["*.log", "*.md", "*.bin", "nothing-like-this"];
            DirectoryScanner::new(patterns.iter().map(|pattern| pattern.to_string()).collect())
                .with_keep_to_project(keep)
                .scan(
                    &ScanRequest::project(&root, None),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap()
                .active_ignore_patterns
        };
        assert_eq!(active(true), active(false));
        assert_eq!(
            active(true),
            HashSet::from(["*.log".to_string(), "*.md".to_string()])
        );
    }

    /// The rules git keeps in its own directory are no rules of a run that keeps
    /// to its project: a worktree keeps that directory elsewhere.
    #[test]
    fn what_git_keeps_beside_the_project_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let git = ".git";
        write(&root, "a.txt", "a\n");
        write(&root, "private.txt", "p\n");
        write(&root, &format!("{git}/info/exclude"), "private.txt\n");
        write(&root, ".gitignore", &format!("{git}/\n"));

        assert_eq!(
            names(&root, &scan(&root, false).items),
            [".gitignore", "a.txt"]
        );
        assert_eq!(
            names(&root, &scan(&root, true).items),
            [".gitignore", "a.txt", "private.txt"]
        );
    }

    /// An ignore file that is a link out of the project is not read: its lines are
    /// no rules, so what a scan lists says nothing about what the file holds. One
    /// that is a link to a file of the project is an ignore file.
    #[cfg(unix)]
    #[test]
    fn an_ignore_file_that_is_a_link_out_of_the_project_is_not_read() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        for file in [
            "hunter2",
            "sub/hunter2",
            "sub/other.txt",
            "linked/hidden.txt",
            "linked/shown.txt",
        ] {
            write(&root, file, "content\n");
        }
        // Beside the project: a file whose lines somebody would like to learn.
        write(dir.path(), "outside/secret.txt", "hunter2\n");
        write(&root, "rules/shared", "hidden.txt\n");
        symlink("../outside/secret.txt", root.join(".gitignore")).unwrap();
        symlink(
            dir.path().join("outside/secret.txt"),
            root.join("sub/.ignore"),
        )
        .unwrap();
        symlink("../rules/shared", root.join("linked/.gitignore")).unwrap();

        // The walk reads them all.
        let by_the_walk = scan(&root, false);
        assert!(!names(&root, &by_the_walk.items).contains(&"hunter2".to_string()));

        let kept = scan(&root, true);
        assert_eq!(
            names(&root, &kept.items),
            [
                "hunter2",
                "linked",
                "linked/.gitignore",
                "linked/shown.txt",
                "rules",
                "rules/shared",
                "sub",
                "sub/hunter2",
                "sub/other.txt",
            ]
        );
        // The links themselves are named as what they are.
        assert_eq!(
            names(&root, &kept.links_out_of_project),
            [".gitignore", "sub/.ignore"]
        );

        // Whatever the file beside the project says, or whether it is there.
        fs::write(dir.path().join("outside/secret.txt"), "other.txt\n").unwrap();
        assert_eq!(
            names(&root, &scan(&root, true).items),
            names(&root, &kept.items)
        );
        fs::remove_file(dir.path().join("outside/secret.txt")).unwrap();
        assert_eq!(
            names(&root, &scan(&root, true).items),
            names(&root, &kept.items)
        );
    }

    /// A FIFO holds whoever opens it until somebody writes to it. A scan that keeps
    /// to its project opens none: not as an entry, not as an ignore file, not
    /// through a link. (The test would not end otherwise.)
    #[cfg(unix)]
    #[test]
    fn what_is_no_file_is_not_opened() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        write(&root, "a.txt", "a\n");
        write(&root, "sub/b.txt", "b\n");
        let fifo = |path: PathBuf| {
            let name = CString::new(path.as_os_str().as_bytes()).unwrap();
            // SAFETY: `name` ends with a NUL byte and lives longer than the call.
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o644) }, 0);
        };
        fifo(root.join("pipe.txt"));
        fifo(root.join("sub/.gitignore"));
        symlink("pipe.txt", root.join("to-pipe.txt")).unwrap();

        let kept = scan(&root, true);
        assert_eq!(names(&root, &kept.items), ["a.txt", "sub", "sub/b.txt"]);
        assert_eq!(
            names(&root, &kept.special_files),
            ["pipe.txt", "sub/.gitignore", "to-pipe.txt"]
        );
        assert!(kept.links_out_of_project.is_empty());

        let project = Project::at(&root);
        assert_eq!(project.named_entry(&root.join("pipe.txt")), Entry::Special);
        assert_eq!(
            project.named_entry(&root.join("to-pipe.txt")),
            Entry::Special
        );
        assert_eq!(project.named_entry(&root.join("a.txt")), Entry::Ordinary);
        assert_eq!(project.named_entry(&root.join("sub")), Entry::Ordinary);
    }
}
