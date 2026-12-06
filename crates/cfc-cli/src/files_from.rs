//! `--files-from`: the files of a run as a list, for a caller with more of them than
//! a command line holds.
//!
//! The list is paths, each of them what `--file` takes: one per line, or ended by a
//! NUL byte with `--null`, for names that hold a line end. What a path means is not
//! decided here; the facade is handed the paths as they are.

use cfc_interface::error::{ErrorKind, Failure};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Reads the list from `file`, or from standard input without one.
pub fn read(file: Option<&Path>, null_separated: bool) -> Result<Vec<PathBuf>, Failure> {
    let mut list = Vec::new();
    match file {
        Some(path) => File::open(path)
            .and_then(|mut file| file.read_to_end(&mut list))
            .map_err(|error| Failure::reading(path, &error))?,
        None => io::stdin().lock().read_to_end(&mut list).map_err(|error| {
            Failure::new(
                ErrorKind::Io,
                format!("Cannot read the list of files from standard input: {error}"),
            )
        })?,
    };
    parse(&list, null_separated).map_err(|entry| {
        let mut error = Failure::new(
            ErrorKind::InvalidUtf8,
            format!(
                "The list of files names a path that is not valid Unicode: {}",
                String::from_utf8_lossy(entry)
            ),
        );
        error.path = file.map(Path::to_path_buf);
        error
    })
}

/// The paths of `list`: what stands between two line feeds (a carriage return in
/// front of a line feed belongs to the line end), or between two NUL bytes. Nothing
/// else is taken off a path: a name may begin or end with a blank. Empty entries are
/// no paths.
///
/// Fails with the entry that is no path on this platform (one that is not valid
/// Unicode, where paths are Unicode).
fn parse(list: &[u8], null_separated: bool) -> Result<Vec<PathBuf>, &[u8]> {
    let separator = if null_separated { 0 } else { b'\n' };
    list.split(|byte| *byte == separator)
        .map(|entry| match entry {
            [line @ .., b'\r'] if !null_separated => line,
            entry => entry,
        })
        .filter(|entry| !entry.is_empty())
        .map(path_of)
        .collect()
}

/// The path these bytes are: any bytes are one on Unix.
#[cfg(unix)]
fn path_of(bytes: &[u8]) -> Result<PathBuf, &[u8]> {
    use std::os::unix::ffi::OsStrExt;
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

/// The path these bytes are: UTF-8 elsewhere.
#[cfg(not(unix))]
fn path_of(bytes: &[u8]) -> Result<PathBuf, &[u8]> {
    std::str::from_utf8(bytes)
        .map(PathBuf::from)
        .map_err(|_| bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(list: &[u8], null_separated: bool) -> Vec<String> {
        parse(list, null_separated)
            .unwrap()
            .into_iter()
            .map(|path| path.to_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_list_is_one_path_per_line() {
        assert_eq!(paths(b"src/a.rs\nb.txt\n", false), ["src/a.rs", "b.txt"]);
        // Without a line end at the end, with the line ends of Windows, with empty
        // lines; a blank is part of a name.
        assert_eq!(paths(b"a\nb", false), ["a", "b"]);
        assert_eq!(paths(b"a\r\n\r\nb c \r\n\n", false), ["a", "b c "]);
        assert_eq!(paths(b"", false), [""; 0]);
        assert_eq!(paths(b"\n\n", false), [""; 0]);
        assert_eq!(
            paths("grüße.txt\n日本.md\n".as_bytes(), false),
            ["grüße.txt", "日本.md"]
        );
    }

    #[test]
    fn a_list_is_paths_that_end_with_a_nul_byte() {
        assert_eq!(paths(b"src/a.rs\0b.txt\0", true), ["src/a.rs", "b.txt"]);
        // A line end is part of a name here, and so is a carriage return.
        assert_eq!(
            paths(b"two\nlines\0b\r\0\0c", true),
            ["two\nlines", "b\r", "c"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_unicode_is_a_path_on_unix() {
        use std::os::unix::ffi::OsStrExt;
        let list = parse(b"caf\xe9.txt\n", false).unwrap();
        assert_eq!(list[0].as_os_str().as_bytes(), b"caf\xe9.txt");
    }

    #[test]
    fn a_list_that_cannot_be_read_is_an_error_with_its_path() {
        let missing = Path::new("no/such/list.txt");
        let error = read(Some(missing), false).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Io);
        assert_eq!(error.path.as_deref(), Some(missing));
    }
}
