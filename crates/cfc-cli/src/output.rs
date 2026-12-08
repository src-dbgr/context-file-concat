//! The file a document is written to: there as a whole, or not at all.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// How many names are tried for the temporary file before giving up.
const ATTEMPTS: u32 = 16;

/// How many links are followed from the path of an output file to the file.
const MAX_LINKS: u32 = 40;

/// The most a temporary file takes of the name of its target, in bytes. A file name
/// may be 255 bytes long on the usual file systems; the rest of the name of a
/// temporary file (a dot, the process id, a counter, `.tmp`) fits beside this.
const MAX_NAME_IN_TEMPORARY: usize = 200;

/// A file that is being written and takes the place of its target only when it is
/// complete ([`commit`](Self::commit)).
///
/// The bytes go to a temporary file in the directory of the target, which a rename
/// puts in the place of the target at the end. Whatever ends the writing before that
/// (an error, a document beyond its limit, an interrupt, a panic) removes the
/// temporary file when this value is dropped and leaves the target as it was: a
/// document of a previous run stays, and no part of a document is ever found under
/// the name of the target.
///
/// - A link at the path is followed, also one whose file does not exist yet: the
///   file behind it is written, the link stays.
/// - Nobody can read the temporary file who could not read the target: where a file
///   is replaced, the temporary file is created for its owner alone and given the
///   permissions of that file before a byte is written (on Unix; elsewhere the
///   permissions are taken over when the document is complete). A new file has the
///   permissions any new file gets.
/// - A target that exists and is no regular file (`/dev/null`, a pipe) is written to
///   directly, as there is nothing a rename could replace it with.
///
/// The target is replaced, not rewritten: it is a new file under the old name. What
/// follows from that (ownership, hard links, extended attributes, a target that is
/// read-only or open elsewhere) is described in docs/cli.md.
pub struct OutputFile {
    file: Option<File>,
    target: PathBuf,
    /// The temporary file; `None` if the target is written directly.
    temporary: Option<PathBuf>,
}

impl OutputFile {
    /// Begins writing the file at `path`. Fails if the file cannot be created
    /// there: its directory is missing or not writable, or it is a directory.
    pub fn create(path: &Path) -> io::Result<Self> {
        Self::create_at(resolve_target(path)?)
    }

    /// Begins writing the file `target`, a path that is resolved already (its
    /// directory and every link, as [`resolve_target`] does it): it is written
    /// as it is, and no link at its end is followed. For a caller that has
    /// judged where a path leads and wants that file written, not whatever the
    /// path leads to a moment later.
    pub fn create_at(target: PathBuf) -> io::Result<Self> {
        // The entry itself: the path was resolved, so a link there has appeared
        // since, and is not followed.
        let existing = match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(io::Error::other(
                    "became a symbolic link while it was resolved",
                ));
            }
            Ok(metadata) if metadata.is_dir() => {
                return Err(io::Error::other("is a directory"));
            }
            Ok(metadata) if !metadata.is_file() => {
                return Ok(Self {
                    file: Some(OpenOptions::new().write(true).open(&target)?),
                    target,
                    temporary: None,
                });
            }
            Ok(metadata) => Some(metadata),
            Err(_) => None,
        };
        let (file, temporary) = create_beside(&target, existing.as_ref())?;
        Ok(Self {
            file: Some(file),
            target,
            temporary: Some(temporary),
        })
    }

    /// The file that is written in the end: the path that was given, with its
    /// directory and every link resolved.
    pub fn target(&self) -> &Path {
        &self.target
    }

    /// The temporary file the bytes go to until then, beside the target; `None` if
    /// the target is written directly.
    #[cfg(test)]
    pub fn temporary(&self) -> Option<&Path> {
        self.temporary.as_deref()
    }

    /// The temporary files of this target that lie beside it: the one of this run,
    /// and those of other runs, which are writing right now or were killed before
    /// they could remove theirs. None of them is a document.
    pub fn temporaries_beside(&self) -> Vec<PathBuf> {
        let Some(directory) = self.target.parent() else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(directory) else {
            return Vec::new();
        };
        entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| self.is_temporary(path))
            .collect()
    }

    /// `true` if `path` has the name of a temporary file of this target (of any
    /// run): the names [`temporary_name`] makes, and no others.
    pub fn is_temporary(&self, path: &Path) -> bool {
        path.file_name()
            .is_some_and(|name| is_temporary_name(&self.target, name))
    }

    /// The file is complete: makes it the target. Everything written has to have
    /// reached this value (flush the writers in front of it first).
    pub fn commit(mut self) -> io::Result<()> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        let Some(temporary) = self.temporary.clone() else {
            return file.sync_all().or_else(ignore_unsupported_sync);
        };
        // On disk before the rename makes it the file: after a crash the name holds
        // the previous document or this one, not an empty file.
        file.sync_all()?;
        // Where the permissions were not set when the file was created.
        #[cfg(not(unix))]
        if let Ok(metadata) = fs::metadata(&self.target) {
            fs::set_permissions(&temporary, metadata.permissions())?;
        }
        // Closed before it is renamed, which Windows insists on.
        drop(file);
        fs::rename(&temporary, &self.target)?;
        // Nothing left for `drop` to remove.
        self.temporary = None;
        Ok(())
    }
}

/// The file `path` stands for: `path` with the links it names followed, in its
/// directory as the file system resolves it. The file itself need not exist; its
/// directory has to.
///
/// A link is followed by reading it, not by asking the file system for the file
/// behind it, so that a link to a file that does not exist yet leads to that file
/// (and is not replaced by one).
pub fn resolve_target(path: &Path) -> io::Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        let is_link =
            fs::symlink_metadata(&current).is_ok_and(|metadata| metadata.file_type().is_symlink());
        if !is_link {
            let name = current
                .file_name()
                .ok_or_else(|| io::Error::other("names no file"))?;
            let directory = match current.parent() {
                Some(directory) if !directory.as_os_str().is_empty() => directory,
                _ => Path::new("."),
            };
            return Ok(fs::canonicalize(directory)?.join(name));
        }
        let leads_to = fs::read_link(&current)?;
        // A relative link is one from the directory it lies in.
        current = match current.parent() {
            Some(directory) => directory.join(leads_to),
            None => leads_to,
        };
    }
    Err(io::Error::other("too many levels of symbolic links"))
}

/// Devices and pipes have nothing to synchronize, and say so in different ways.
fn ignore_unsupported_sync(_: io::Error) -> io::Result<()> {
    Ok(())
}

impl Write for OutputFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match &mut self.file {
            Some(file) => file.write(bytes),
            None => Err(io::Error::other("the output is closed")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.file {
            Some(file) => file.flush(),
            None => Ok(()),
        }
    }
}

impl Drop for OutputFile {
    fn drop(&mut self) {
        // Not committed: what was written is no document.
        drop(self.file.take());
        if let Some(temporary) = self.temporary.take() {
            // Best effort; there is nobody left to tell.
            let _ = fs::remove_file(temporary);
        }
    }
}

/// Creates a new file in the directory of `target`, under a name no other run uses.
/// `existing` is the file the new one is going to replace, if there is one: the new
/// file is never readable by more than that one is.
fn create_beside(target: &Path, existing: Option<&fs::Metadata>) -> io::Result<(File, PathBuf)> {
    let mut last_error = None;
    for attempt in 0..ATTEMPTS {
        let path = target.with_file_name(temporary_name(target, attempt));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if existing.is_some() {
            use std::os::unix::fs::OpenOptionsExt;
            // For the owner alone until it has the permissions of the file it
            // replaces; a file that replaces none is created like any new file.
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => {
                #[cfg(unix)]
                if let Some(existing) = existing {
                    if let Err(error) = file.set_permissions(existing.permissions()) {
                        drop(file);
                        let _ = fs::remove_file(&path);
                        return Err(error);
                    }
                }
                #[cfg(not(unix))]
                let _ = existing;
                return Ok((file, path));
            }
            // Left behind by a process of this id that was killed: the next name.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                last_error = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("no name for a temporary file")))
}

/// The name of the temporary file of `target`: hidden, with the name of the target
/// in it (as much of it as leaves the name short enough for a file name), the id of
/// this process and `attempt`: `.<name>.<pid>.<attempt>.tmp`.
fn temporary_name(target: &Path, attempt: u32) -> OsString {
    let mut temporary = temporary_prefix(target);
    temporary.push(format!(
        "{}.{attempt}{TEMPORARY_SUFFIX}",
        std::process::id()
    ));
    temporary
}

/// What the name of a temporary file ends with.
const TEMPORARY_SUFFIX: &str = ".tmp";

/// What the name of every temporary file of `target` begins with: `.<name>.`
fn temporary_prefix(target: &Path) -> OsString {
    let name = target.file_name().unwrap_or_default();
    let mut prefix = OsString::from(".");
    if name.len() <= MAX_NAME_IN_TEMPORARY {
        prefix.push(name);
    } else {
        // Only a name: what is not Unicode in it may be replaced.
        let name = name.to_string_lossy();
        let mut end = MAX_NAME_IN_TEMPORARY;
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        prefix.push(&name[..end]);
    }
    prefix.push(".");
    prefix
}

/// `true` if `name` is a name [`temporary_name`] makes for `target`, for any process
/// and any attempt: the prefix of the target, two numbers with a dot between them,
/// the suffix. This is the definition of the name read the other way, not a guess
/// at what a temporary file might be called.
fn is_temporary_name(target: &Path, name: &std::ffi::OsStr) -> bool {
    let prefix = temporary_prefix(target);
    let Some(rest) = name
        .as_encoded_bytes()
        .strip_prefix(prefix.as_encoded_bytes())
    else {
        return false;
    };
    let Some(numbers) = rest.strip_suffix(TEMPORARY_SUFFIX.as_bytes()) else {
        return false;
    };
    let is_number = |digits: &[u8]| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit);
    let mut parts = numbers.split(|byte| *byte == b'.');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(process), Some(attempt), None) if is_number(process) && is_number(attempt)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names_in(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_committed_file_is_the_target_and_nothing_else_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.txt");

        let mut output = OutputFile::create(&target).unwrap();
        output.write_all(b"the document").unwrap();
        // Not there before it is complete.
        assert!(!target.exists());
        output.commit().unwrap();

        assert_eq!(fs::read(&target).unwrap(), b"the document");
        assert_eq!(names_in(dir.path()), ["out.txt"]);
    }

    #[test]
    fn a_file_that_is_not_committed_leaves_no_trace() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.txt");

        let mut output = OutputFile::create(&target).unwrap();
        output.write_all(b"half a docu").unwrap();
        drop(output);

        assert!(names_in(dir.path()).is_empty());
    }

    #[test]
    fn a_previous_document_stays_until_the_new_one_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.txt");
        fs::write(&target, "the previous document").unwrap();

        let mut output = OutputFile::create(&target).unwrap();
        output.write_all(b"half a docu").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"the previous document");
        drop(output);
        assert_eq!(fs::read(&target).unwrap(), b"the previous document");
        assert_eq!(names_in(dir.path()), ["out.txt"]);

        let mut output = OutputFile::create(&target).unwrap();
        output.write_all(b"the new document").unwrap();
        output.commit().unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"the new document");
        assert_eq!(names_in(dir.path()), ["out.txt"]);
    }

    #[test]
    fn a_name_that_is_taken_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.txt");
        let (_file, first) = create_beside(&target, None).unwrap();
        let (_file, second) = create_beside(&target, None).unwrap();
        assert_ne!(first, second);
        assert_eq!(first.parent(), target.parent());
    }

    #[test]
    fn a_directory_and_a_missing_directory_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(OutputFile::create(dir.path()).is_err());
        assert!(OutputFile::create(&dir.path().join("missing/out.txt")).is_err());
        assert!(names_in(dir.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_followed_and_permissions_are_kept() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.txt");
        let link = dir.path().join("link.txt");
        fs::write(&real, "before").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let mut output = OutputFile::create(&link).unwrap();
        output.write_all(b"after").unwrap();
        output.commit().unwrap();

        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"after");
        let mode = fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// What is no regular file cannot be replaced by a rename: it is written to.
    #[cfg(unix)]
    #[test]
    fn a_device_is_written_to_and_stays_a_device() {
        let null = Path::new("/dev/null");
        let mut output = OutputFile::create(null).unwrap();
        output.write_all(b"gone").unwrap();
        output.commit().unwrap();
        assert!(!fs::metadata(null).unwrap().is_file());
    }

    #[test]
    fn the_target_and_the_temporary_file_are_told() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().canonicalize().unwrap();
        let output = OutputFile::create(&dir.path().join("out.txt")).unwrap();
        assert_eq!(output.target(), directory.join("out.txt"));
        let temporary = output.temporary().unwrap();
        assert_eq!(temporary.parent(), Some(directory.as_path()));
        assert!(temporary.exists());
        let name = temporary.file_name().unwrap().to_str().unwrap();
        assert!(
            name.starts_with(".out.txt.") && name.ends_with(".tmp"),
            "{name}"
        );
    }

    /// A name at the limit of what a file may be called still has a temporary file.
    /// (Where a whole path may not be longer than such a name, there is no such
    /// file to begin with.)
    #[cfg(unix)]
    #[test]
    fn a_long_name_has_a_temporary_file_with_a_shorter_one() {
        let dir = tempfile::tempdir().unwrap();
        // 255 bytes, and with characters of several bytes around the cut.
        let name = format!("{}.txt", "ä".repeat(125));
        assert_eq!(name.len(), 254);
        let target = dir.path().join(&name);
        assert!(temporary_name(&target, 0).len() < 255);
        assert!(temporary_name(Path::new("out.txt"), 3)
            .to_str()
            .unwrap()
            .starts_with(".out.txt."));

        let mut output = OutputFile::create(&target).unwrap();
        output.write_all(b"the document").unwrap();
        output.commit().unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"the document");
        assert_eq!(names_in(dir.path()), [name]);
    }

    /// A link to a file that is not there yet leads to that file: the file is
    /// created, the link is not replaced by one.
    #[cfg(unix)]
    #[test]
    fn a_link_to_a_file_that_does_not_exist_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let directory = dir.path().canonicalize().unwrap();
        fs::create_dir(directory.join("real")).unwrap();
        // Relative, as links usually are, and through a second link.
        std::os::unix::fs::symlink("real/out.txt", directory.join("link.txt")).unwrap();
        std::os::unix::fs::symlink("link.txt", directory.join("link-to-link.txt")).unwrap();

        let mut output = OutputFile::create(&directory.join("link-to-link.txt")).unwrap();
        assert_eq!(output.target(), directory.join("real/out.txt"));
        output.write_all(b"the document").unwrap();
        output.commit().unwrap();

        for link in ["link.txt", "link-to-link.txt"] {
            let metadata = fs::symlink_metadata(directory.join(link)).unwrap();
            assert!(metadata.file_type().is_symlink(), "{link} is still a link");
            assert_eq!(fs::read(directory.join(link)).unwrap(), b"the document");
        }
        assert_eq!(names_in(&directory.join("real")), ["out.txt"]);

        // A link that leads to itself leads nowhere.
        std::os::unix::fs::symlink("loop.txt", directory.join("loop.txt")).unwrap();
        assert!(OutputFile::create(&directory.join("loop.txt")).is_err());
    }

    /// While it is written, the temporary file is readable by nobody who could not
    /// read the file it replaces.
    #[cfg(unix)]
    #[test]
    fn the_temporary_file_has_the_permissions_of_the_file_it_replaces_from_the_start() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("secret.txt");
        fs::write(&target, "before").unwrap();
        for permissions in [0o600, 0o640, 0o400] {
            fs::set_permissions(&target, fs::Permissions::from_mode(permissions)).unwrap();
            let mut output = OutputFile::create(&target).unwrap();
            // Before a byte of the document is in it.
            assert_eq!(mode(output.temporary().unwrap()), permissions);
            output.write_all(b"after").unwrap();
            output.commit().unwrap();
            assert_eq!(mode(&target), permissions);
            assert_eq!(fs::read(&target).unwrap(), b"after");
        }

        // A file that replaces none is a new file like any other.
        let fresh = dir.path().join("fresh.txt");
        let reference = dir.path().join("reference.txt");
        fs::write(&reference, "").unwrap();
        let output = OutputFile::create(&fresh).unwrap();
        assert_eq!(mode(output.temporary().unwrap()), mode(&reference));
        output.commit().unwrap();
        assert_eq!(mode(&fresh), mode(&reference));
    }

    /// A temporary file is known by its name: the one this module gives it, for any
    /// process, and nothing that only looks similar.
    #[test]
    fn a_temporary_file_is_recognized_by_the_name_it_was_given() {
        let target = Path::new("dir").join("out.txt");
        for attempt in [0, 7, 15] {
            let name = temporary_name(&target, attempt);
            assert!(is_temporary_name(&target, &name), "{name:?}");
        }
        let is = |name: &str| is_temporary_name(&target, std::ffi::OsStr::new(name));
        assert!(is(".out.txt.1.0.tmp"));
        assert!(is(".out.txt.4294967295.15.tmp"));
        // The document, its neighbours, and the temporary files of other targets.
        for other in [
            "out.txt",
            ".out.txt",
            ".out.txt.tmp",
            ".out.txt.12.tmp",
            ".out.txt.12.0.1.tmp",
            ".out.txt.12.x.tmp",
            ".out.txt..0.tmp",
            ".out.txt.12.0.tmp.bak",
            ".out.md.12.0.tmp",
            "out.txt.12.0.tmp",
            ".out.txt.5.12.0.tmp",
        ] {
            assert!(!is(other), "{other}");
        }
        // The last one is the temporary file of `out.txt.5`.
        assert!(is_temporary_name(
            Path::new("out.txt.5"),
            std::ffi::OsStr::new(".out.txt.5.12.0.tmp")
        ));
    }

    #[test]
    fn the_temporary_files_beside_a_target_are_those_of_every_run() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("out.txt");
        // Left behind by a run that was killed, and files that are something else.
        for name in [
            ".out.txt.4711.0.tmp",
            ".out.txt.4711.3.tmp",
            ".other.txt.4711.0.tmp",
            "notes.tmp",
        ] {
            fs::write(dir.path().join(name), "").unwrap();
        }
        let output = OutputFile::create(&target).unwrap();
        let mut beside: Vec<String> = output
            .temporaries_beside()
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        beside.sort();
        let own = output
            .temporary()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let mut expected = vec![
            ".out.txt.4711.0.tmp".to_string(),
            ".out.txt.4711.3.tmp".to_string(),
            own,
        ];
        expected.sort();
        assert_eq!(beside, expected);
        assert!(output.is_temporary(output.temporary().unwrap()));
        assert!(!output.is_temporary(output.target()));
    }
}
