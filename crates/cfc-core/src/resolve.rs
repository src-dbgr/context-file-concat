//! Where a path leads, also when nothing is there.

use std::path::{Component, Path, PathBuf};

/// How many links that lead to nothing are followed in a row before a path is
/// given up as one that leads nowhere. More than a file system follows before it
/// gives up on a path itself.
const MAX_LINKS_IN_A_ROW: usize = 64;

/// Where `path` leads: the path as the file system resolves it (absolute, without
/// `.` and `..`, every link replaced by what it leads to), also where it names
/// something that is not there.
///
/// For a path that can be resolved this is [`Path::canonicalize`]. For one that
/// cannot, it is where the path would lead if what is missing were there: the part
/// that is there is resolved by the file system, a link on the way that leads to
/// nothing is followed by what it says, and the names that are missing are added
/// as they are written (a `..` among them takes back the name before it).
///
/// This is for whoever has to decide whether a path lies inside a directory before
/// anything is read through it, and has to decide the same way whether there is
/// something at its end or not: `resolve_path(path)` begins with the resolved
/// directory, or it does not, and the answer tells nothing about what exists
/// outside of it. A run that keeps to its project judges its links by this
/// ([`Concat::links_out_of_project`](crate::Concat::links_out_of_project)).
///
/// `None` if the path leads nowhere: its links lead in a circle, or a part of it
/// cannot be looked at. Nothing can be read through such a path either.
///
/// The answer is that of the moment: a file system that is changed meanwhile may
/// resolve the path differently afterwards.
pub fn resolve_path(path: &Path) -> Option<PathBuf> {
    let mut path = std::path::absolute(path).ok()?;
    for _ in 0..=MAX_LINKS_IN_A_ROW {
        if let Ok(resolved) = path.canonicalize() {
            return Some(resolved);
        }
        // The longest beginning of the path that is an entry of its directory. A
        // link that leads to nothing is one as well.
        let there = path
            .ancestors()
            .find(|beginning| beginning.symlink_metadata().is_ok())?;
        let missing = path.strip_prefix(there).ok()?;
        if let Ok(resolved) = there.canonicalize() {
            return Some(with_names(resolved, missing));
        }
        // An entry that cannot be resolved is a link that leads to nothing: where
        // it says it leads is where the path goes on. What a link says is relative
        // to the directory the link is in.
        let target = std::fs::read_link(there).ok()?;
        let mut leads_to = there.parent()?.join(target);
        // (Joining nothing would end the path with a separator, which asks for
        // the directory behind a link instead of the link.)
        if !missing.as_os_str().is_empty() {
            leads_to.push(missing);
        }
        path = leads_to;
    }
    None
}

/// `resolved`, a path without links, followed by the names of `missing`: `..`
/// takes back a name (at the root there is none to take back), `.` adds nothing.
fn with_names(mut resolved: PathBuf, missing: &Path) -> PathBuf {
    for component in missing.components() {
        match component {
            Component::Normal(name) => resolved.push(name),
            Component::ParentDir => {
                resolved.pop();
            }
            // `.`; a root or a prefix is none of a path that follows another.
            _ => {}
        }
    }
    resolved
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// A directory with a project and a directory beside it: as it is named, and
    /// as the file system resolves it. (Paths are made from the first and expected
    /// below the second: the two differ where the temporary directory is reached
    /// through a link, and on Windows in how they are written.)
    fn directory() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().to_path_buf();
        fs::create_dir_all(named.join("project/src")).unwrap();
        fs::write(named.join("project/src/main.rs"), "fn main() {}\n").unwrap();
        fs::create_dir(named.join("outside")).unwrap();
        let resolved = named.canonicalize().unwrap();
        (dir, named, resolved)
    }

    #[test]
    fn a_path_that_is_there_is_resolved_by_the_file_system() {
        let (_dir, named, _) = directory();
        for path in [
            named.join("project"),
            named.join("project/src/main.rs"),
            named.join("project/src/../src/./main.rs"),
        ] {
            assert_eq!(resolve_path(&path), Some(path.canonicalize().unwrap()));
        }
    }

    #[test]
    fn what_is_missing_is_added_as_it_is_written() {
        let (_dir, named, resolved) = directory();
        let project = resolved.join("project");
        assert_eq!(
            resolve_path(&named.join("project/missing")),
            Some(project.join("missing"))
        );
        assert_eq!(
            resolve_path(&named.join("project/src/missing/deeper.txt")),
            Some(project.join("src").join("missing").join("deeper.txt"))
        );
        // A `..` among the missing names takes back the name before it, and one
        // more leaves the directory that is there.
        assert_eq!(
            resolve_path(&named.join("project/missing/../other")),
            Some(project.join("other"))
        );
        assert_eq!(
            resolve_path(&named.join("project/missing/../../outside/secret.txt")),
            Some(resolved.join("outside").join("secret.txt"))
        );
        // Above the root there is nothing.
        let top = named.ancestors().last().unwrap();
        assert_eq!(
            resolve_path(&top.join("no-such-entry-of-the-root/../../x")),
            Some(top.canonicalize().unwrap().join("x"))
        );
    }

    /// A link that leads to nothing is followed by what it says, however many of
    /// them there are in a row, and a directory on the way that is a link counts as
    /// what it leads to. The answer is the same before and after the target is
    /// there.
    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_to_nothing_is_followed_by_what_it_says() {
        use std::os::unix::fs::symlink;

        let (_dir, _, base) = directory();
        let (project, outside) = (base.join("project"), base.join("outside"));
        symlink("missing.txt", project.join("inside")).unwrap();
        symlink(outside.join("missing.txt"), project.join("out")).unwrap();
        symlink("../../outside/missing.txt", project.join("src/relative")).unwrap();
        symlink("out", project.join("hop")).unwrap();
        symlink(&outside, project.join("dir")).unwrap();
        symlink("dir/missing.txt", project.join("behind")).unwrap();
        symlink(outside.join("no-dir"), project.join("no-dir")).unwrap();

        let gone = outside.join("missing.txt");
        let expected = [
            ("inside", project.join("missing.txt")),
            ("out", gone.clone()),
            ("src/relative", gone.clone()),
            ("hop", gone.clone()),
            ("behind", gone.clone()),
            ("dir/missing.txt", gone.clone()),
            // Below a link that leads to nothing.
            ("no-dir/below.txt", outside.join("no-dir").join("below.txt")),
            ("out/below", gone.join("below")),
        ];
        let resolved = || -> Vec<Option<PathBuf>> {
            expected
                .iter()
                .map(|(path, _)| resolve_path(&project.join(path)))
                .collect()
        };
        let before = resolved();
        for ((path, expected), resolved) in expected.iter().zip(&before) {
            assert_eq!(resolved.as_ref(), Some(expected), "{path}");
        }

        fs::write(&gone, "now it is there").unwrap();
        fs::create_dir(outside.join("no-dir")).unwrap();
        fs::write(project.join("missing.txt"), "and this").unwrap();
        // (`out/below` is now below a file, which leads nowhere new.)
        assert_eq!(resolved()[..7], before[..7]);
    }

    #[cfg(unix)]
    #[test]
    fn links_in_a_circle_lead_nowhere() {
        use std::os::unix::fs::symlink;

        let (_dir, _, base) = directory();
        let project = base.join("project");
        symlink("itself", project.join("itself")).unwrap();
        symlink("b", project.join("a")).unwrap();
        symlink("a", project.join("b")).unwrap();
        for path in ["itself", "a", "b", "a/below.txt"] {
            assert_eq!(resolve_path(&project.join(path)), None, "{path}");
        }
        // A long row of links that ends somewhere is no circle.
        symlink("missing.txt", project.join("link-0")).unwrap();
        for number in 1..=20 {
            let (link, target) = (format!("link-{number}"), format!("link-{}", number - 1));
            symlink(target, project.join(link)).unwrap();
        }
        assert_eq!(
            resolve_path(&project.join("link-20")),
            Some(project.join("missing.txt"))
        );
    }
}
