//! Which paths a tool call may name: the directories the server was started with,
//! and nothing beside them.
//!
//! The paths of a tool call are written by a program, a language model that may
//! have been told anything by what it has read. Whatever it names is resolved by
//! the file system (links, `..` and all) before it is used, and has to lie below
//! one of the roots as the file system resolves those. What is used afterwards is
//! the resolved path, not the one that was named.
//!
//! A path that is refused is refused with the same answer whether it exists or
//! not: the server tells nothing about what lies outside its roots.

use cfc_core::{resolve_path, CoreError};
use cfc_interface::error::Failure;
use std::io;
use std::path::{Path, PathBuf};

/// A directory the server may read, as the file system resolves it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Root {
    /// The form paths are compared in: what [`std::fs::canonicalize`] returns, on
    /// every platform (on Windows `\\?\C:\project`).
    canonical: PathBuf,
    /// The same directory in the form paths are used and shown in (on Windows
    /// `C:\project` where that names the same directory: a path of that form
    /// takes `/` between its names, which a tool call writes).
    path: PathBuf,
}

/// The directories the server may read. There is at least one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedRoots {
    roots: Vec<Root>,
}

/// Where a path that a tool call names lies.
#[derive(Debug)]
enum Place {
    /// Below a root (or a root): the path as the file system resolves it.
    Inside(PathBuf),
    /// Below a root as far as it is there, and not to be resolved: it does not
    /// exist, or it cannot be read.
    Unreadable(io::Error),
    /// Not below a root.
    Outside,
}

impl AllowedRoots {
    /// The roots `directories` name; the working directory if they name none.
    /// Every one of them has to be a directory that is there. The error is a
    /// sentence for whoever started the server.
    pub fn new(directories: &[PathBuf]) -> Result<Self, String> {
        let working_directory = [PathBuf::from(".")];
        let directories = match directories {
            [] => &working_directory[..],
            named => named,
        };
        let mut roots: Vec<Root> = Vec::with_capacity(directories.len());
        for directory in directories {
            let unusable = |reason: &dyn std::fmt::Display| {
                format!("cannot serve the root {}: {reason}", directory.display())
            };
            let canonical = directory.canonicalize().map_err(|error| unusable(&error))?;
            if !canonical.is_dir() {
                return Err(unusable(&"not a directory"));
            }
            let root = Root {
                path: dunce::simplified(&canonical).to_path_buf(),
                canonical,
            };
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        Ok(Self { roots })
    }

    /// The roots, in the form they are shown in. The first one is what a relative
    /// path of a tool call is relative to.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.roots.iter().map(|root| root.path.as_path())
    }

    /// The first root.
    fn first(&self) -> &Path {
        &self.roots[0].path
    }

    /// The project directory a tool call names with `root` (`None`: the first
    /// root), resolved: relative to the first root if it is relative, and below one
    /// of the roots, or the call is refused ([`CoreError::OutsideProject`], in the
    /// words of the core). A directory below a root that is not there is a failure
    /// to read it.
    pub fn project(&self, root: Option<&str>) -> Result<PathBuf, Failure> {
        let named = match root {
            Some(root) => self.first().join(root),
            None => self.first().to_path_buf(),
        };
        match self.locate(&named) {
            Place::Inside(canonical) => Ok(dunce::simplified(&canonical).to_path_buf()),
            Place::Unreadable(error) => Err(Failure::reading(&named, &error)),
            Place::Outside => Err(outside(&named)),
        }
    }

    /// The files a tool call names for the project at `project` (a path
    /// [`project`](Self::project) returned), as the facade is to be handed them:
    /// each of them has to lie below one of the roots, also where it is a link or
    /// reached through one, or the call is refused. A file that is not there is
    /// none to refuse: the document says so in its place.
    ///
    /// A path stays as it was written if it is relative to the project. An absolute
    /// path is written with its directory as the file system resolves it, so that a
    /// file is one of the project however the way to the project was spelled.
    pub fn files(&self, project: &Path, files: &[String]) -> Result<Vec<PathBuf>, Failure> {
        files
            .iter()
            .map(|file| {
                let named = project.join(file);
                match self.locate(&named) {
                    Place::Inside(_) | Place::Unreadable(_) => {
                        Ok(in_its_directory(Path::new(file)))
                    }
                    Place::Outside => Err(outside(&named)),
                }
            })
            .collect()
    }

    /// Where `path` (absolute) lies, as the file system resolves it.
    ///
    /// A path that cannot be resolved lies where it would lead if what is missing
    /// of it were there ([`resolve_path`]: the rule the core judges the links of a
    /// project by). So a path outside the roots gets one answer, whether there is
    /// something at its end or not, and a path that leads nowhere is outside.
    fn locate(&self, path: &Path) -> Place {
        match path.canonicalize() {
            Ok(canonical) if self.holds(&canonical) => Place::Inside(canonical),
            Ok(_) => Place::Outside,
            Err(error) => match resolve_path(path) {
                Some(would_be) if self.holds(&would_be) => Place::Unreadable(error),
                _ => Place::Outside,
            },
        }
    }

    /// `true` if `canonical`, a path the file system has resolved, is a root or
    /// lies below one. Compared name by name: `/work/app-two` is not below
    /// `/work/app`.
    fn holds(&self, canonical: &Path) -> bool {
        self.roots
            .iter()
            .any(|root| canonical.starts_with(&root.canonical))
    }
}

/// The refusal of `path`, in the words of the core for a path that is not one of
/// the project.
fn outside(path: &Path) -> Failure {
    CoreError::OutsideProject {
        path: path.to_path_buf(),
    }
    .into()
}

/// `file` with its directory as the file system resolves it, if `file` is absolute
/// and its directory is there; `file` as it is otherwise. The name of the file
/// itself is kept: a link stays the link it is.
fn in_its_directory(file: &Path) -> PathBuf {
    let resolved = || -> io::Result<PathBuf> {
        let directory = file.parent().ok_or(io::ErrorKind::NotFound)?;
        let name = file.file_name().ok_or(io::ErrorKind::NotFound)?;
        Ok(dunce::simplified(&directory.canonicalize()?).join(name))
    };
    match file.is_absolute() {
        true => resolved().unwrap_or_else(|_| file.to_path_buf()),
        false => file.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cfc_interface::error::ErrorKind;
    use std::fs;
    use tempfile::TempDir;

    /// Two directories the server serves and one it does not:
    ///
    /// ```text
    /// allowed/project/src/main.rs
    /// allowed/notes.txt
    /// second/lib.rs
    /// outside/secret.txt
    /// allowed-not/x.txt          (begins like a root, is none)
    /// ```
    struct Fixture {
        _dir: TempDir,
        /// The temporary directory, resolved.
        base: PathBuf,
        roots: AllowedRoots,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        for directory in ["allowed/project/src", "second", "outside", "allowed-not"] {
            fs::create_dir_all(base.join(directory)).unwrap();
        }
        fs::write(base.join("allowed/project/src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(base.join("allowed/notes.txt"), "notes\n").unwrap();
        fs::write(base.join("second/lib.rs"), "\n").unwrap();
        fs::write(base.join("outside/secret.txt"), "secret\n").unwrap();
        fs::write(base.join("allowed-not/x.txt"), "x\n").unwrap();
        let roots = AllowedRoots::new(&[base.join("allowed"), base.join("second")]).unwrap();
        Fixture {
            _dir: dir,
            base,
            roots,
        }
    }

    #[track_caller]
    fn refused(result: Result<impl std::fmt::Debug, Failure>, named: &Path) {
        let error = result.unwrap_err();
        assert_eq!(error.kind, ErrorKind::OutsideProject, "{error:?}");
        // The path that was named, in the words of the core.
        assert_eq!(error.path.as_deref(), Some(named));
        let path = error.path.as_deref().unwrap();
        assert_eq!(
            error.message,
            format!("Outside the project: {}", path.display())
        );
    }

    #[test]
    fn the_roots_are_directories_that_are_there() {
        let fixture = fixture();
        let base = &fixture.base;
        assert_eq!(
            fixture.roots.paths().collect::<Vec<_>>(),
            [base.join("allowed"), base.join("second")]
        );
        // Named twice, or in another spelling: one root.
        let twice = AllowedRoots::new(&[
            base.join("allowed"),
            base.join("allowed").join("project").join(".."),
        ])
        .unwrap();
        assert_eq!(twice.paths().count(), 1);

        let missing = AllowedRoots::new(&[base.join("missing")]).unwrap_err();
        assert!(missing.starts_with("cannot serve the root "), "{missing}");
        assert!(missing.contains("missing"), "{missing}");
        let file = AllowedRoots::new(&[base.join("allowed/notes.txt")]).unwrap_err();
        assert!(file.ends_with("not a directory"), "{file}");

        // None named: the working directory.
        let working_directory = AllowedRoots::new(&[]).unwrap();
        assert_eq!(
            working_directory.paths().collect::<Vec<_>>(),
            [dunce::canonicalize(".").unwrap()]
        );
    }

    #[test]
    fn a_project_is_a_directory_below_a_root() {
        let fixture = fixture();
        let (base, roots) = (&fixture.base, &fixture.roots);
        let allowed = base.join("allowed");

        // No root named, or a relative one: from the first root.
        assert_eq!(roots.project(None).unwrap(), allowed);
        assert_eq!(roots.project(Some("")).unwrap(), allowed);
        assert_eq!(roots.project(Some(".")).unwrap(), allowed);
        assert_eq!(
            roots.project(Some("project")).unwrap(),
            allowed.join("project")
        );
        assert_eq!(
            roots.project(Some("project/src/..")).unwrap(),
            allowed.join("project")
        );
        // An absolute one, in any root.
        let second = base.join("second");
        assert_eq!(roots.project(second.to_str()).unwrap(), second);
        let absolute = allowed.join("project").join("src");
        assert_eq!(roots.project(absolute.to_str()).unwrap(), absolute);
    }

    #[test]
    fn a_project_outside_the_roots_is_refused() {
        let fixture = fixture();
        let (base, roots) = (&fixture.base, &fixture.roots);
        let allowed = base.join("allowed");

        // Up and out, by a relative path and by an absolute one.
        refused(roots.project(Some("..")), &allowed.join(".."));
        refused(
            roots.project(Some("../outside")),
            &allowed.join("../outside"),
        );
        refused(
            roots.project(Some("project/../../outside")),
            &allowed.join("project/../../outside"),
        );
        let outside = base.join("outside");
        refused(roots.project(outside.to_str()), &outside);
        refused(roots.project(base.to_str()), base);
        // A directory whose name begins like a root is none below it.
        let sibling = base.join("allowed-not");
        refused(roots.project(sibling.to_str()), &sibling);
        // The root of the file system.
        let top = base.ancestors().last().unwrap();
        refused(roots.project(top.to_str()), top);
    }

    /// What lies outside the roots gets one answer, whether it is there or not; a
    /// directory below a root that is not there is said to be not there.
    #[test]
    fn a_path_that_is_not_there_is_refused_or_not_by_where_it_would_be() {
        let fixture = fixture();
        let (base, roots) = (&fixture.base, &fixture.roots);

        let missing_outside = base.join("outside").join("missing").join("deeper");
        refused(roots.project(missing_outside.to_str()), &missing_outside);
        refused(
            roots.project(Some("../outside/missing")),
            &base.join("allowed/../outside/missing"),
        );

        let missing_inside = roots.project(Some("project/missing")).unwrap_err();
        assert_eq!(missing_inside.kind, ErrorKind::Io);
        assert_eq!(
            missing_inside.path,
            Some(base.join("allowed").join("project/missing"))
        );
        assert!(missing_inside.message.starts_with("Cannot read "));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_lead_out_of_the_roots() {
        use std::os::unix::fs::symlink;

        let fixture = fixture();
        let (base, roots) = (&fixture.base, &fixture.roots);
        let allowed = base.join("allowed");
        symlink(base.join("outside"), allowed.join("way-out")).unwrap();
        symlink(base.join("second"), allowed.join("to-second")).unwrap();
        symlink(allowed.join("project"), allowed.join("alias")).unwrap();

        // A root that is a link out of the roots, and what lies behind it, there
        // or not.
        refused(roots.project(Some("way-out")), &allowed.join("way-out"));
        refused(
            roots.project(Some("way-out/missing")),
            &allowed.join("way-out/missing"),
        );
        // A link to nothing outside the roots is one out of them all the same, and
        // so is one that leads nowhere.
        symlink(base.join("outside/gone"), allowed.join("to-nothing")).unwrap();
        symlink("circle", allowed.join("circle")).unwrap();
        for root in ["to-nothing", "to-nothing/below", "circle"] {
            refused(roots.project(Some(root)), &allowed.join(root));
        }
        // To nothing inside them: a directory that is not there.
        symlink("project/gone", allowed.join("to-nothing-inside")).unwrap();
        let missing = roots.project(Some("to-nothing-inside")).unwrap_err();
        assert_eq!(missing.kind, ErrorKind::Io);
        // A link to another root, or into the same one, is the directory it leads
        // to: what is used is the resolved path.
        assert_eq!(
            roots.project(Some("to-second")).unwrap(),
            base.join("second")
        );
        assert_eq!(
            roots.project(Some("alias/src")).unwrap(),
            allowed.join("project/src")
        );

        // A server whose root was named through a link serves the directory
        // behind it.
        symlink(&allowed, base.join("link-to-allowed")).unwrap();
        let linked = AllowedRoots::new(&[base.join("link-to-allowed")]).unwrap();
        assert_eq!(linked.paths().collect::<Vec<_>>(), [allowed.as_path()]);
        assert_eq!(
            linked.project(Some("project")).unwrap(),
            allowed.join("project")
        );
    }

    #[test]
    fn the_files_of_a_call_lie_below_a_root() {
        let fixture = fixture();
        let (base, roots) = (&fixture.base, &fixture.roots);
        let project = roots.project(Some("project")).unwrap();
        let names =
            |files: &[&str]| -> Vec<String> { files.iter().map(|file| file.to_string()).collect() };

        // Relative paths stay as they were written; a file that is not there is
        // for the document to report.
        assert_eq!(
            roots
                .files(&project, &names(&["src/main.rs", "src/missing.rs"]))
                .unwrap(),
            [
                PathBuf::from("src/main.rs"),
                PathBuf::from("src/missing.rs")
            ]
        );
        // An absolute path of the project.
        let absolute = project.join("src").join("main.rs");
        assert_eq!(
            roots
                .files(&project, &names(&[absolute.to_str().unwrap()]))
                .unwrap(),
            [absolute]
        );

        // Out of the roots: up, by an absolute path, there or not.
        refused(
            roots.files(&project, &names(&["../../outside/secret.txt"])),
            &project.join("../../outside/secret.txt"),
        );
        refused(
            roots.files(&project, &names(&["src/main.rs", "../../outside/missing"])),
            &project.join("../../outside/missing"),
        );
        let secret = base.join("outside").join("secret.txt");
        refused(
            roots.files(&project, &names(&[secret.to_str().unwrap()])),
            &secret,
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_a_link_out_of_the_roots_is_refused() {
        use std::os::unix::fs::symlink;

        let fixture = fixture();
        let (base, roots) = (&fixture.base, &fixture.roots);
        let project = roots.project(Some("project")).unwrap();
        symlink(base.join("outside/secret.txt"), project.join("pointer.txt")).unwrap();
        symlink(base.join("outside"), project.join("way-out")).unwrap();
        symlink(project.join("src/main.rs"), project.join("inside.rs")).unwrap();
        let names = |file: &str| vec![file.to_string()];

        refused(
            roots.files(&project, &names("pointer.txt")),
            &project.join("pointer.txt"),
        );
        refused(
            roots.files(&project, &names("way-out/secret.txt")),
            &project.join("way-out/secret.txt"),
        );
        refused(
            roots.files(&project, &names("way-out/missing.txt")),
            &project.join("way-out/missing.txt"),
        );
        // A link that stays below the roots is named as it was written.
        assert_eq!(
            roots.files(&project, &names("inside.rs")).unwrap(),
            [PathBuf::from("inside.rs")]
        );

        // A project that was reached through a link: an absolute path of a file is
        // written with the directory the file system resolves.
        symlink(&project, base.join("allowed/alias")).unwrap();
        let through_the_link = base.join("allowed/alias/src/main.rs");
        assert_eq!(
            roots
                .files(&project, &names(through_the_link.to_str().unwrap()))
                .unwrap(),
            [project.join("src/main.rs")]
        );
    }
}
