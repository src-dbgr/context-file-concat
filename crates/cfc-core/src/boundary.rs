//! Which paths lie inside a set of directories: [`Boundary`].

use std::collections::VecDeque;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf, Prefix};

/// How many links are followed on the way of one path before the path is given up
/// as one that leads nowhere. More than a file system follows before it gives up
/// on a path itself.
const MAX_LINKS: usize = 64;

/// A set of directories, and the one rule for whether a path lies inside them.
///
/// This is for whoever reads files on behalf of somebody who must not read
/// anything else: a run that keeps to its project
/// ([`Concat::keep_to_project`](crate::Concat::keep_to_project)), a server and the
/// directories it serves. Such a caller has to decide where a path leads *before*
/// anything is read through it, and has to decide without looking at what lies
/// outside: an answer that depends on whether something exists out there tells
/// what exists out there.
///
/// So a path is not handed to the file system to be resolved. It is followed step
/// by step, name by name, links included, and the first step that leaves the
/// directories ends it: the path is [`Place::Outside`], and nothing of the file
/// system beyond that step has been touched.
///
/// What is looked at is what lies inside the directories, and, on the way from the
/// root of the file system down to one of them, the one entry a name names that is
/// not written as the next one on that way: it may be a link (the usual spelling
/// of a directory may lead through one: `/tmp`, a home directory on another
/// volume), which is followed by what it says under the same rule, or another
/// name of the next entry on the way (in another case where the file system does
/// not tell the cases apart, the short name Windows keeps for a long one), which is
/// that entry. Anything else is outside, whether it is there or not.
///
/// ```
/// use cfc_core::{Boundary, Place};
///
/// # fn main() -> std::io::Result<()> {
/// # let dir = tempfile::tempdir()?;
/// # std::fs::create_dir_all(dir.path().join("project/src"))?;
/// # let project = dir.path().join("project");
/// let mut boundary = Boundary::new();
/// boundary.add(&project)?;
///
/// assert!(matches!(boundary.locate(&project.join("src")), Place::Inside(_)));
/// // Out and back in is out: nothing is asked about `elsewhere`.
/// let around = project.join("../elsewhere/../project/src");
/// assert!(matches!(boundary.locate(&around), Place::Outside));
/// // Not there, but it would be inside.
/// assert!(matches!(boundary.locate(&project.join("missing")), Place::Unreadable(_)));
/// # Ok(())
/// # }
/// ```
///
/// The answer is that of the moment: it is no protection against a file system
/// that is changed between the answer and the read that follows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Boundary {
    directories: Vec<Directory>,
}

/// A directory of a [`Boundary`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct Directory {
    /// As the file system resolves it: absolute, without links, `.` or `..`.
    resolved: PathBuf,
}

/// Where a path lies, as a [`Boundary`] sees it.
#[derive(Debug)]
#[non_exhaustive]
pub enum Place {
    /// Inside one of the directories (or one of them): the path as the file system
    /// resolves it, every link followed and every name spelled as the file system
    /// spells it.
    Inside(PathBuf),
    /// Inside one of the directories as far as it goes, and not to be resolved: a
    /// part of it is not there or cannot be looked at, or its links lead in a
    /// circle. The error is what the file system said about the first such part.
    Unreadable(io::Error),
    /// Not inside any of the directories: the path leaves them on its way (even if
    /// it would come back), is none below a file system root they are on, or is
    /// not absolute.
    Outside,
}

impl Boundary {
    /// A boundary without directories: every path is outside of it.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `directory`, resolved by the file system now, and returns it as it was
    /// resolved. Fails if it cannot be resolved or is no directory.
    pub fn add(&mut self, directory: &Path) -> io::Result<&Path> {
        let resolved = directory.canonicalize()?;
        if !resolved.is_dir() {
            return Err(io::Error::other("not a directory"));
        }
        let position = match self
            .directories
            .iter()
            .position(|known| known.resolved == resolved)
        {
            Some(position) => position,
            None => {
                self.directories.push(Directory { resolved });
                self.directories.len() - 1
            }
        };
        Ok(&self.directories[position].resolved)
    }

    /// The directories, as the file system resolved them, in the order they were
    /// added.
    pub fn directories(&self) -> impl Iterator<Item = &Path> {
        self.directories
            .iter()
            .map(|directory| directory.resolved.as_path())
    }

    /// Where `path` lies. See [`Boundary`] for how that is decided.
    pub fn locate(&self, path: &Path) -> Place {
        let Some(mut walk) = Walk::begin(self, path) else {
            return Place::Outside;
        };
        while let Some(step) = walk.ahead.pop_front() {
            if !walk.take(step) {
                return Place::Outside;
            }
        }
        if let Some(circle) = walk.circle {
            // Its links lead in a circle inside the directories: it leads nowhere.
            return Place::Unreadable(circle);
        }
        if !self.holds(&walk.resolved) {
            // It ends on the way to a directory, not in one.
            return Place::Outside;
        }
        if let Some(error) = walk.unreadable {
            return Place::Unreadable(error);
        }
        // Every part of it was found inside and is no link: what the file system
        // makes of it now is the same path, with the names as they are on disk
        // (which a path may write in another case, or in a short form).
        match walk.resolved.canonicalize() {
            Ok(spelled) if self.holds(&spelled) => Place::Inside(spelled),
            Ok(_) => Place::Outside,
            Err(error) => Place::Unreadable(error),
        }
    }

    /// `true` if `resolved`, a path without links, is one of the directories or
    /// lies below one.
    fn holds(&self, resolved: &Path) -> bool {
        self.directories
            .iter()
            .any(|directory| resolved.starts_with(&directory.resolved))
    }

    /// `true` if `resolved`, a path without links, is on the way from the root of a
    /// file system to one of the directories (or is one of them).
    fn leads_to_a_directory(&self, resolved: &Path) -> bool {
        self.directories
            .iter()
            .any(|directory| directory.resolved.starts_with(resolved))
    }

    /// The root of the file system a directory is on that `path` begins at, in the
    /// spelling of that directory, and the rest of `path`.
    fn root_of<'a>(&self, path: &'a Path) -> Option<(PathBuf, &'a Path)> {
        let (root, below) = file_system_root(path)?;
        self.directories.iter().find_map(|directory| {
            let (of_directory, _) = file_system_root(&directory.resolved)?;
            (of_directory == root).then(|| {
                let spelled: PathBuf = directory
                    .resolved
                    .components()
                    .take_while(|part| matches!(part, Component::Prefix(_) | Component::RootDir))
                    .collect();
                (spelled, below)
            })
        })
    }
}

/// A step of a path.
#[derive(Debug)]
enum Step {
    /// `..`
    Up,
    Name(OsString),
}

/// The steps of `path`, which holds no root.
fn steps(path: &Path) -> impl Iterator<Item = Step> + '_ {
    path.components().filter_map(|component| match component {
        Component::Normal(name) => Some(Step::Name(name.to_os_string())),
        Component::ParentDir => Some(Step::Up),
        _ => None,
    })
}

/// A path that is being followed.
struct Walk<'a> {
    boundary: &'a Boundary,
    /// Where the steps so far have led: a path without links, which is one of the
    /// directories, lies below one, or is on the way to one.
    resolved: PathBuf,
    /// How many names at the end of `resolved` are not there.
    missing: usize,
    /// What the file system said about the first part that is not there.
    unreadable: Option<io::Error>,
    /// The steps that are still to be taken.
    ahead: VecDeque<Step>,
    links: usize,
    /// Set when the walk has followed more links than a path has and the last of
    /// them was inside a directory of the boundary: it goes in a circle there.
    circle: Option<io::Error>,
}

impl<'a> Walk<'a> {
    /// The walk along `path`; `None` if it begins outside already.
    fn begin(boundary: &'a Boundary, path: &Path) -> Option<Self> {
        let mut walk = Self {
            boundary,
            resolved: PathBuf::new(),
            missing: 0,
            unreadable: None,
            ahead: VecDeque::new(),
            links: 0,
            circle: None,
        };
        walk.restart(path).then_some(walk)
    }

    /// Goes on from the beginning of `path`, an absolute path, with its steps
    /// before the ones that are still ahead. `false` if it begins outside.
    fn restart(&mut self, path: &Path) -> bool {
        let Some((root, below)) = self.boundary.root_of(path) else {
            return false;
        };
        self.resolved = root;
        self.go_on_with(below);
        true
    }

    /// Puts the steps of `path` before the ones that are still ahead.
    fn go_on_with(&mut self, path: &Path) {
        let first: Vec<Step> = steps(path).collect();
        for step in first.into_iter().rev() {
            self.ahead.push_front(step);
        }
    }

    /// Takes `step`. `false` if it leads out of the directories.
    fn take(&mut self, step: Step) -> bool {
        match step {
            Step::Up => {
                // (Above the root of a file system there is nothing: the step stays.)
                self.resolved.pop();
                if self.missing > 0 {
                    self.missing -= 1;
                    if self.missing == 0 {
                        // Back at what is there.
                        self.unreadable = None;
                    }
                }
                self.is_on_the_way()
            }
            Step::Name(name) => {
                let Some(entry) = entry_of(&self.resolved, &name) else {
                    // No name of an entry: nothing a path inside is made of.
                    return false;
                };
                if self.missing > 0 {
                    // Below what is not there, there is nothing to look at.
                    self.resolved = entry;
                    self.missing += 1;
                    true
                } else if self.boundary.holds(&self.resolved) {
                    self.look_at(entry, true)
                } else if self.boundary.leads_to_a_directory(&entry) {
                    // Not inside a directory yet, and written as the next step on
                    // the way to one: known without asking the file system.
                    self.resolved = entry;
                    true
                } else {
                    self.look_at(entry, false)
                }
            }
        }
    }

    /// Takes the step to `entry`, an entry of the directory the walk is in, as the
    /// file system has it. A link is followed by what it says. Anything else is the
    /// next part of the path if the walk is `inside` a directory of the boundary.
    /// If it is not, the entry leads on only if it is the next step on the way to a
    /// directory under another name. `false` if the step leads out.
    fn look_at(&mut self, entry: PathBuf, inside: bool) -> bool {
        let link = match entry.symlink_metadata() {
            Ok(metadata) if metadata.file_type().is_symlink() => std::fs::read_link(&entry),
            Ok(_) if inside => {
                self.resolved = entry;
                return true;
            }
            // Beside the way as it is written. It is an entry of a directory that
            // is no link, so the file system resolves it to itself, under the name
            // it has on disk: the next step on the way, or not.
            Ok(_) => {
                return match entry.canonicalize() {
                    Ok(spelled) if self.boundary.leads_to_a_directory(&spelled) => {
                        self.resolved = spelled;
                        true
                    }
                    _ => false,
                };
            }
            Err(error) => Err(error),
        };
        match link {
            Ok(target) => {
                self.links += 1;
                // More links than a path has: a circle. If this link of it is inside
                // a directory, the path leads nowhere, and may be said to. If it is
                // not, the walk goes on to the next link that is, for a circle that
                // passes through the directories; one that never does ends as what
                // everything out there is, whether it is a circle or not there.
                if self.links > MAX_LINKS && inside {
                    self.ahead.clear();
                    self.circle = Some(io::Error::other("too many links in a row"));
                    return true;
                }
                if self.links > 2 * MAX_LINKS {
                    return false;
                }
                // What a link says is relative to the directory the link is in.
                if target.has_root()
                    || matches!(target.components().next(), Some(Component::Prefix(_)))
                {
                    self.restart(&target)
                } else {
                    self.go_on_with(&target);
                    true
                }
            }
            Err(error) if inside => {
                self.unreadable.get_or_insert(error);
                self.resolved = entry;
                self.missing = 1;
                true
            }
            // Not there, beside the way: outside, like what is there.
            Err(_) => false,
        }
    }

    /// `true` if where the walk is now is inside a directory or on the way to one.
    fn is_on_the_way(&self) -> bool {
        self.boundary.directories.iter().any(|directory| {
            self.resolved.starts_with(&directory.resolved)
                || directory.resolved.starts_with(&self.resolved)
        })
    }
}

/// The root of a file system, as paths that are spelled differently name the same
/// one.
#[derive(Debug, PartialEq, Eq)]
enum FileSystemRoot {
    /// `/`, where there is one root.
    #[cfg_attr(windows, allow(dead_code))]
    Single,
    /// A drive of Windows, by its letter in upper case: `C:\` and `\\?\C:\`.
    Drive(u8),
    /// A share of a server, both in lower case: `\\server\share\` and
    /// `\\?\UNC\server\share\`.
    Share(String, String),
}

/// The root of the file system `path` begins at, and the rest of the path. `None`
/// for a path that begins at no root (it is relative, or relative to a drive), and
/// for one in a namespace that holds no files (a device).
fn file_system_root(path: &Path) -> Option<(FileSystemRoot, &Path)> {
    let mut components = path.components();
    let root = match components.next()? {
        Component::RootDir if cfg!(not(windows)) => FileSystemRoot::Single,
        Component::Prefix(prefix) => {
            let root = match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    FileSystemRoot::Drive(letter.to_ascii_uppercase())
                }
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                    FileSystemRoot::Share(lower_case(server), lower_case(share))
                }
                Prefix::Verbatim(_) | Prefix::DeviceNS(_) => return None,
            };
            match components.next()? {
                Component::RootDir => root,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some((root, components.as_path()))
}

fn lower_case(name: &OsStr) -> String {
    name.to_string_lossy().to_lowercase()
}

/// The entry `name` of `directory`: the path of the directory followed by the
/// name, and by nothing else. `None` if `name` is not the name of one entry.
///
/// A path is not made by joining here. Joining reads what it is handed as a path:
/// a name such as `D:` or `\\server\share` would replace the directory on Windows,
/// and one with `/` or `..` in it (which a path that begins with `\\?\` may hold as
/// a name) would be taken apart and lead somewhere else.
fn entry_of(directory: &Path, name: &OsStr) -> Option<PathBuf> {
    let is_one_name = {
        let mut components = Path::new(name).components();
        matches!(components.next(), Some(Component::Normal(only)) if only == name)
            && components.next().is_none()
    };
    let text = name.to_string_lossy();
    let reserved = if cfg!(windows) {
        text.contains(['/', '\\', ':'])
    } else {
        text.contains('/')
    };
    if !is_one_name || reserved || text == "." || text == ".." {
        return None;
    }
    let mut entry = directory.as_os_str().to_os_string();
    let ends_with_a_separator = directory
        .as_os_str()
        .to_string_lossy()
        .ends_with(std::path::is_separator);
    if !ends_with_a_separator {
        entry.push(std::path::MAIN_SEPARATOR_STR);
    }
    entry.push(name);
    Some(PathBuf::from(entry))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Two directories of a boundary and one beside them:
    ///
    /// ```text
    /// allowed/project/src/main.rs
    /// allowed/notes.txt
    /// second/lib.rs
    /// outside/sub/        outside/secret.txt
    /// allowed-not/
    /// ```
    ///
    /// Returned: the temporary directory as it is named, as it is resolved, and
    /// the boundary of `allowed` and `second`. (Paths are made from the first and
    /// expected below the second: the two differ where the temporary directory is
    /// reached through a link, and on Windows in how they are written.)
    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, Boundary) {
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().to_path_buf();
        for directory in [
            "allowed/project/src",
            "second",
            "outside/sub",
            "allowed-not",
        ] {
            fs::create_dir_all(named.join(directory)).unwrap();
        }
        fs::write(named.join("allowed/project/src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(named.join("allowed/notes.txt"), "notes\n").unwrap();
        fs::write(named.join("second/lib.rs"), "\n").unwrap();
        fs::write(named.join("outside/secret.txt"), "secret\n").unwrap();
        let resolved = named.canonicalize().unwrap();
        let mut boundary = Boundary::new();
        boundary.add(&named.join("allowed")).unwrap();
        boundary.add(&named.join("second")).unwrap();
        (dir, named, resolved, boundary)
    }

    #[track_caller]
    fn inside(place: Place) -> PathBuf {
        match place {
            Place::Inside(path) => path,
            other => panic!("not inside: {other:?}"),
        }
    }

    #[track_caller]
    fn unreadable(place: Place) -> io::Error {
        match place {
            Place::Unreadable(error) => error,
            other => panic!("not unreadable: {other:?}"),
        }
    }

    #[test]
    fn the_directories_are_resolved_when_they_are_added() {
        let (_dir, named, resolved, boundary) = fixture();
        assert_eq!(
            boundary.directories().collect::<Vec<_>>(),
            [resolved.join("allowed"), resolved.join("second")]
        );
        // Added again, in whatever spelling: the same directory.
        let mut again = boundary.clone();
        let added = again.add(&named.join("allowed/project/..")).unwrap();
        assert_eq!(added, resolved.join("allowed"));
        assert_eq!(again, boundary);

        let mut boundary = Boundary::new();
        assert!(boundary.add(&named.join("missing")).is_err());
        let file = boundary.add(&named.join("allowed/notes.txt")).unwrap_err();
        assert_eq!(file.to_string(), "not a directory");
        // Without a directory everything is outside.
        assert!(matches!(boundary.locate(&named), Place::Outside));
    }

    #[test]
    fn a_path_inside_is_resolved() {
        let (_dir, named, resolved, boundary) = fixture();
        let allowed = resolved.join("allowed");
        for (path, expected) in [
            ("allowed", allowed.clone()),
            (
                "allowed/project/src/main.rs",
                allowed.join("project").join("src").join("main.rs"),
            ),
            ("allowed/./project/src/..", allowed.join("project")),
            (
                "allowed/project/../../second/lib.rs",
                resolved.join("second").join("lib.rs"),
            ),
            ("second", resolved.join("second")),
        ] {
            assert_eq!(
                inside(boundary.locate(&named.join(path))),
                expected,
                "{path}"
            );
            // In the spelling the file system resolves it to as well.
            assert_eq!(
                inside(boundary.locate(&resolved.join(path))),
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn a_path_that_is_not_there_is_unreadable_where_it_would_be_inside() {
        let (_dir, named, _, boundary) = fixture();
        for path in [
            "allowed/missing",
            "allowed/project/missing/deeper/still",
            "allowed/notes.txt/below-a-file",
            "allowed/missing/../other",
        ] {
            let error = unreadable(boundary.locate(&named.join(path)));
            // What a file system says about what is not there is its own to word.
            if cfg!(unix) {
                assert!(
                    matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ),
                    "{path}: {error}"
                );
            }
        }
        // Back from what is not there to what is: a path like any other.
        inside(boundary.locate(&named.join("allowed/missing/../project")));
    }

    /// A path that leaves the directories is outside, wherever it goes then, and
    /// whether what it names out there exists or not.
    #[test]
    fn a_path_that_leaves_the_directories_is_outside() {
        let (_dir, named, resolved, boundary) = fixture();
        // (On Windows the resolved spelling begins with `\\?\`, and a path that is
        // joined to one is taken apart by the join: `..` is gone before the boundary
        // sees it. There the paths are made of the named spelling only.)
        let bases = match cfg!(windows) {
            true => vec![&named],
            false => vec![&named, &resolved],
        };
        for base in bases {
            for path in [
                "",
                "outside",
                "outside/secret.txt",
                "outside/missing",
                "allowed-not",
                "allowed/../outside",
                "allowed/project/../../outside/secret.txt",
                // Out and back in, by way of something that is there, something
                // that is not, and a file.
                "outside/sub/../../allowed/project",
                "outside/missing/../../allowed/project",
                "outside/secret.txt/../../allowed/project",
                "allowed/../outside/sub/../../allowed/project/src/main.rs",
                "allowed/../outside/missing/../../allowed/project/src/main.rs",
                "allowed/missing/../../outside/../allowed",
            ] {
                let place = boundary.locate(&base.join(path));
                assert!(matches!(place, Place::Outside), "{path}: {place:?}");
            }
        }
        // Relative: to nothing a boundary knows.
        assert!(matches!(
            boundary.locate(Path::new("allowed/project")),
            Place::Outside
        ));
        // From the top of the file system.
        let top = resolved.ancestors().last().unwrap();
        assert!(matches!(boundary.locate(top), Place::Outside));
        assert!(matches!(
            boundary.locate(&top.join("no-such-entry-at-the-top/..")),
            Place::Outside
        ));
    }

    /// A name is one entry of a directory and nothing else: what would be read as
    /// a path of its own is no name.
    #[test]
    fn a_name_is_added_to_a_directory_and_never_replaces_it() {
        let directory = Path::new("some").join("directory");
        let entry = |name: &str| entry_of(&directory, OsStr::new(name));
        assert_eq!(entry("file.txt"), Some(directory.join("file.txt")));
        assert_eq!(entry("with space"), Some(directory.join("with space")));
        for name in ["", ".", "..", "a/b", "/", "/etc"] {
            assert_eq!(entry(name), None, "{name:?}");
        }
        if cfg!(windows) {
            for name in ["D:", "D:x", "a\\b", "\\\\server\\share", "file:stream"] {
                assert_eq!(entry(name), None, "{name:?}");
            }
        }
        // After a directory that ends with a separator (the root of a file system).
        let top = Path::new(std::path::MAIN_SEPARATOR_STR);
        assert_eq!(entry_of(top, OsStr::new("x")), Some(top.join("x")));
    }

    /// A directory may be spelled in another case where the file system does not
    /// tell the cases apart. What is inside is answered in the spelling of the
    /// disk, whichever way it was asked; where the cases are told apart, another
    /// case is another name, and nothing that is there.
    #[test]
    fn a_path_in_another_case_is_spelled_as_the_disk_spells_it() {
        let (_dir, named, resolved, boundary) = fixture();
        let main = resolved
            .join("allowed")
            .join("project")
            .join("src")
            .join("main.rs");
        let tells_cases_apart = !named.join("ALLOWED").exists();
        // Above the directory, the directory itself, and below it.
        for path in [
            "ALLOWED/project/src/main.rs",
            "allowed/PROJECT/SRC/Main.rs",
            "Allowed/Project/Src/MAIN.RS",
        ] {
            let place = boundary.locate(&named.join(path));
            match tells_cases_apart {
                false => assert_eq!(inside(place), main, "{path}"),
                true => assert!(
                    matches!(place, Place::Outside | Place::Unreadable(_)),
                    "{path}: {place:?}"
                ),
            }
        }
        // Beside the way, another case is no way in.
        let place = boundary.locate(&named.join("OUTSIDE/secret.txt"));
        assert!(matches!(place, Place::Outside), "{place:?}");
        let place = boundary.locate(&named.join("ALLOWED-NOT"));
        assert!(matches!(place, Place::Outside), "{place:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_followed_as_far_as_it_stays_inside() {
        use std::os::unix::fs::symlink;

        let (_dir, named, resolved, boundary) = fixture();
        let (allowed, outside) = (resolved.join("allowed"), resolved.join("outside"));
        symlink("project/src", allowed.join("to-src")).unwrap();
        symlink(allowed.join("notes.txt"), allowed.join("project/absolute")).unwrap();
        symlink(resolved.join("second"), allowed.join("to-second")).unwrap();
        symlink("to-src", allowed.join("hop")).unwrap();
        symlink("missing", allowed.join("to-nothing")).unwrap();
        symlink(&outside, allowed.join("way-out")).unwrap();
        symlink(outside.join("secret.txt"), allowed.join("pointer")).unwrap();
        symlink("../outside/secret.txt", allowed.join("relative")).unwrap();
        symlink("pointer", allowed.join("hop-out")).unwrap();
        symlink(outside.join("missing"), allowed.join("to-nothing-outside")).unwrap();
        // Out and back in: out.
        symlink("../outside/../allowed/notes.txt", allowed.join("around")).unwrap();
        symlink("itself", allowed.join("itself")).unwrap();

        let src = allowed.join("project").join("src");
        for (path, expected) in [
            ("to-src", src.clone()),
            ("to-src/main.rs", src.join("main.rs")),
            ("hop/main.rs", src.join("main.rs")),
            ("project/absolute", allowed.join("notes.txt")),
            ("to-second/lib.rs", resolved.join("second").join("lib.rs")),
            ("to-src/../../notes.txt", allowed.join("notes.txt")),
        ] {
            let located = inside(boundary.locate(&named.join("allowed").join(path)));
            assert_eq!(located, expected, "{path}");
        }
        for path in ["to-nothing", "to-nothing/below", "itself", "itself/below"] {
            unreadable(boundary.locate(&named.join("allowed").join(path)));
        }
        // A circle through the directories, by way of a spelling from outside.
        symlink(named.join("allowed/through"), allowed.join("through")).unwrap();
        unreadable(boundary.locate(&named.join("allowed/through")));

        // A circle beside the directories is what a name is that is not there:
        // outside, however the path got to it.
        symlink("circle", resolved.join("circle")).unwrap();
        symlink(resolved.join("outside/far"), outside.join("far")).unwrap();
        for way in ["", "allowed/..", "allowed/project/../.."] {
            for name in ["circle", "outside/far", "not-there", "outside/not-there"] {
                let path = named.join(way).join(name);
                let place = boundary.locate(&path);
                assert!(matches!(place, Place::Outside), "{way} {name}: {place:?}");
                let below = boundary.locate(&path.join("below"));
                assert!(matches!(below, Place::Outside), "{way} {name}: {below:?}");
            }
        }
        for path in [
            "way-out",
            "way-out/secret.txt",
            "way-out/missing",
            "pointer",
            "relative",
            "hop-out",
            "to-nothing-outside",
            "to-nothing-outside/below",
            "around",
        ] {
            let place = boundary.locate(&named.join("allowed").join(path));
            assert!(matches!(place, Place::Outside), "{path}: {place:?}");
        }
    }

    /// The usual spelling of a directory may lead through a link above it (`/tmp`,
    /// a home directory on another volume). A path that is spelled that way is
    /// followed through the link; nothing else beside the way is.
    #[cfg(unix)]
    #[test]
    fn a_link_on_the_way_to_a_directory_is_followed() {
        use std::os::unix::fs::symlink;

        let (_dir, named, resolved, _) = fixture();
        symlink(resolved.join("allowed"), named.join("link")).unwrap();
        symlink("allowed/project", named.join("relative")).unwrap();
        symlink("outside", named.join("elsewhere")).unwrap();
        symlink("link", named.join("hop")).unwrap();
        let mut boundary = Boundary::new();
        boundary.add(&named.join("link/project")).unwrap();

        let project = resolved.join("allowed").join("project");
        for spelled in [
            named.join("link/project"),
            named.join("relative"),
            named.join("hop/project"),
            project.clone(),
        ] {
            assert_eq!(inside(boundary.locate(&spelled)), project, "{spelled:?}");
            assert_eq!(
                inside(boundary.locate(&spelled.join("src/main.rs"))),
                project.join("src").join("main.rs")
            );
            let above = boundary.locate(&spelled.join("../notes.txt"));
            assert!(matches!(above, Place::Outside), "{above:?}");
        }
        for beside in [
            "link/notes.txt",
            "elsewhere",
            "elsewhere/secret.txt",
            "second",
        ] {
            let place = boundary.locate(&named.join(beside));
            assert!(matches!(place, Place::Outside), "{beside}: {place:?}");
        }
    }

    /// On Windows a path names the file system it is on. One that names another
    /// than a directory of the boundary is on (a share of some server, a device, a
    /// drive nobody added) is outside before anything is asked of it: nothing
    /// connects to that server.
    #[cfg(windows)]
    #[test]
    fn a_path_on_another_file_system_is_outside() {
        let (_dir, named, resolved, boundary) = fixture();
        for path in [
            r"\\no-such-host.invalid\share\x",
            r"\\no-such-host.invalid\share\..\..\x",
            r"\\?\UNC\no-such-host.invalid\share\x",
            r"\\.\pipe\x",
            r"\\.\C:\x",
            r"\\?\GLOBALROOT\Device\x",
            // Relative to a drive, and to the drive of the working directory.
            r"C:x",
            r"\x",
        ] {
            let place = boundary.locate(Path::new(path));
            assert!(matches!(place, Place::Outside), "{path}: {place:?}");
        }
        // A drive no directory is on.
        let Some(Component::Prefix(prefix)) = resolved.components().next() else {
            panic!("{resolved:?} begins with a drive");
        };
        let Prefix::VerbatimDisk(letter) = prefix.kind() else {
            panic!("{resolved:?} is on a drive");
        };
        let other = if letter == b'Z' { 'Y' } else { 'Z' };
        for path in [format!(r"{other}:\x"), format!(r"\\?\{other}:\x")] {
            let place = boundary.locate(Path::new(&path));
            assert!(matches!(place, Place::Outside), "{path}: {place:?}");
        }

        // The drive of a directory, however it is written, and whatever the case of
        // the names on the way to the directory.
        let allowed = resolved.join("allowed");
        let plain = named.join("allowed").to_string_lossy().into_owned();
        for spelled in [plain.to_lowercase(), plain.to_uppercase()] {
            // (The names inside the directory are the file system's to compare.)
            let located = inside(boundary.locate(Path::new(&spelled)));
            assert_eq!(
                located.to_string_lossy().to_lowercase(),
                allowed.to_string_lossy().to_lowercase()
            );
        }
        // A link to a share leads out without being followed.
        let link = named.join("allowed").join("to-share");
        if std::os::windows::fs::symlink_dir(r"\\no-such-host.invalid\share", &link).is_ok() {
            let place = boundary.locate(&link.join("x"));
            assert!(matches!(place, Place::Outside), "{place:?}");
        }
    }
}
