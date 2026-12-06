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

/// The names an entry has that is metadata of a version control system.
const METADATA_NAMES: [&str; 4] = [".git", ".hg", ".svn", ".jj"];

/// `true` if an entry of this name is metadata of a version control system: no
/// scan lists it.
pub(crate) fn is_metadata(name: &OsStr) -> bool {
    METADATA_NAMES
        .iter()
        .any(|metadata| name.eq_ignore_ascii_case(metadata))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_of_metadata_are_told_from_the_names_of_content() {
        for name in [".git", ".hg", ".svn", ".jj", ".GIT", ".Git", ".HG"] {
            assert!(is_metadata(OsStr::new(name)), "{name}");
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
