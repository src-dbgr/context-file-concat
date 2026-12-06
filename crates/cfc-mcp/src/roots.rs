//! Which paths a tool call may name: the directories the server was started with,
//! and nothing beside them.
//!
//! The paths of a tool call are written by a program, a language model that may
//! have been told anything by what it has read. Whatever it names has to lie inside
//! one of the roots, and that is decided by the rule of the core
//! ([`Boundary`]): the path is followed step by step, links included, and the first
//! step out of the roots refuses it, before anything out there is looked at. What
//! is used afterwards is the path as it was resolved on the way, not the one that
//! was named.
//!
//! So a path outside the roots is refused with the same answer whether it exists or
//! not, also where it would come back in (`../elsewhere/../project`): the server
//! tells nothing about what lies outside its roots, and connects to nothing a path
//! names (a share of another machine).

use cfc_core::{Boundary, CoreError, Place};
use cfc_interface::error::Failure;
use std::path::{Path, PathBuf};

/// The directories the server may read. There is at least one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedRoots {
    boundary: Boundary,
}

impl AllowedRoots {
    /// The roots `directories` name; the working directory if they name none.
    /// Every one of them has to be a directory that is there; it is resolved by
    /// the file system now. The error is a sentence for whoever started the server.
    pub fn new(directories: &[PathBuf]) -> Result<Self, String> {
        let working_directory = [PathBuf::from(".")];
        let directories = match directories {
            [] => &working_directory[..],
            named => named,
        };
        let mut boundary = Boundary::new();
        for directory in directories {
            let resolved = boundary.add(directory).map_err(|reason| {
                format!("cannot serve the root {}: {reason}", directory.display())
            })?;
            // The server reads nothing of what a version control system keeps for
            // itself: a root in there could serve nothing, and is a mistake.
            if cfc_core::lies_in_vcs_metadata(resolved) {
                return Err(format!(
                    "cannot serve the root {}: it lies in the metadata of a version control \
                     system, which this server does not read",
                    directory.display()
                ));
            }
        }
        Ok(Self { boundary })
    }

    /// The roots, in the form they are used and shown in (on Windows `C:\project`
    /// where that names the directory, not `\\?\C:\project`: a path of that form
    /// takes `/` between its names, which a tool call writes). The first one is
    /// what a relative path of a tool call is relative to.
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.boundary.directories().map(dunce::simplified)
    }

    /// The roots as the boundary they are: what the server may read, for a run
    /// that is to be told so ([`RunOptions::parent_ignore_files_within`]).
    ///
    /// [`RunOptions::parent_ignore_files_within`]: cfc_interface::options::RunOptions::parent_ignore_files_within
    pub fn boundary(&self) -> &Boundary {
        &self.boundary
    }

    /// The first root.
    fn first(&self) -> &Path {
        self.paths().next().expect("a server has a root to serve")
    }

    /// The project directory a tool call names with `root` (`None`: the first
    /// root), resolved: relative to the first root if it is relative, and inside
    /// one of the roots, or the call is refused ([`CoreError::OutsideProject`], in
    /// the words of the core). A directory inside a root that is not there is a
    /// failure to read it. A directory inside a root that lies in what a version
    /// control system keeps for itself is refused as well
    /// ([`CoreError::VcsMetadata`]), by its names or by where it leads, whether
    /// it is there or not.
    pub fn project(&self, root: Option<&str>) -> Result<PathBuf, Failure> {
        let named = match root {
            Some(root) => self.first().join(root),
            None => self.first().to_path_buf(),
        };
        // Inside the roots, a directory that a version control system keeps for
        // itself is no project (the rule of the core, for a run that keeps to its
        // project). It is said here as well, so that a root in there that is not
        // there gets the same answer as one that is. What lies outside the roots
        // was refused before anything was asked about it.
        let in_vcs_metadata = || CoreError::VcsMetadata {
            path: named.clone(),
        };
        match self.boundary.locate(&named) {
            Place::Inside(resolved) if cfc_core::lies_in_vcs_metadata(&resolved) => {
                Err(in_vcs_metadata().into())
            }
            Place::Inside(resolved) => Ok(dunce::simplified(&resolved).to_path_buf()),
            Place::Unreadable(_) if cfc_core::lies_in_vcs_metadata(&named) => {
                Err(in_vcs_metadata().into())
            }
            Place::Unreadable(error) => Err(Failure::reading(&named, &error)),
            _ => Err(outside(&named)),
        }
    }

    /// The files a tool call names for the project at `project` (a path
    /// [`project`](Self::project) returned), as the facade is to be handed them:
    /// each of them has to lie inside one of the roots, also where it is a link or
    /// reached through one, or the call is refused. A file that is not there is
    /// none to refuse: the document says so in its place.
    ///
    /// A path stays as it was written if it is relative to the project. An absolute
    /// path is written with its directory as it was resolved, so that a file is one
    /// of the project however the way to the project was spelled.
    pub fn files(&self, project: &Path, files: &[String]) -> Result<Vec<PathBuf>, Failure> {
        files
            .iter()
            .map(|file| {
                let named = project.join(file);
                match self.boundary.locate(&named) {
                    Place::Inside(_) | Place::Unreadable(_) => Ok(self.as_written(Path::new(file))),
                    _ => Err(outside(&named)),
                }
            })
            .collect()
    }

    /// `file`, a path inside the roots: as it is if it is relative, and with its
    /// directory as it is resolved if it is absolute. The name of the file itself
    /// is kept: a link stays the link it is.
    fn as_written(&self, file: &Path) -> PathBuf {
        let resolved = || {
            let directory = file.parent().filter(|_| file.is_absolute())?;
            let Place::Inside(directory) = self.boundary.locate(directory) else {
                return None;
            };
            Some(dunce::simplified(&directory).join(file.file_name()?))
        };
        resolved().unwrap_or_else(|| file.to_path_buf())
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

    /// A path that leaves the roots is refused, even if it comes back: what it
    /// names on the way is not looked at, so the answer is the same whether that
    /// exists or not. (Otherwise a call could ask about any path of the disk.)
    #[test]
    fn a_path_that_leaves_the_roots_and_comes_back_is_refused() {
        let fixture = fixture();
        let (base, roots) = (&fixture.base, &fixture.roots);
        let allowed = base.join("allowed");
        fs::create_dir(base.join("outside/sub")).unwrap();
        let project = roots.project(Some("project")).unwrap();
        let top = base.ancestors().last().unwrap();
        // The way from the top of the file system down to the temporary directory.
        let down: PathBuf = base.strip_prefix(top).unwrap().to_path_buf();

        // By way of a directory that is there, one that is not, and a file.
        for through in ["sub", "missing", "secret.txt"] {
            let relative = format!("../outside/{through}/../../allowed/project");
            refused(roots.project(Some(&relative)), &allowed.join(&relative));
            let absolute = base.join(format!("outside/{through}/../../allowed/project"));
            refused(roots.project(absolute.to_str()), &absolute);
            // From anywhere on the disk.
            let from_the_top = top
                .join(format!("no-such-directory-{through}/.."))
                .join(&down)
                .join("allowed");
            refused(roots.project(from_the_top.to_str()), &from_the_top);

            let file = format!("../../outside/{through}/../../allowed/project/src/main.rs");
            refused(
                roots.files(&project, std::slice::from_ref(&file)),
                &project.join(&file),
            );
            let file = base.join(format!(
                "outside/{through}/../../allowed/project/src/main.rs"
            ));
            refused(
                roots.files(&project, &[file.to_str().unwrap().to_string()]),
                &file,
            );
        }
        // Up to a directory above the roots and down again is a way inside them:
        // nothing beside it is asked about.
        assert_eq!(
            roots.project(Some("../allowed/project")).unwrap(),
            allowed.join("project")
        );
        assert_eq!(
            roots.project(Some("../second")).unwrap(),
            base.join("second")
        );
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
        // A link to nothing outside the roots is one out of them all the same.
        symlink(base.join("outside/gone"), allowed.join("to-nothing")).unwrap();
        for root in ["to-nothing", "to-nothing/below"] {
            refused(roots.project(Some(root)), &allowed.join(root));
        }
        // To nothing inside them, or in a circle that never leaves them: a
        // directory that is not there.
        symlink("project/gone", allowed.join("to-nothing-inside")).unwrap();
        symlink("circle", allowed.join("circle")).unwrap();
        for root in ["to-nothing-inside", "circle"] {
            let missing = roots.project(Some(root)).unwrap_err();
            assert_eq!(missing.kind, ErrorKind::Io, "{root}");
        }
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

    /// A path that names another machine, a device or a drive nobody serves is
    /// refused as it is written: the server asks nothing of it (and so connects to
    /// no server a call names).
    #[cfg(windows)]
    #[test]
    fn a_path_on_a_file_system_nobody_serves_is_refused_unasked() {
        let fixture = fixture();
        let roots = &fixture.roots;
        let project = roots.project(Some("project")).unwrap();
        for path in [
            r"\\no-such-host.invalid\share\project",
            r"\\no-such-host.invalid\share\..\..\x",
            r"\\?\UNC\no-such-host.invalid\share\x",
            r"\\.\pipe\x",
            r"\\?\GLOBALROOT\Device\x",
            r"C:relative-to-the-drive",
        ] {
            let failure = roots.project(Some(path)).unwrap_err();
            assert_eq!(failure.kind, ErrorKind::OutsideProject, "{path}");
            let failure = roots.files(&project, &[path.to_string()]).unwrap_err();
            assert_eq!(failure.kind, ErrorKind::OutsideProject, "{path}");
        }
        // The roots themselves, as Windows writes them in full.
        let verbatim = fixture.base.join("allowed").canonicalize().unwrap();
        assert_eq!(
            roots.project(verbatim.to_str()).unwrap(),
            fixture.base.join("allowed")
        );
    }
}
