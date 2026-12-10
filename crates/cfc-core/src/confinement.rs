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
//! - **Nothing a version control system keeps for itself.** No scan lists `.git`
//!   and its like ([`vcs`](crate::vcs)); a run that does not keep to its project
//!   still reads a file in there that its caller names, and a link that leads
//!   there. This one does neither: its caller is a program, which may have been
//!   told by what it has read to name `.git/config`.
//! - **No rules from outside.** Of the ignore files only the `.gitignore` and
//!   `.ignore` files inside the project are read, and none of them through a link
//!   that leads out of it
//!   ([`IgnoreFiles`](crate::ignore_files::IgnoreFiles)). Those of the directories
//!   above the project are read only as far as the caller says the run may read
//!   there, by the same rule.
//!
//! Everything here says what is so when it is asked. It is no protection against a
//! project that is changed while it is read.

use crate::boundary::{Boundary, Place};
use std::path::{Path, PathBuf};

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
    /// A link that leads to what a version control system keeps for itself inside
    /// the project ([`vcs`](crate::vcs)): what no scan lists, under another name.
    LinkIntoVcsMetadata,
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
            Place::Inside(target) if self.is_vcs_metadata(&target) => Entry::LinkIntoVcsMetadata,
            // `metadata` would follow links again; the path is one without them.
            Place::Inside(target) => match target.symlink_metadata() {
                Ok(target) if !target.is_file() && !target.is_dir() => Entry::Special,
                _ => Entry::Ordinary,
            },
            // To nothing, inside the project: there is nothing to open.
            _ => Entry::Ordinary,
        }
    }

    /// `true` if `resolved`, a path inside the project as the file system resolves
    /// it, lies in what a version control system keeps for itself.
    fn is_vcs_metadata(&self, resolved: &Path) -> bool {
        self.boundary
            .directories()
            .filter_map(|directory| resolved.strip_prefix(directory).ok())
            .any(crate::vcs::lies_in_metadata)
    }

    /// Where `path`, a path of the project, leads.
    fn where_it_leads(&self, path: &Path) -> Place {
        match std::path::absolute(path) {
            Ok(path) => self.boundary.locate(&path),
            Err(_) => Place::Outside,
        }
    }

    /// The directory of the project, as a boundary: what lies inside it.
    pub(crate) fn boundary(&self) -> &Boundary {
        &self.boundary
    }
}

/// The regular file inside `boundary` that `path` is or leads to, if it is or leads
/// to one: what a reader that must not leave the boundary may open in its place.
/// `path` is a path whose directory lies inside the boundary.
pub(crate) fn regular_file_within(boundary: &Boundary, path: &Path) -> Option<PathBuf> {
    // Most directories have no ignore file, and most ignore files are files.
    let file_type = path.symlink_metadata().ok()?.file_type();
    if file_type.is_file() {
        return Some(path.to_path_buf());
    }
    if !file_type.is_symlink() {
        return None;
    }
    match boundary.locate(&std::path::absolute(path).ok()?) {
        Place::Inside(file) => file
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file())
            .then_some(file),
        _ => None,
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

    /// The files a scan of the project at `root` lists, keeping to it or not,
    /// below `root`, with `/`, sorted.
    fn files(root: &Path, keep: bool) -> Vec<String> {
        let mut items = scan(root, keep).items;
        items.retain(|item| !item.is_directory);
        names(root, &items)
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

    /// The exclude file of a repository is an ignore file of a run that keeps to
    /// its project where the repository keeps it in its working tree: a regular
    /// file `.git/info/exclude`. It decides for the repository the project is,
    /// for one inside the project, and after the `.gitignore` files, as for git.
    #[test]
    fn the_exclude_file_in_the_working_tree_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        write(&root, "a.txt", "a\n");
        write(&root, "private.txt", "p\n");
        write(&root, "kept.log", "k\n");
        write(&root, ".git/info/exclude", "private.txt\n*.log\n");
        write(&root, ".gitignore", "!kept.log\n");
        write(&root, "nested/.git/info/exclude", "local/\n");
        write(&root, "nested/local/notes.txt", "n\n");
        write(&root, "nested/private.txt", "p\n");
        write(&root, "nested/b.txt", "b\n");
        // A directory of that name elsewhere is none of the nested repository.
        write(&root, "local/c.txt", "c\n");

        let expected = [
            ".gitignore",
            "a.txt",
            "kept.log",
            "local/c.txt",
            "nested/b.txt",
        ];
        assert_eq!(files(&root, false), expected);
        assert_eq!(files(&root, true), expected);
    }

    /// The exclude file is read only where it lies: a `.git` that is a file names
    /// a directory elsewhere (a linked worktree, a submodule), and a run that
    /// keeps to its project does not follow it there, as it follows no link on
    /// the way to the file. What such a file would have hidden is listed, and
    /// nothing is told about what it says.
    #[test]
    fn an_exclude_file_that_is_kept_elsewhere_is_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let elsewhere = dir.path().join("elsewhere");
        write(&root, "a.txt", "a\n");
        write(&root, "private.txt", "p\n");
        write(&elsewhere, "gitdir/info/exclude", "private.txt\n");
        write(&elsewhere, "rules", "private.txt\n");
        let listed = |keep: bool| files(&root, keep);

        // The file of a worktree or a submodule.
        let named = elsewhere.join("gitdir");
        write(&root, ".git", &format!("gitdir: {}\n", named.display()));
        assert_eq!(listed(false), ["a.txt"]);
        assert_eq!(listed(true), ["a.txt", "private.txt"]);
        std::fs::remove_file(root.join(".git")).unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            // The file, its directory or `.git` is a link: out of the project,
            // or to a place inside it.
            write(&root, "inside/rules", "private.txt\n");
            write(&root, "inside/info/exclude", "private.txt\n");
            let exclude = root.join(".git/info/exclude");
            for target in [elsewhere.join("rules"), root.join("inside/rules")] {
                std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
                symlink(&target, &exclude).unwrap();
                assert_eq!(
                    listed(false),
                    ["a.txt", "inside/info/exclude", "inside/rules"]
                );
                assert_eq!(
                    listed(true),
                    [
                        "a.txt",
                        "inside/info/exclude",
                        "inside/rules",
                        "private.txt"
                    ]
                );
                std::fs::remove_dir_all(root.join(".git")).unwrap();
            }
            for target in [elsewhere.join("gitdir/info"), root.join("inside/info")] {
                std::fs::create_dir_all(root.join(".git")).unwrap();
                symlink(&target, root.join(".git/info")).unwrap();
                assert_eq!(
                    listed(false),
                    ["a.txt", "inside/info/exclude", "inside/rules"]
                );
                assert_eq!(
                    listed(true),
                    [
                        "a.txt",
                        "inside/info/exclude",
                        "inside/rules",
                        "private.txt"
                    ]
                );
                std::fs::remove_dir_all(root.join(".git")).unwrap();
            }
            symlink(elsewhere.join("gitdir"), root.join(".git")).unwrap();
            assert_eq!(
                listed(false),
                ["a.txt", "inside/info/exclude", "inside/rules"]
            );
            assert_eq!(
                listed(true),
                [
                    "a.txt",
                    "inside/info/exclude",
                    "inside/rules",
                    "private.txt"
                ]
            );
        }
    }

    /// The global gitignore of the user decides for a run that keeps to its
    /// project as for any other, and last: an ignore file of the project takes
    /// back what it hides.
    #[test]
    fn the_global_gitignore_of_the_user_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        write(&root, "a.txt", "a\n");
        write(&root, ".env", "KEY=1\n");
        write(&root, "sub/.env", "KEY=2\n");
        write(&root, "sub/.idea/workspace.xml", "<x/>\n");
        write(&root, "shown/.env", "KEY=3\n");
        write(&root, "shown/.gitignore", "!.env\n");
        let global = || {
            let mut builder = ignore::gitignore::GitignoreBuilder::new("");
            for pattern in [".env", ".idea/"] {
                builder.add_line(None, pattern).unwrap();
            }
            builder.build().unwrap()
        };

        for keep in [false, true] {
            let mut items = DirectoryScanner::new(HashSet::new())
                .with_global_gitignore(global())
                .with_keep_to_project(keep)
                .scan(
                    &ScanRequest::project(&root, None),
                    &CancellationToken::new(),
                    |_| {},
                )
                .unwrap()
                .items;
            items.retain(|item| !item.is_directory);
            assert_eq!(
                names(&root, &items),
                ["a.txt", "shown/.env", "shown/.gitignore"],
                "keeping to the project: {keep}"
            );
        }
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
