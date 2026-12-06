//! What a version control system keeps inside a working tree for itself: the one
//! place that knows the names.
//!
//! A scan lists the files of a project. The directory a version control system
//! keeps its own data in is none of them: it holds the history of the project, not
//! the project, and it can hold what must not leave the machine (`.git/config`
//! names the remotes, with the credentials somebody wrote into their addresses).
//! So no scan lists such an entry or anything below it, whatever the ignore files
//! and the patterns say and whether or not they are asked
//! ([`DirectoryScanner`](crate::DirectoryScanner)). That is no ignore rule: an
//! ignore rule is a preference of the project and can be switched off, this is what
//! a project is not.
//!
//! A link that leads there is the same content under another name: no scan lists
//! it either, and the scan names it ([`ScanListing::links_into_vcs_metadata`]).
//!
//! [`ScanListing::links_into_vcs_metadata`]: crate::ScanListing::links_into_vcs_metadata
//!
//! A scan is what nobody named. A file in there that a caller names is read like
//! any file a scan does not list, unless the run keeps to its project
//! ([`confinement`](crate::confinement)): its names are written by a program,
//! and it looks at nothing with one of these names in its path, nor at a link that
//! leads there.
//!
//! The names are the ones a tool reserves for itself at every depth, so that an
//! entry of that name can be nothing else:
//!
//! | Name   | Whose                                                                  |
//! | ------ | ---------------------------------------------------------------------- |
//! | `.git` | Git: the repository, or the file that names it (worktree, submodule)   |
//! | `.hg`  | Mercurial: the repository (`.hg/hgrc` names the remotes)               |
//! | `.svn` | Subversion: the administrative area (in every directory before 1.7)    |
//! | `.jj`  | Jujutsu: the repository (which holds a Git repository)                 |
//!
//! The list is short on purpose. A name that is also a word (`CVS`, `RCS`,
//! `_darcs`) can be a directory of the project, and a file of rules that is part
//! of the project (`.gitignore`, `.gitattributes`, `.hgignore`) is content.
//!
//! The name is compared without regard to ASCII case: on a file system that does
//! not tell the cases apart `.GIT` is the same directory, and git treats it so.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The names an entry has that is metadata of a version control system.
const METADATA_NAMES: [&str; 4] = [".git", ".hg", ".svn", ".jj"];

/// `true` if an entry of this name is metadata of a version control system: no
/// scan lists it.
pub(crate) fn is_metadata(name: &OsStr) -> bool {
    METADATA_NAMES
        .iter()
        .any(|metadata| name.eq_ignore_ascii_case(metadata))
}

/// `true` if `below`, a path from the root of a project down to an entry, names
/// metadata of a version control system or something inside it: one of its names
/// is one of the names ([`is_metadata`]). Nothing is asked of the file system.
pub(crate) fn lies_in_metadata(below: &Path) -> bool {
    below
        .components()
        .any(|component| is_metadata(component.as_os_str()))
}

/// `true` if `path` names what a version control system keeps for itself, or
/// something inside it: by its names as they are written, or by the names of what
/// it leads to.
///
/// This is the question about a directory that is to be a project for a caller
/// that must not read such metadata (a run that keeps to its project,
/// [`Concat::keep_to_project`](crate::Concat::keep_to_project); a server, about
/// the directories it serves and the roots its calls name). The rule about the
/// entries of a project is of no use if the project may be `.git` itself.
///
/// The whole path is judged, not the part below some directory: there is nothing
/// to scan in a directory that lies in such metadata, wherever that is.
///
/// - The names as written decide first, without the file system: `.git/info`,
///   `.GIT`, and a path in there that does not exist (so that the answer does not
///   tell what exists in there).
/// - Then the path as the file system resolves it, for a path that gets there
///   under other names: through a link (`gdir -> .git`), or by the short name
///   Windows keeps for a long one (`GIT~1`), which resolving replaces by the name
///   on disk. Where the path does not exist, the part of it that does is
///   resolved, so that the answer is the same for what exists behind such a name
///   and what does not.
///
/// A relative path is taken from the working directory. Whoever must not look at
/// a path at all (it may lie outside of what the caller may read) decides that
/// before asking this.
pub fn lies_in_vcs_metadata(path: &Path) -> bool {
    let Ok(path) = std::path::absolute(path) else {
        return false;
    };
    lies_in_metadata(&path)
        || path
            .ancestors()
            .find_map(|existing| existing.canonicalize().ok())
            .is_some_and(|resolved| lies_in_metadata(&resolved))
}

/// `true` if the link at `link`, an entry of the project that the file system
/// resolves to `resolved_root`, leads into what a version control system keeps
/// for itself: the same content as the entries no scan lists, under another name
/// (`notes.txt -> .git/config`).
///
/// The link is resolved by the file system, wherever it leads. What it leads to
/// is judged by its names below the project if it lies there (the project may be
/// a directory of such metadata itself, for a scan that was asked for one), and
/// by all of its names otherwise. A link that leads nowhere leads to no metadata.
pub(crate) fn link_leads_into_metadata(link: &Path, resolved_root: &Path) -> bool {
    link.canonicalize()
        .is_ok_and(|target| lies_in_metadata(target.strip_prefix(resolved_root).unwrap_or(&target)))
}

/// The entry that makes a directory the root of a Git repository.
const GIT: &str = ".git";

/// `true` if `directory` is the root of a Git repository (of its working tree):
/// it has a `.git` entry, be it the directory of a repository or the file a
/// worktree or a submodule has in its place. This is where the ignore files of a
/// repository begin ([`ignore_files`](crate::ignore_files)).
///
/// Only Git is asked about: the ignore files a scan reads are those of Git.
pub(crate) fn has_repository(directory: &Path) -> bool {
    directory.join(GIT).symlink_metadata().is_ok()
}

/// Where the repository at `repository` keeps the ignore rules that are not part
/// of the project (`.git/info/exclude`), if its `.git` is a directory.
pub(crate) fn exclude_file(repository: &Path) -> PathBuf {
    repository.join(GIT).join("info").join("exclude")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory lies in such metadata by its names, in any case, whether it is
    /// there or not, and by where it leads.
    #[test]
    fn a_directory_in_vcs_metadata_is_told_by_its_names_and_by_where_it_leads() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(project.join(".git/info")).unwrap();
        std::fs::create_dir_all(project.join("src")).unwrap();

        for inside in [
            ".git",
            ".git/info",
            ".git/missing",
            ".git/missing/deeper",
            ".GIT",
            ".Git/info",
            "src/.hg",
            "missing/.svn/pristine",
        ] {
            assert!(lies_in_vcs_metadata(&project.join(inside)), "{inside}");
        }
        for beside in ["", "src", "src/missing", "missing", ".github", "git"] {
            assert!(!lies_in_vcs_metadata(&project.join(beside)), "{beside}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(".git", project.join("gdir")).unwrap();
            symlink(project.join(".git/info"), project.join("src/info")).unwrap();
            symlink("src", project.join("to-src")).unwrap();
            for inside in [
                "gdir",
                "gdir/info",
                "gdir/missing",
                "src/info",
                "to-src/info",
            ] {
                assert!(lies_in_vcs_metadata(&project.join(inside)), "{inside}");
            }
            assert!(!lies_in_vcs_metadata(&project.join("to-src")));
            assert!(!lies_in_vcs_metadata(&project.join("to-src/missing")));
        }
    }

    #[test]
    fn the_names_of_metadata_are_told_from_the_names_of_content() {
        for name in [".git", ".hg", ".svn", ".jj", ".GIT", ".Git", ".HG"] {
            assert!(is_metadata(OsStr::new(name)), "{name}");
        }
        for (path, inside) in [
            (".git", true),
            (".git/config", true),
            ("vendor/module/.git", true),
            ("legacy/.HG/hgrc", true),
            ("a/.jj/repo/store/git/config", true),
            ("", false),
            ("src/main.rs", false),
            (".github/workflows/ci.yml", false),
            ("docs/git/.gitignore", false),
        ] {
            assert_eq!(lies_in_metadata(Path::new(path)), inside, "{path}");
        }
        for name in [
            ".gitignore",
            ".gitattributes",
            ".gitmodules",
            ".github",
            ".hgignore",
            "git",
            ".git2",
            "CVS",
            "",
        ] {
            assert!(!is_metadata(OsStr::new(name)), "{name}");
        }
    }
}
