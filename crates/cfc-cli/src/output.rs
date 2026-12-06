//! The file a document is written to: there as a whole, or not at all.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// How many names are tried for the temporary file before giving up.
const ATTEMPTS: u32 = 16;

/// A file that is being written and takes the place of its target only when it is
/// complete ([`commit`](Self::commit)).
///
/// The bytes go to a temporary file in the directory of the target, which a rename
/// puts in the place of the target at the end. Whatever ends the writing before that
/// (an error, a document beyond its limit, Ctrl-C, a panic) removes the temporary
/// file when this value is dropped and leaves the target as it was: a document of a
/// previous run stays, and no part of a document is ever found under the name of the
/// target.
///
/// A link at the target is followed: the file behind it is replaced, the link
/// stays. An existing file keeps its permissions. A target that exists and is no
/// regular file (`/dev/null`, a pipe) is written to directly, as there is nothing a
/// rename could replace it with.
pub struct OutputFile {
    file: Option<File>,
    target: PathBuf,
    /// The temporary file; `None` if the target is written directly.
    temporary: Option<PathBuf>,
}

impl OutputFile {
    /// Begins writing the file at `path`.
    pub fn create(path: &Path) -> io::Result<Self> {
        // Renaming over a link would replace the link, not the file behind it.
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        match fs::metadata(&target) {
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
            _ => {}
        }
        let (file, temporary) = create_beside(&target)?;
        Ok(Self {
            file: Some(file),
            target,
            temporary: Some(temporary),
        })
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
fn create_beside(target: &Path) -> io::Result<(File, PathBuf)> {
    let mut last_error = None;
    for attempt in 0..ATTEMPTS {
        let mut name = OsString::from(".");
        name.push(target.file_name().unwrap_or_default());
        name.push(format!(".{}.{attempt}.tmp", std::process::id()));
        let path = target.with_file_name(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((file, path)),
            // Left behind by a process of this id that was killed: the next name.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                last_error = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_error.unwrap_or_else(|| io::Error::other("no name for a temporary file")))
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
        let (_file, first) = create_beside(&target).unwrap();
        let (_file, second) = create_beside(&target).unwrap();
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
}
