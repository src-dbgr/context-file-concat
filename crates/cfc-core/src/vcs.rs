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

/// The root of the Git repository `directory` lies in, as the file system
/// resolves it: `directory` itself if it has a `.git` entry
/// (a directory, or the file of a worktree or a submodule), or the nearest
/// directory above it that has one. `None` in no repository, and for a
/// directory that cannot be resolved.
///
/// This is where git begins to apply the ignore files of a repository, and so
/// the directory a run that keeps to its project
/// ([`Concat::keep_to_project`](crate::Concat::keep_to_project)) is told to read
/// them in ([`Concat::parent_ignore_files_within`](crate::Concat::parent_ignore_files_within))
/// by a caller whose project was chosen by whoever runs it. To find it, the
/// directories above `directory` are asked whether they have such an entry, and
/// nothing else is looked at. A caller that must not look above the directories
/// it was given (a server, whose projects are named by a program) does not ask
/// this: it passes those directories.
///
/// What the environment says about a repository (`GIT_DIR`) is not asked.
pub fn repository_root(directory: &Path) -> Option<PathBuf> {
    let resolved = directory.canonicalize().ok()?;
    resolved
        .ancestors()
        .find(|directory| has_repository(directory))
        .map(Path::to_path_buf)
}

/// The entry of `directory` that makes it the root of a Git repository, if it has
/// one: the directory of the repository, or the file that names it.
#[cfg_attr(not(feature = "git"), allow(dead_code))]
pub(crate) fn git_directory(directory: &Path) -> PathBuf {
    directory.join(GIT)
}

/// Where the repository at `repository` (the root of a working tree) keeps the
/// ignore rules that are not part of the project: `info/exclude` of its common
/// directory, as git finds it. `None` if the `.git` entry names no repository.
/// Whether the file is there is for the caller to ask.
///
/// - `.git` is a directory (or a link to one): `.git/info/exclude`.
/// - `.git` is a file (a linked worktree, a submodule): its content is
///   `gitdir: <path>`, the directory git keeps for this working tree, relative to
///   the working tree if it is not absolute. A linked worktree shares the rules of
///   its repository: its directory has a file `commondir` that names the common
///   directory (relative to the directory it lies in), which is where
///   `info/exclude` is read from. A submodule has no such file, and its own
///   `info/exclude`. The directory is named as the file system resolves it.
///
/// What the environment says about a repository (`GIT_DIR`, `GIT_COMMON_DIR`) is
/// not asked: it names one repository, and a scan may meet several.
pub(crate) fn exclude_file(repository: &Path) -> Option<PathBuf> {
    located_exclude_file(repository).map(|(file, _)| file)
}

/// The exclude file of the repository at `repository` for a reader that keeps to
/// the project ([`Concat::keep_to_project`](crate::Concat::keep_to_project)):
/// `.git/info/exclude`, if it is kept in the working tree itself. That is a
/// regular file `exclude` in a directory `info` in a directory `.git`, none of
/// them a symbolic link (or, on Windows, a junction): the file is then one that
/// lies where its path says, below `repository`. `None` for everything else,
/// which is not looked at any further:
///
/// - a `.git` that is a file (a linked worktree, a submodule) names a directory
///   elsewhere, and such a reader does not follow it there;
/// - a link on the way may lead anywhere, and what a scan then lists would tell
///   what the file at its end says, pattern by pattern.
///
/// Three looks at entries by their names, without following a link; one for a
/// directory that has no `.git`.
pub(crate) fn exclude_file_kept_in_place(repository: &Path) -> Option<PathBuf> {
    let file_type = |path: &Path| Some(path.symlink_metadata().ok()?.file_type());
    let dot_git = repository.join(GIT);
    let info = dot_git.join("info");
    let exclude = info.join("exclude");
    // `is_dir` and `is_file` are `false` for a link, whatever it leads to.
    (file_type(&dot_git)?.is_dir() && file_type(&info)?.is_dir() && file_type(&exclude)?.is_file())
        .then_some(exclude)
}

/// What the `.git` entry of a working tree is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GitEntry {
    /// The directory of the repository (or a link to it).
    Directory,
    /// A file that names the directory: a linked worktree, a submodule.
    File,
}

/// [`exclude_file`], and what the `.git` entry is that led to it: whoever looks
/// for the file only in a `.git` directory finds it for the one kind and not for
/// the other.
pub(crate) fn located_exclude_file(repository: &Path) -> Option<(PathBuf, GitEntry)> {
    common_dir(repository).map(|(common, entry)| (common.join("info").join("exclude"), entry))
}

/// The largest `.git` file that is read: git reads none above a megabyte either.
/// The same holds for `commondir`, which is a path as well.
const GIT_FILE_LIMIT: u64 = 1 << 20;

/// What a `.git` file begins with before it names the directory.
const GIT_FILE_PREFIX: &str = "gitdir: ";

/// The directory the repository of the working tree at `repository` keeps what
/// its working trees share (see [`exclude_file`]). Each file is read once, and
/// only a regular file of a size a path can have: a `.git` or a `commondir` that
/// is something else (a link to a device, which never ends) names nothing.
fn common_dir(repository: &Path) -> Option<(PathBuf, GitEntry)> {
    let dot_git = repository.join(GIT);
    let metadata = dot_git.metadata().ok()?;
    if metadata.is_dir() {
        return Some((dot_git, GitEntry::Directory));
    }
    let content = small_file(&dot_git, &metadata)?;
    let named = without_line_end(content.strip_prefix(GIT_FILE_PREFIX)?);
    if named.is_empty() {
        return None;
    }
    // An absolute path replaces what it is joined to.
    let git_dir = repository.join(named);
    let commondir = git_dir.join("commondir");
    let common = match commondir.metadata() {
        // A linked worktree. A `commondir` that cannot be read names nothing.
        Ok(metadata) => {
            let named = small_file(&commondir, &metadata)?;
            git_dir.join(without_line_end(&named))
        }
        Err(_) => git_dir,
    };
    Some((common.canonicalize().unwrap_or(common), GitEntry::File))
}

/// The text of the file at `path`, whose `metadata` this is, if it is a regular
/// file no larger than a `.git` file may be ([`GIT_FILE_LIMIT`]).
fn small_file(path: &Path, metadata: &std::fs::Metadata) -> Option<String> {
    if !metadata.is_file() || metadata.len() > GIT_FILE_LIMIT {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// `line` without the line ends at its end, which is all git takes off the path
/// in a `.git` file and in `commondir`.
fn without_line_end(line: &str) -> &str {
    line.trim_end_matches(['\n', '\r'])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The repository of a directory is the nearest one, itself included, and
    /// there is none where no directory above has a `.git` entry within reach.
    #[test]
    fn the_repository_of_a_directory_is_the_nearest_with_a_git_entry() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let repo = base.join("repo");
        let nested = repo.join("tools/nested");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("backend/src")).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        // The file a worktree or a submodule has in the place of the directory.
        std::fs::write(nested.join(".git"), "gitdir: elsewhere\n").unwrap();

        assert_eq!(repository_root(&repo), Some(repo.clone()));
        assert_eq!(
            repository_root(&repo.join("backend/src")),
            Some(repo.clone())
        );
        assert_eq!(repository_root(&repo.join("tools")), Some(repo.clone()));
        assert_eq!(repository_root(&nested), Some(nested.clone()));
        // Out and back in is the directory it resolves to.
        assert_eq!(
            repository_root(&repo.join("backend/../tools/nested")),
            Some(nested)
        );
        assert_eq!(repository_root(&repo.join("missing")), None);
        // Above the repository there is none, unless the machine keeps its
        // temporary directory in one.
        if !base.ancestors().any(has_repository) {
            assert_eq!(repository_root(&base), None);
        }
    }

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

    /// The exclude file of a repository is where git reads it: in `.git`, in the
    /// common directory of a linked worktree, in the directory of a submodule.
    #[test]
    fn the_exclude_file_is_that_of_the_common_directory() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let write = |file: PathBuf, content: &str| {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        };
        let main = base.join("main");
        std::fs::create_dir_all(main.join(".git/info")).unwrap();
        assert_eq!(exclude_file(&main), Some(main.join(".git/info/exclude")));
        let entry = |tree: &Path| located_exclude_file(tree).map(|(_, entry)| entry);
        assert_eq!(entry(&main), Some(GitEntry::Directory));

        // A linked worktree: its directory names the common one, relative to
        // itself or absolute, with whatever line end.
        let linked = base.join("linked");
        let its_git_dir = main.join(".git/worktrees/linked");
        write(
            linked.join(".git"),
            &format!("gitdir: {}\n", its_git_dir.display()),
        );
        let absolute = format!("{}\r\n", main.join(".git").display());
        for commondir in ["../..\n", "../..", absolute.as_str()] {
            write(its_git_dir.join("commondir"), commondir);
            assert_eq!(
                exclude_file(&linked),
                Some(main.join(".git").join("info").join("exclude")),
                "{commondir:?}"
            );
        }

        assert_eq!(entry(&linked), Some(GitEntry::File));

        // A submodule: a relative path, no common directory.
        let submodule = main.join("vendor").join("module");
        std::fs::create_dir_all(main.join(".git/modules/module")).unwrap();
        write(
            submodule.join(".git"),
            "gitdir: ../../.git/modules/module\n",
        );
        assert_eq!(
            exclude_file(&submodule),
            Some(
                main.join(".git/modules/module")
                    .join("info")
                    .join("exclude")
            )
        );

        // A `commondir` that is no file, or too large to be a path, names
        // nothing: it is not read.
        std::fs::remove_file(its_git_dir.join("commondir")).unwrap();
        std::fs::create_dir(its_git_dir.join("commondir")).unwrap();
        assert_eq!(exclude_file(&linked), None);
        std::fs::remove_dir(its_git_dir.join("commondir")).unwrap();
        let too_large = "x".repeat(GIT_FILE_LIMIT as usize + 1);
        write(its_git_dir.join("commondir"), &too_large);
        assert_eq!(exclude_file(&linked), None);
        #[cfg(unix)]
        {
            // A file that never ends.
            std::fs::remove_file(its_git_dir.join("commondir")).unwrap();
            std::os::unix::fs::symlink("/dev/zero", its_git_dir.join("commondir")).unwrap();
            assert_eq!(exclude_file(&linked), None);
            let endless = base.join("endless");
            std::fs::create_dir_all(&endless).unwrap();
            std::os::unix::fs::symlink("/dev/zero", endless.join(".git")).unwrap();
            assert_eq!(exclude_file(&endless), None);
        }
        write(linked.join(".git"), &format!("gitdir: {too_large}\n"));
        assert_eq!(exclude_file(&linked), None);

        // No repository: nothing, a file that says something else, no path.
        let none = base.join("none");
        std::fs::create_dir_all(&none).unwrap();
        assert_eq!(exclude_file(&none), None);
        for content in ["", "gitdir: ", "gitdir: \n", "gitdir:x", "something else\n"] {
            write(none.join(".git"), content);
            assert_eq!(exclude_file(&none), None, "{content:?}");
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
