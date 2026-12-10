//! What git writes is read without git; what a run makes of the changes is tested
//! against repositories that are made for the test (`cfc_test_support::repository`,
//! which skips a test where there is no git, unless the machine is CI).

use super::*;
use crate::{Boundary, Concat, Format, Header, Report, SkipReason, TreeScope};
use cfc_test_support::repository::Repository;
use std::collections::HashSet;
use std::fs;
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// What git writes
// ---------------------------------------------------------------------------

fn tracked<'a>(status: u8, path: &'a str, from: Option<&'a str>) -> Tracked<'a> {
    Tracked {
        status,
        path: path.as_bytes(),
        from: from.map(str::as_bytes),
        unchanged_if: None,
    }
}

#[test]
fn the_records_of_a_listing_are_read_with_their_names_as_they_are() {
    let output = b":100644 100644 1111111 0000000 M\0sub/a b.txt\0\
        :100644 000000 1111111 0000000 D\0gone.txt\0\
        :100644 100644 1111111 1111111 R100\0old name.txt\0new\nname.txt\0\
        :000000 100644 0000000 3333333 A\0:colon.txt\0\
        1\t1\tsub/a b.txt\0\
        0\t1\tgone.txt\0\
        0\t0\t\0old name.txt\0new\nname.txt\0\
        1\t0\t:colon.txt\0";
    let files = parse_listing(output).unwrap();
    assert_eq!(
        files,
        [
            tracked(b'M', "sub/a b.txt", None),
            tracked(b'D', "gone.txt", None),
            tracked(b'R', "new\nname.txt", Some("old name.txt")),
            tracked(b'A', ":colon.txt", None),
        ]
    );
    let kinds: Vec<ChangeKind> = files.iter().map(Tracked::kind).collect();
    assert_eq!(
        kinds,
        [
            ChangeKind::Modified,
            ChangeKind::Deleted,
            ChangeKind::Renamed,
            ChangeKind::Added
        ]
    );

    assert_eq!(parse_listing(b"").unwrap(), []);
    // A listing that was cut off is none, and neither is one with more in it.
    assert!(parse_listing(b":100644 100644 1 2 M\0a.txt").is_err());
    assert!(parse_listing(b":100644 100644 1 2 R90\0a.txt\0").is_err());
    assert!(parse_listing(b":100644 100644 1 2 M\0a.txt\x001\t1\ta.txt\0\0diff").is_err());
}

/// Git is not to write the index, so it lists a file whose time stamp alone has
/// changed. It has no count for it, and that is how such a file is told.
#[test]
fn a_file_in_which_nothing_differs_is_no_change() {
    let output = b":100644 100644 1 0 M\0touched.txt\0\
        :100644 100644 1 0 M\0changed.txt\0\
        :100644 100755 1 0 M\0mode.sh\0\
        :100644 120000 1 0 T\0link\0\
        :100644 100644 1 0 M\0binary.png\0\
        :000000 000000 0 0 U\0conflict.txt\0\
        2\t1\tchanged.txt\0\
        -\t-\tbinary.png\0";
    let files = parse_listing(output).unwrap();
    let listed: Vec<&[u8]> = files.iter().map(|file| file.path).collect();
    assert_eq!(
        listed,
        [
            &b"changed.txt"[..],
            b"mode.sh",
            b"link",
            b"binary.png",
            b"conflict.txt"
        ]
    );
    // A binary file has a count whatever is in it: whether it has changed is yet
    // to be told, by the object it was recorded as. Of no other file.
    let unsure: Vec<(&[u8], &[u8])> = files
        .iter()
        .filter_map(|file| Some((file.path, file.unchanged_if?)))
        .collect();
    assert_eq!(unsure, [(&b"binary.png"[..], &b"1"[..])]);
    // Not of one git has hashed (it says what it is now), and not of a link.
    let hashed = b":100644 100644 1 2 M\0staged.png\0:120000 120000 1 0 M\0link\0\
        -\t-\tstaged.png\0-\t-\tlink\0";
    let files = parse_listing(hashed).unwrap();
    assert_eq!(files.len(), 2);
    assert!(files.iter().all(|file| file.unchanged_if.is_none()));
}

#[test]
fn the_first_line_of_a_part_is_written_as_git_writes_it() {
    let line = |before: &str, after: &str| {
        String::from_utf8(header(before.as_bytes(), after.as_bytes())).unwrap()
    };
    assert_eq!(line("a.txt", "a.txt"), "diff --git a/a.txt b/a.txt");
    assert_eq!(
        line("old name.txt", "sub/new \u{fc}.txt"),
        "diff --git a/old name.txt b/sub/new \u{fc}.txt"
    );
    // What a line cannot hold, and what the quoting is written with.
    assert_eq!(
        line("a.txt", "ta\tb \"q\" \\ \n\u{1}\u{7f}.txt"),
        "diff --git a/a.txt \"b/ta\\tb \\\"q\\\" \\\\ \\n\\001\\177.txt\""
    );
}

/// The parts of a diff, read as git writes them.
fn parts_of(
    diff: &[u8],
    wanted: &[(&str, &str)],
    limit: u64,
) -> Result<Vec<(String, String)>, CoreError> {
    let paths: Vec<(Vec<u8>, PathBuf)> = wanted
        .iter()
        .map(|(header, path)| (header.as_bytes().to_vec(), PathBuf::from(path)))
        .collect();
    let wanted: HashMap<&[u8], &PathBuf> = paths
        .iter()
        .map(|(header, path)| (header.as_slice(), path))
        .collect();
    let mut parts: Vec<(String, String)> = wanted_parts(&mut &diff[..], &wanted, limit)?
        .into_iter()
        .map(|(path, part)| (path.display().to_string(), String::from_utf8(part).unwrap()))
        .collect();
    parts.sort();
    Ok(parts)
}

#[test]
fn the_parts_of_a_diff_are_kept_for_the_files_that_are_wanted() {
    let diff =
        b"diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+diff --git x\n\
        * Unmerged path c.txt\n\
        diff --git a/b.txt b/b.txt\ndeleted file mode 100644\n@@ -1 +0,0 @@\n-two\n\
        diff --git a/link b/link\ndeleted file mode 100644\n-file\n\
        diff --git a/link b/link\nnew file mode 120000\n+target\n\\ No newline at end of file\n";
    let a = ("diff --git a/a.txt b/a.txt", "a.txt");
    let b = ("diff --git a/b.txt b/b.txt", "b.txt");
    let link = ("diff --git a/link b/link", "link");

    // A line of content that looks like the first line of a part begins with a
    // sign, and so is none; what git says about a conflict is no line of a part.
    let parts = parts_of(diff, &[a, link], u64::MAX).unwrap();
    assert_eq!(
        parts,
        [
            (
                "a.txt".to_string(),
                "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+diff --git x\n"
                    .to_string()
            ),
            // A file whose type has changed: both of its parts.
            (
                "link".to_string(),
                "diff --git a/link b/link\ndeleted file mode 100644\n-file\n\
                 diff --git a/link b/link\nnew file mode 120000\n+target\n\\ No newline at end of file\n"
                    .to_string()
            ),
        ]
    );
    assert_eq!(parts_of(diff, &[], u64::MAX).unwrap(), []);
    assert_eq!(parts_of(b"", &[a], u64::MAX).unwrap(), []);

    // The limit is that of what is kept, and ends the reading.
    let part_of_b = parts_of(diff, &[b], u64::MAX).unwrap()[0].1.len() as u64;
    assert!(parts_of(diff, &[b], part_of_b).is_ok());
    assert_eq!(
        parts_of(diff, &[b], part_of_b - 1).unwrap_err(),
        CoreError::OutputTooLarge {
            limit: part_of_b - 1
        }
    );
    assert_eq!(
        parts_of(diff, &[a, b, link], 100).unwrap_err(),
        CoreError::OutputTooLarge { limit: 100 }
    );

    // A line longer than what is read at once is one line: what looks like the
    // beginning of a part inside of it is none.
    let mut long = b"diff --git a/a.txt b/a.txt\n+".to_vec();
    long.extend(std::iter::repeat_n(b'x', PIECE_OF_A_LINE as usize - 2));
    long.extend(b"diff --git a/b.txt b/b.txt\n+next\n");
    let parts = parts_of(&long, &[a, b], u64::MAX).unwrap();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].1.len(), long.len());
}

#[test]
fn the_filters_and_the_transports_of_a_repository_are_switched_off_by_their_names() {
    let configured =
        b"filter.lfs.clean\0protocol.foo.allow\0filter.lfs.smudge\0filter.lfs.required\0\
        protocol.allow\0filter.My Filter.process\0protocol.Bar.Baz.allow\0protocol.foo.allow\0";
    assert_eq!(
        overriding(configured).unwrap(),
        [
            "filter.lfs.clean=",
            "filter.lfs.smudge=",
            "filter.lfs.process=",
            "filter.lfs.required=false",
            "filter.My Filter.clean=",
            "filter.My Filter.smudge=",
            "filter.My Filter.process=",
            "filter.My Filter.required=false",
            "protocol.foo.allow=never",
            "protocol.Bar.Baz.allow=never",
        ]
    );
    assert_eq!(overriding(b"").unwrap(), Vec::<String>::new());
    assert_eq!(
        overriding(b"protocol.allow\0").unwrap(),
        Vec::<String>::new()
    );
    // A name a setting cannot be written with.
    assert_eq!(
        overriding(b"filter.a=b.clean\0").unwrap_err(),
        "filter.a=b.clean"
    );
    assert!(overriding(b"filter.a\nb.clean\0").is_err());
    assert!(overriding(b"filter.\xff.clean\0").is_err());
    assert!(overriding(b"protocol.a=b.allow\0").is_err());
}

#[test]
fn the_version_of_git_is_its_first_two_numbers() {
    assert_eq!(version_of("git version 2.45.1\n"), Some((2, 45)));
    assert_eq!(
        version_of("git version 2.39.3 (Apple Git-146)"),
        Some((2, 39))
    );
    assert_eq!(version_of("git version 2.47.0.windows.2"), Some((2, 47)));
    assert_eq!(version_of("git version two"), None);
    assert_eq!(version_of(""), None);
    // The git of the systems people have (2.34, 2.39, 2.43) is new enough.
    assert!((2, 31) < OLDEST_FOR_A_CONFINED_RUN && (2, 34) >= OLDEST_FOR_A_CONFINED_RUN);
    assert_eq!(
        cfc_test_support::repository::version().is_some(),
        cfc_test_support::repository::available()
    );
}

#[test]
fn a_name_is_a_path_of_the_project_or_none() {
    let path = |name: &str| path_of(name.as_bytes());
    assert_eq!(path("a.txt"), Some(PathBuf::from("a.txt")));
    assert_eq!(
        path("src/app/sp ace \u{fc}.rs"),
        Some(["src", "app", "sp ace \u{fc}.rs"].iter().collect())
    );
    for none in [
        "",
        "/etc/passwd",
        "../outside.txt",
        "a/../../b",
        "a//b",
        "./a",
        "a/.",
        "nested-repository/",
    ] {
        assert_eq!(path(none), None, "{none}");
    }
    #[cfg(windows)]
    for none in ["C:/Windows", "a\\..\\b", "stream.txt:data"] {
        assert_eq!(path(none), None, "{none}");
    }
    let listing = b"a.txt\0sub/b c.txt\0";
    let listed: Vec<&[u8]> = names(listing).collect();
    assert_eq!(listed, [&b"a.txt"[..], &b"sub/b c.txt"[..]]);
}

#[test]
fn what_could_be_an_option_is_no_revision() {
    for revision in ["main", "v1.2.0", "HEAD~3", "origin/main", "a1b2c3d", "@{u}"] {
        assert!(may_be_a_revision(revision), "{revision}");
    }
    for none in ["", "-x", "--output=/tmp/x", "-", "a\nb", "a\0b"] {
        assert!(!may_be_a_revision(none), "{none:?}");
    }
}

// ---------------------------------------------------------------------------
// Runs over the changed files
// ---------------------------------------------------------------------------

/// A repository in the directory `project` of a temporary one; `None` without git.
fn repository() -> Option<(TempDir, Repository)> {
    let dir = tempfile::tempdir().unwrap();
    let repository = Repository::init(&dir.path().join("project"))?;
    Some((dir, repository))
}

fn concat(root: &Path) -> Concat<'static> {
    Concat::new(root).header(Header::None)
}

fn in_working_tree() -> ChangedFiles {
    ChangedFiles::in_working_tree()
}

/// A document with the paths it shows written with `/` on every platform. (The
/// names in a diff are written by git, with `/` everywhere.)
fn portable(document: &str) -> String {
    match cfg!(windows) {
        true => document.replace(std::path::MAIN_SEPARATOR, "/"),
        false => document.to_string(),
    }
}

/// `path` from `root`, with `/`.
fn from_root(root: &Path, path: &Path) -> String {
    let names: Vec<String> = path
        .strip_prefix(root)
        .unwrap()
        .components()
        .map(|name| name.as_os_str().to_string_lossy().into_owned())
        .collect();
    names.join("/")
}

/// What a report tells about the files of a run: `kind path`, with the name a
/// renamed file had and the reason a file has no content.
fn told(root: &Path, report: &Report) -> Vec<String> {
    report
        .files
        .iter()
        .map(|file| {
            let mut line = match &file.change {
                Some(change) => change.kind.name().to_string(),
                None => "-".to_string(),
            };
            line += &format!(" {}", from_root(root, &file.path));
            if let Some(from) = file.change.as_ref().and_then(|c| c.renamed_from.as_ref()) {
                line += &format!(" <- {}", from_root(root, from));
            }
            if let Some(reason) = &file.skipped {
                line += &format!(" ({})", reason.name());
            }
            line
        })
        .collect()
}

/// A repository with one commit, and a working tree with every kind of change.
fn changed_working_tree() -> Option<(TempDir, Repository)> {
    let (dir, repository) = repository()?;
    repository.write(".gitignore", "ignored.log\n");
    repository.write("modified.txt", "one\n");
    repository.write("staged.txt", "one\n");
    repository.write("gone.txt", "bye\n");
    repository.write("old name.txt", "a\nb\nc\nd\ne\n");
    repository.write("same.txt", "same\n");
    repository.write("src/\u{fc}mlaut datei.rs", "fn old() {}\n");
    repository.commit_all("first");

    repository.write("modified.txt", "two\n");
    repository.write("staged.txt", "two\n");
    repository.git(&["add", "staged.txt"]);
    fs::remove_file(repository.root().join("gone.txt")).unwrap();
    repository.git(&["mv", "old name.txt", "new name.txt"]);
    repository.write("new.txt", "new\n");
    repository.write("ignored.log", "noise\n");
    repository.write("src/\u{fc}mlaut datei.rs", "fn new() {}\n");
    Some((dir, repository))
}

#[test]
fn the_changes_of_the_working_tree_are_the_files_of_the_run() {
    let Some((_dir, repository)) = changed_working_tree() else {
        return;
    };
    let root = repository.root();
    let output = concat(root).changed(in_working_tree()).run().unwrap();
    assert_eq!(
        told(root, &output.report),
        [
            "deleted gone.txt (deleted)",
            "modified modified.txt",
            "renamed new name.txt <- old name.txt",
            "untracked new.txt",
            "modified src/\u{fc}mlaut datei.rs",
            "modified staged.txt",
        ]
    );
    let document = &portable(&output.document);
    for embedded in ["two\n", "new\n", "fn new() {}", "a\nb\nc\nd\ne\n"] {
        assert!(document.contains(embedded), "{embedded:?} in {document}");
    }
    for left_out in ["same\n", "noise", "bye", "ignored.log\n"] {
        assert!(!document.contains(left_out), "{left_out:?} in {document}");
    }
    // The document says what has changed; a file that is gone is named there, and
    // has no block.
    assert!(
        document.contains(
            "# CHANGES\n=====================\n\
             deleted   project/gone.txt\n\
             modified  project/modified.txt\n\
             renamed   project/new name.txt (from project/old name.txt)\n\
             untracked project/new.txt\n\
             modified  project/src/\u{fc}mlaut datei.rs\n\
             modified  project/staged.txt\n\
             =====================\n\n"
        ),
        "{document}"
    );
    assert!(!document.contains("project/gone.txt\n===FILE-START"));
    assert!(!document.contains("# DIFF"));
    let gone = &output.report.files[0];
    assert_eq!(
        (gone.in_document, gone.size, &gone.skipped),
        (false, None, &Some(SkipReason::Deleted))
    );

    // The tree is that of the project, as for every run, unless it is asked to be
    // that of the selection.
    assert!(document.contains("same.txt"));
    let selection = concat(root)
        .changed(in_working_tree())
        .tree_scope(TreeScope::Selection)
        .run()
        .unwrap();
    assert!(!selection.document.contains("same.txt"));
    assert_eq!(selection.report.files, output.report.files);
    let without_tree = concat(root)
        .changed(in_working_tree())
        .tree(false)
        .run()
        .unwrap();
    assert_eq!(without_tree.report.files, output.report.files);

    // A run that is not asked for the changes says nothing about them.
    let everything = concat(root).run().unwrap();
    assert!(everything
        .report
        .files
        .iter()
        .all(|file| file.change.is_none()));
    assert!(!everything.document.contains("# CHANGES"));
}

#[test]
fn a_plan_expects_the_changes_its_run_reports() {
    let Some((_dir, repository)) = changed_working_tree() else {
        return;
    };
    let root = repository.root();
    for &format in Format::ALL {
        for diff in [false, true] {
            let plan = concat(root)
                .changed(in_working_tree().with_diff(diff))
                .format(format)
                .tree_scope(TreeScope::Selection)
                .plan()
                .unwrap();
            let expected = plan.expected_files().unwrap();
            let estimate = plan.estimated_size();
            assert_eq!(plan.changes().unwrap().len(), 6);
            let left_out: Vec<String> = plan
                .left_out()
                .iter()
                .map(|file| from_root(root, &file.path))
                .collect();
            assert_eq!(left_out, ["gone.txt"]);

            let output = plan.run().unwrap();
            assert_eq!(output.report.files, expected);
            assert_eq!(
                output.document.contains("# DIFF")
                    || output.document.contains("iff>")
                    || output.document.contains("## Diff"),
                diff
            );
            // On the high side by what the estimate allows for the path of a file.
            // The diff is not fetched for a plan, and not in its estimate.
            assert!(
                diff || estimate >= output.report.bytes,
                "{format}, diff {diff}: {estimate} for {}",
                output.report.bytes
            );
        }
    }
}

#[test]
fn the_ignore_rules_and_the_filters_decide_about_changed_files_as_about_all() {
    let Some((_dir, repository)) = changed_working_tree() else {
        return;
    };
    let root = repository.root();
    repository.write("logo.png", [0x89, b'P', b'N', b'G', 0, 1, 2]);
    repository.write("large.txt", "x".repeat(4096));
    let changed = |concat: Concat<'static>| {
        let report = concat.changed(in_working_tree()).run().unwrap().report;
        told(root, &report)
    };

    // A file git ignores has not changed; without the ignore files it is a file
    // like any other, and git has not been told about it.
    assert!(
        changed(concat(root).ignore_files(false)).contains(&"untracked ignored.log".to_string())
    );
    // Binary files and files beyond the limit are reported, as ever.
    assert_eq!(
        changed(concat(root).max_file_size(1024)),
        [
            "deleted gone.txt (deleted)",
            "untracked large.txt (too_large)",
            "untracked logo.png (binary)",
            "modified modified.txt",
            "renamed new name.txt <- old name.txt",
            "untracked new.txt",
            "modified src/\u{fc}mlaut datei.rs",
            "modified staged.txt",
        ]
    );
    // The other filters narrow the changes down, the deleted ones included.
    assert_eq!(
        changed(concat(root).extension("rs")),
        ["modified src/\u{fc}mlaut datei.rs"]
    );
    assert_eq!(
        changed(concat(root).name_contains("gone")),
        ["deleted gone.txt (deleted)"]
    );
    assert_eq!(
        changed(concat(root).include(["src/", "gone.txt"])),
        [
            "deleted gone.txt (deleted)",
            "modified src/\u{fc}mlaut datei.rs"
        ]
    );
    assert_eq!(
        changed(concat(root).ignore(["*.txt", "*.png"])),
        ["modified src/\u{fc}mlaut datei.rs"]
    );
    // A file that is gone has no content to search.
    assert_eq!(
        changed(concat(root).content_contains("two")),
        ["modified modified.txt", "modified staged.txt"]
    );
    // Named files are those that are named and have changed.
    assert_eq!(
        changed(concat(root).only_files(["modified.txt", "same.txt", "gone.txt", "src"])),
        [
            "deleted gone.txt (deleted)",
            "modified modified.txt",
            "modified src/\u{fc}mlaut datei.rs",
        ]
    );
    assert_eq!(
        changed(
            concat(root)
                .only_files(["modified.txt", "same.txt"])
                .tree(false)
        ),
        ["modified modified.txt"]
    );
}

#[test]
fn a_file_that_was_moved_without_a_word_to_git_is_gone_and_new() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("before.txt", "content\n");
    repository.commit_all("first");
    fs::rename(root.join("before.txt"), root.join("after.txt")).unwrap();
    let report = concat(root)
        .changed(in_working_tree())
        .run()
        .unwrap()
        .report;
    assert_eq!(
        told(root, &report),
        ["untracked after.txt", "deleted before.txt (deleted)"]
    );

    // A file git was told to forget and that is still there is a file.
    repository.write("kept.txt", "kept\n");
    repository.commit_all("second");
    repository.git(&["rm", "--quiet", "--cached", "kept.txt"]);
    let report = concat(root)
        .changed(in_working_tree())
        .run()
        .unwrap()
        .report;
    assert!(told(root, &report).contains(&"untracked kept.txt".to_string()));
}

#[test]
fn nothing_has_changed_in_a_clean_working_tree() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "a\n");
    repository.commit_all("first");
    let output = concat(root)
        .changed(in_working_tree().with_diff(true))
        .tree(false)
        .run()
        .unwrap();
    assert_eq!(output.report.files, []);
    assert_eq!(
        output.document,
        "# CHANGES\n=====================\n(none)\n=====================\n\n"
    );
}

/// A history with a tag, and a branch whose base has moved on:
///
/// ```text
/// first (v1) - second - on main      main
///                    \
///                     on feature     feature, checked out, with a new file
/// ```
fn branched() -> Option<(TempDir, Repository)> {
    let (dir, repository) = repository()?;
    repository.write("base.txt", "one\n");
    repository.write("other.txt", "one\n");
    repository.commit_all("first");
    repository.git(&["tag", "v1"]);
    repository.write("base.txt", "two\n");
    repository.commit_all("second");
    repository.git(&["checkout", "--quiet", "-b", "feature"]);
    repository.write("feature.txt", "feature\n");
    repository.commit_all("on feature");
    repository.git(&["checkout", "--quiet", "main"]);
    repository.write("other.txt", "two\n");
    repository.commit_all("on main");
    repository.git(&["checkout", "--quiet", "feature"]);
    repository.write("wip.txt", "wip\n");
    Some((dir, repository))
}

#[test]
fn the_changes_since_a_revision_are_those_of_the_work_since_it() {
    let Some((_dir, repository)) = branched() else {
        return;
    };
    let root = repository.root();
    let since = |revision: &str| {
        let report = concat(root)
            .changed(in_working_tree().since(revision))
            .run()
            .unwrap()
            .report;
        told(root, &report)
    };
    // A tag the work is based on: what was committed since, and the working tree.
    assert_eq!(
        since("v1"),
        [
            "modified base.txt",
            "added feature.txt",
            "untracked wip.txt"
        ]
    );
    // A branch that has moved on: what the work has changed since it left the
    // branch, not what has happened on the branch meanwhile (`other.txt`).
    assert_eq!(since("main"), ["added feature.txt", "untracked wip.txt"]);
    assert_eq!(since("HEAD"), ["untracked wip.txt"]);
    assert_eq!(since("HEAD~1"), ["added feature.txt", "untracked wip.txt"]);
    let first = repository.git(&["rev-parse", "v1"]);
    assert_eq!(since(first.trim()), since("v1"));

    // The diff is told from the same point.
    let output = concat(root)
        .changed(in_working_tree().since("main").with_diff(true))
        .run()
        .unwrap();
    assert!(output.document.contains("+feature\n"));
    assert!(!output.document.contains("other.txt b/other.txt"));
}

#[test]
fn what_names_no_commit_is_refused_and_never_an_option_of_git() {
    let Some((_dir, repository)) = branched() else {
        return;
    };
    let root = repository.root();
    for revision in [
        "nope",
        "",
        "-x",
        "--output=written-by-git.txt",
        "--upload-pack=touch written-by-git.txt",
        "v1 main",
        "v1..main",
    ] {
        let error = concat(root)
            .changed(in_working_tree().since(revision).with_diff(true))
            .run()
            .unwrap_err();
        assert_eq!(
            error,
            CoreError::InvalidRevision {
                revision: revision.to_string()
            },
            "{revision:?}"
        );
    }
    assert!(!root.join("written-by-git.txt").exists());
    // A branch of that name is one git itself would not make; if there were one,
    // it would still not be read as an option.
    let listed = repository.git(&["status", "--porcelain"]);
    assert_eq!(listed.trim(), "?? wip.txt");
}

#[test]
fn a_directory_of_a_repository_has_the_changes_below_it() {
    let Some((dir, repository)) = repository() else {
        return;
    };
    repository.write("top.txt", "one\n");
    repository.write("sub/a.txt", "one\n");
    repository.write("sub/deep/b c.txt", "one\n");
    repository.write("sub/gone.txt", "one\n");
    repository.write("elsewhere/moved.txt", "1\n2\n3\n4\n5\n");
    repository.commit_all("first");
    repository.write("top.txt", "two\n");
    repository.write("sub/a.txt", "two\n");
    repository.write("sub/deep/b c.txt", "two\n");
    repository.write("sub/new.txt", "new\n");
    fs::remove_file(repository.root().join("sub/gone.txt")).unwrap();
    repository.git(&["mv", "elsewhere/moved.txt", "sub/moved.txt"]);

    let root = repository.root().join("sub");
    let output = concat(&root)
        .changed(in_working_tree().with_diff(true))
        .run()
        .unwrap();
    // What came from outside the directory is new in it.
    assert_eq!(
        told(&root, &output.report),
        [
            "modified a.txt",
            "modified deep/b c.txt",
            "deleted gone.txt (deleted)",
            "added moved.txt",
            "untracked new.txt",
        ]
    );
    let document = &portable(&output.document);
    assert!(
        document.contains("modified  sub/deep/b c.txt\n"),
        "{document}"
    );
    // The diff names the files from the directory, and holds nothing from above.
    assert!(
        document.contains("diff --git a/a.txt b/a.txt\n"),
        "{document}"
    );
    assert!(document.contains("diff --git a/deep/b c.txt b/deep/b c.txt\n"));
    assert!(!document.contains("top.txt"));
    assert_eq!(output.report.root, root);

    // A directory that is no part of a repository has no changes to tell.
    let outside = dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("a.txt"), "a\n").unwrap();
    // (Unless the temporary directory of this machine lies in one.)
    if let Err(error) = concat(&outside).changed(in_working_tree()).run() {
        assert_eq!(
            error,
            CoreError::Git {
                path: outside.clone(),
                message: format!("Not in a git repository: {}", outside.display()),
            }
        );
    }
}

/// The files of a document an XML parser reads: the children of the root, by name.
fn xml_children(document: &str, name: &str) -> Vec<(Vec<(String, String)>, String)> {
    let parsed = roxmltree::Document::parse(document)
        .unwrap_or_else(|error| panic!("not well-formed ({error}):\n{document}"));
    parsed
        .root_element()
        .children()
        .filter(|node| node.has_tag_name(name))
        .map(|node| {
            let attributes = node
                .attributes()
                .map(|attribute| (attribute.name().to_string(), attribute.value().to_string()))
                .collect();
            let text = node.children().filter_map(|child| child.text()).collect();
            (attributes, text)
        })
        .collect()
}

#[test]
fn the_diff_is_part_of_the_document_in_every_format() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    // Content that would end a section of XML, a fence of Markdown, and a line
    // end of another platform.
    repository.write("a & b.txt", "one ]]> </diff>\n");
    repository.write("fenced.md", "```\ncode\n```\n");
    repository.write("crlf.txt", "one\r\ntwo\r\n");
    repository.write("gone.txt", "bye\n");
    repository.commit_all("first");
    repository.write("a & b.txt", "two ]]> </diff>\n");
    repository.write("fenced.md", "````\ncode\n````\n");
    repository.write("crlf.txt", "one\r\n2\r\n");
    fs::remove_file(root.join("gone.txt")).unwrap();
    repository.write("new.txt", "not compared\n");
    let run = |format| {
        concat(root)
            .changed(in_working_tree().with_diff(true))
            .format(format)
            .tree(false)
            .run()
            .unwrap()
    };

    let plain = run(Format::Plain).document;
    let diff = plain
        .split_once("# DIFF\n=====================\n")
        .and_then(|(_, rest)| rest.split_once("=====================\n\n"))
        .map(|(diff, _)| diff.to_string())
        .unwrap_or_else(|| panic!("{plain}"));
    // One part per file git can compare, in the order of the paths, the deleted
    // one among them; a file git does not track has none.
    let parts: Vec<&str> = diff
        .lines()
        .filter(|line| line.starts_with("diff --git "))
        .collect();
    assert_eq!(
        parts,
        [
            "diff --git a/a & b.txt b/a & b.txt",
            "diff --git a/crlf.txt b/crlf.txt",
            "diff --git a/fenced.md b/fenced.md",
            "diff --git a/gone.txt b/gone.txt",
        ]
    );
    for line in [
        "-one ]]> </diff>",
        "+two ]]> </diff>",
        "-two\r",
        "+2\r",
        "-bye",
    ] {
        assert!(
            diff.split('\n').any(|written| written == line),
            "{line:?} in {diff}"
        );
    }
    assert!(!diff.contains("not compared"));
    assert!(plain.contains("not compared\n"));

    // Markdown: a fence no line of the diff closes.
    let markdown = portable(&run(Format::Markdown).document);
    assert!(
        markdown.contains("## Changes\n\n- modified: `project/a & b.txt`\n"),
        "{markdown}"
    );
    assert!(markdown.contains("- deleted: `project/gone.txt`\n"));
    let fenced = format!("## Diff\n\n`````diff\n{diff}`````\n\n");
    assert!(markdown.contains(&fenced), "{markdown}");

    // XML: what a parser reads is the diff as it was.
    let xml = run(Format::Xml).document;
    let changes = roxmltree::Document::parse(&xml).unwrap();
    let listed: Vec<(String, String)> = changes
        .descendants()
        .filter(|node| node.has_tag_name("change"))
        .map(|node| {
            (
                node.attribute("kind").unwrap().to_string(),
                portable(node.attribute("path").unwrap()),
            )
        })
        .collect();
    let listed: Vec<(&str, &str)> = listed
        .iter()
        .map(|(kind, path)| (kind.as_str(), path.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("modified", "project/a & b.txt"),
            ("modified", "project/crlf.txt"),
            ("modified", "project/fenced.md"),
            ("deleted", "project/gone.txt"),
            ("untracked", "project/new.txt"),
        ]
    );
    let diffs = xml_children(&xml, "diff");
    assert_eq!(diffs.len(), 1);
    // (A parser reads every line end as a line feed.)
    assert_eq!(diffs[0].1, diff.replace("\r\n", "\n"));
    assert_eq!(xml_children(&xml, "file").len(), 4);

    // The filters decide which parts the diff has.
    let narrowed = concat(root)
        .changed(in_working_tree().with_diff(true))
        .extension("md")
        .tree(false)
        .run()
        .unwrap()
        .document;
    assert!(narrowed.contains("diff --git a/fenced.md b/fenced.md"));
    assert!(!narrowed.contains("crlf.txt"));
    assert!(!narrowed.contains("gone.txt"));

    // And the limit of the document holds for it.
    let error = concat(root)
        .changed(in_working_tree().with_diff(true))
        .tree(false)
        .max_output_size(200)
        .run()
        .unwrap_err();
    assert_eq!(error, CoreError::OutputTooLarge { limit: 200 });
}

#[test]
fn a_renamed_file_is_embedded_under_its_new_name_with_its_diff() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("docs/old.md", "1\n2\n3\n4\n5\n6\n7\n8\n");
    repository.commit_all("first");
    repository.git(&["mv", "docs/old.md", "docs/new.md"]);
    repository.write("docs/new.md", "1\n2\n3\n4\n5\n6\n7\neight\n");
    let output = concat(root)
        .changed(in_working_tree().with_diff(true))
        .format(Format::Xml)
        .tree(false)
        .run()
        .unwrap();
    assert_eq!(
        told(root, &output.report),
        ["renamed docs/new.md <- docs/old.md"]
    );
    let changes = roxmltree::Document::parse(&output.document).unwrap();
    let change = changes
        .descendants()
        .find(|node| node.has_tag_name("change"))
        .unwrap();
    assert_eq!(change.attribute("kind"), Some("renamed"));
    let shown = |attribute| change.attribute(attribute).map(portable);
    assert_eq!(shown("path").as_deref(), Some("project/docs/new.md"));
    assert_eq!(shown("from").as_deref(), Some("project/docs/old.md"));
    let diff = &xml_children(&output.document, "diff")[0].1;
    assert!(
        diff.contains("rename from docs/old.md\nrename to docs/new.md\n"),
        "{diff}"
    );
    assert!(diff.contains("-8\n+eight\n"));
}

#[test]
fn a_repository_without_a_commit_has_only_new_files() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("told.txt", "told\n");
    repository.git(&["add", "told.txt"]);
    repository.write("not told.txt", "not told\n");
    let output = concat(root)
        .changed(in_working_tree().with_diff(true))
        .run()
        .unwrap();
    assert_eq!(
        told(root, &output.report),
        ["untracked not told.txt", "added told.txt"]
    );
    // There is nothing to tell a revision from.
    let error = concat(root)
        .changed(in_working_tree().since("HEAD"))
        .run()
        .unwrap_err();
    assert!(matches!(error, CoreError::InvalidRevision { .. }));
}

#[test]
fn a_conflict_that_is_not_resolved_is_a_change() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "base\n");
    repository.commit_all("first");
    repository.git(&["checkout", "--quiet", "-b", "theirs"]);
    repository.write("a.txt", "theirs\n");
    repository.commit_all("theirs");
    repository.git(&["checkout", "--quiet", "main"]);
    repository.write("a.txt", "ours\n");
    repository.commit_all("ours");
    // The merge fails, which is the point: the file is left with its conflict.
    let merge = std::process::Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["merge", "--quiet", "theirs"])
        .output()
        .unwrap();
    assert!(!merge.status.success());

    for diff in [false, true] {
        let output = concat(root)
            .changed(in_working_tree().with_diff(diff))
            .tree(false)
            .run()
            .unwrap();
        assert_eq!(told(root, &output.report), ["modified a.txt"], "{diff}");
        assert!(output.document.contains("<<<<<<<"), "{}", output.document);
    }
}

#[test]
fn a_run_that_is_cancelled_asks_no_more() {
    let Some((_dir, repository)) = changed_working_tree() else {
        return;
    };
    let cancel = CancellationToken::new();
    cancel.cancel();
    let error = concat(repository.root())
        .changed(in_working_tree())
        .cancel_with(cancel)
        .run()
        .unwrap_err();
    assert_eq!(error, CoreError::Cancelled);
}

/// The boundary around `directory`.
fn within(directory: &Path) -> Boundary {
    let mut boundary = Boundary::new();
    boundary.add(directory).unwrap();
    boundary
}

#[test]
fn a_run_that_keeps_to_its_project_asks_only_about_a_repository_it_may_read() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    repository.write(".gitignore", "*.log\n");
    repository.write("sub/a.txt", "one\n");
    repository.commit_all("first");
    if too_old_to_keep_to_a_project(repository.root()) {
        return;
    }
    repository.write("sub/a.txt", "two\n");
    repository.write("sub/new.txt", "new\n");
    repository.write("sub/noise.log", "noise\n");
    let (root, sub) = (repository.root(), repository.root().join("sub"));
    let kept = |project: &Path, readable: Option<&Path>| {
        let mut concat = concat(project)
            .keep_to_project(true)
            .changed(in_working_tree().with_diff(true));
        if let Some(readable) = readable {
            concat = concat.parent_ignore_files_within(within(readable));
        }
        concat.run().map(|output| told(project, &output.report))
    };

    // The project is the repository.
    assert_eq!(
        kept(root, None).unwrap(),
        ["modified sub/a.txt", "untracked sub/new.txt"]
    );
    // The repository begins above the project, where the run may read.
    assert_eq!(
        kept(&sub, Some(root)).unwrap(),
        ["modified a.txt", "untracked new.txt"]
    );
    // It begins where the run may not read: there is none, as far as the run can
    // tell, and git is not left to find it.
    for readable in [None, Some(sub.as_path())] {
        let error = kept(&sub, readable).unwrap_err();
        assert!(
            matches!(&error, CoreError::Git { path, message }
                if path == &sub && message.starts_with("Not in a git repository that begins")),
            "{error:?}"
        );
    }

    // A repository that is kept in another place is not followed there.
    let elsewhere = root.parent().unwrap().join("worktree");
    repository.git(&[
        "worktree",
        "add",
        "--quiet",
        elsewhere.to_str().unwrap(),
        "HEAD",
    ]);
    fs::write(elsewhere.join("sub/a.txt"), "three\n").unwrap();
    let error = kept(&elsewhere, None).unwrap_err();
    assert!(
        matches!(&error, CoreError::Git { message, .. } if message.contains("another place")),
        "{error:?}"
    );
    // A run that reads wherever it is led asks git, which knows the place.
    let report = concat(&elsewhere)
        .changed(in_working_tree())
        .run()
        .unwrap()
        .report;
    assert_eq!(told(&elsewhere, &report), ["modified sub/a.txt"]);
}

#[test]
fn the_repository_is_that_of_the_project_whatever_the_environment_names() {
    let Some((_dir, repository)) = changed_working_tree() else {
        return;
    };
    let query = ChangeQuery {
        root: repository.root(),
        ignore_files: true,
        keep_within: KeepWithin::Anywhere,
        cancel: &CancellationToken::new(),
    };
    let git = Git::asked_by(&query).unwrap();
    let command = git.command();
    let environment: Vec<(String, Option<String>)> = command
        .get_envs()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect();
    for removed in NOT_PASSED_ON {
        assert!(
            environment.contains(&(removed.to_string(), None)),
            "{removed}"
        );
    }
    assert!(environment.contains(&("GIT_OPTIONAL_LOCKS".to_string(), Some("0".to_string()))));
    assert_eq!(command.get_current_dir(), Some(repository.root()));
    // Asking changes nothing: the index is as it was, also after the diff.
    let index = repository.root().join(".git/index");
    let before = fs::read(&index).unwrap();
    let answered = changes(&query, &ChangedFiles::in_working_tree().with_diff(true)).unwrap();
    let wanted: HashSet<PathBuf> = answered.set.present().cloned().collect();
    let parts = (answered.diff.unwrap())(&DiffQuery {
        wanted: &wanted,
        limit: u64::MAX,
        cancel: query.cancel,
    })
    .unwrap();
    assert_eq!(parts.len(), 4, "{:?}", parts.keys());
    assert_eq!(fs::read(&index).unwrap(), before);
}

// ---------------------------------------------------------------------------
// What asking git must not do, and what it must not miss
// ---------------------------------------------------------------------------

/// `true` if the git of this machine is older than a run that keeps to its
/// project asks: such a run on the repository at `root` is then refused, in so
/// many words, which is all there is to test of it.
fn too_old_to_keep_to_a_project(root: &Path) -> bool {
    if cfc_test_support::repository::version() >= Some(OLDEST_FOR_A_CONFINED_RUN) {
        return false;
    }
    let error = concat(root)
        .keep_to_project(true)
        .changed(in_working_tree())
        .run()
        .unwrap_err();
    assert!(
        matches!(&error, CoreError::Git { message, .. }
            if message.contains("or newer is needed") && message.contains("this is git ")),
        "{error:?}"
    );
    true
}

/// A run that keeps to the project at `root`, which is its repository.
fn kept(root: &Path) -> Concat<'static> {
    concat(root).keep_to_project(true)
}

/// A program a repository names for git to run, which leaves `marker` (a path
/// from the working tree) behind when it is run.
fn leaves(marker: &str) -> String {
    format!("echo ran > {marker}")
}

/// Sets the time stamp of the file at `path` back, so that it is another than the
/// one the index of its repository knows.
fn touch(path: &Path) {
    let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(earlier).unwrap();
}

/// `git diff` brings the index up to date for a file whose time stamp has changed
/// and whose content has not, writes it, and runs a hook then. Asking does
/// neither, and such a file is no change.
#[test]
fn asking_writes_no_index_and_runs_no_hook() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("touched.txt", "same\n");
    repository.write("touched.png", [0x89, b'P', b'N', b'G', 0, 1, 2]);
    repository.write("changed.txt", "one\n");
    repository.write("changed.png", [0x89, b'P', b'N', b'G', 0, 1, 2]);
    // A binary file whose name is written in quotes where git is handed names on
    // lines. Windows has no file with `"` in its name: the name is plain there.
    let quoted = match cfg!(windows) {
        true => "na\u{fc} me.bin",
        false => "na\u{fc} \"me\".bin",
    };
    repository.write(quoted, [0u8, 1, 2, 3]);
    repository.commit_all("first");
    if too_old_to_keep_to_a_project(repository.root()) {
        return;
    }
    let hooks = root.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    for hook in ["post-index-change", "pre-auto-gc", "post-checkout"] {
        let script = format!("#!/bin/sh\n{}\n", leaves(".git/hook-ran"));
        fs::write(hooks.join(hook), script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(hooks.join(hook), fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    // The same content, at another time.
    repository.write("touched.txt", "same\n");
    touch(&root.join("touched.txt"));
    touch(&root.join("touched.png"));
    touch(&root.join(quoted));
    repository.write("changed.txt", "two\n");
    repository.write("changed.png", [0x89, b'P', b'N', b'G', 0, 3, 4]);

    let index = root.join(".git/index");
    let before = fs::read(&index).unwrap();
    for keep_to_project in [false, true] {
        for diff in [false, true] {
            let output = concat(root)
                .keep_to_project(keep_to_project)
                .binary_markers(true)
                .changed(in_working_tree().with_diff(diff))
                .run()
                .unwrap();
            // Of the binary files, which git does not compare line by line, the
            // one whose content is another, and none that was only touched.
            assert_eq!(
                told(root, &output.report),
                ["modified changed.png (binary)", "modified changed.txt"],
                "kept to the project: {keep_to_project}, diff: {diff}"
            );
            assert!(!output.document.contains("touched.txt b/touched.txt"));
            assert_eq!(fs::read(&index).unwrap(), before, "the index was written");
            assert!(!root.join(".git/hook-ran").exists(), "a hook was run");
        }
    }
}

/// A repository names programs that git runs to compare a file of the working
/// tree with what it has recorded. A run that keeps to its project runs none.
#[test]
fn a_run_that_keeps_to_its_project_runs_no_filter_of_the_repository() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "one\n");
    repository.write("b.md", "one\n");
    repository.commit_all("first");
    if too_old_to_keep_to_a_project(repository.root()) {
        return;
    }
    repository.write(".gitattributes", "*.txt filter=mark\n*.md filter=other\n");
    let clean = format!("sh -c '{}; cat'", leaves(".git/clean-ran"));
    let process = format!("sh -c '{}'", leaves(".git/process-ran"));
    repository.git(&["config", "filter.mark.clean", &clean]);
    repository.git(&["config", "filter.mark.required", "true"]);
    repository.git(&["config", "filter.other.process", &process]);
    repository.git(&["config", "filter.other.required", "true"]);
    repository.write("a.txt", "two\n");
    repository.write("b.md", "two\n");

    for diff in [false, true] {
        let output = kept(root)
            .changed(in_working_tree().with_diff(diff))
            .tree(false)
            .run()
            .unwrap();
        assert_eq!(
            told(root, &output.report),
            [
                "untracked .gitattributes",
                "modified a.txt",
                "modified b.md"
            ]
        );
        assert_eq!(output.document.contains("-one\n+two\n"), diff);
        for marker in [".git/clean-ran", ".git/process-ran"] {
            assert!(!root.join(marker).exists(), "{marker}: a filter was run");
        }
    }
}

/// A repository can name another directory as its working tree. For a run that
/// keeps to its project the working tree is the directory of the repository.
#[test]
fn a_run_that_keeps_to_its_project_compares_the_project_whatever_the_repository_names() {
    let Some((dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "one\n");
    repository.write("sub/b.txt", "one\n");
    repository.commit_all("first");
    if too_old_to_keep_to_a_project(repository.root()) {
        return;
    }
    repository.write("a.txt", "two\n");
    repository.write("sub/b.txt", "two\n");
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir_all(elsewhere.join("sub")).unwrap();
    fs::write(elsewhere.join("a.txt"), "not of this project\n").unwrap();
    fs::write(elsewhere.join("secret.txt"), "not of this project\n").unwrap();
    repository.git(&["config", "core.worktree", elsewhere.to_str().unwrap()]);

    let output = kept(root)
        .changed(in_working_tree().with_diff(true))
        .run()
        .unwrap();
    assert_eq!(
        told(root, &output.report),
        ["modified a.txt", "modified sub/b.txt"]
    );
    assert!(output.document.contains("-one\n+two\n"));
    assert!(!output.document.contains("not of this project"));
    assert!(!output.document.contains("secret.txt"));
    // And from a directory of it.
    let sub = root.join("sub");
    let output = kept(&sub)
        .parent_ignore_files_within(within(root))
        .changed(in_working_tree().with_diff(true))
        .run()
        .unwrap();
    assert_eq!(told(&sub, &output.report), ["modified b.txt"]);
    assert!(output.document.contains("diff --git a/b.txt b/b.txt\n"));
}

/// A repository can say that what it lacks is to be fetched, and name a program
/// as the place to fetch it from. Nothing is fetched, by any run.
#[cfg(unix)]
#[test]
fn nothing_is_fetched_and_no_transport_is_run() {
    let Some((dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "one\n");
    repository.commit_all("first");
    if too_old_to_keep_to_a_project(repository.root()) {
        return;
    }
    let blob = repository.git(&["rev-parse", "HEAD:a.txt"]);
    let blob = blob.trim();
    let marker = dir.path().join("fetch-ran");
    // (In the address of such a transport a space of the command is written `% `.)
    let transport = format!("ext::sh -c echo% ran% >% {}", marker.display());
    repository.git(&["config", "core.repositoryformatversion", "1"]);
    repository.git(&["config", "extensions.partialClone", "origin"]);
    repository.git(&["config", "remote.origin.url", &transport]);
    repository.git(&["config", "remote.origin.promisor", "true"]);
    repository.git(&["config", "remote.origin.partialclonefilter", "blob:none"]);
    repository.git(&["config", "protocol.ext.allow", "always"]);
    // The object the file is to be compared with is gone: git would fetch it.
    fs::remove_file(root.join(".git/objects").join(&blob[..2]).join(&blob[2..])).unwrap();
    repository.write("a.txt", "two\n");

    for keep_to_project in [false, true] {
        for diff in [false, true] {
            // Whatever git makes of the missing object: it does not go and get it.
            let _ = concat(root)
                .keep_to_project(keep_to_project)
                .changed(in_working_tree().with_diff(diff))
                .run();
            assert!(!marker.exists(), "a transport was run");
        }
    }
}

/// A file that became a link has two parts in a diff, one that takes the file
/// away and one that adds the link: both are its diff.
#[cfg(unix)]
#[test]
fn a_file_whose_type_has_changed_has_both_parts_of_its_diff() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "a file\n");
    repository.write("b.txt", "another\n");
    repository.write("z.txt", "one\n");
    repository.commit_all("first");
    fs::remove_file(root.join("a.txt")).unwrap();
    std::os::unix::fs::symlink("b.txt", root.join("a.txt")).unwrap();
    repository.write("z.txt", "two\n");

    let output = concat(root)
        .changed(in_working_tree().with_diff(true))
        .tree(false)
        .run()
        .unwrap();
    assert_eq!(
        told(root, &output.report),
        ["modified a.txt", "modified z.txt"]
    );
    let document = &output.document;
    let part = "diff --git a/a.txt b/a.txt\n";
    assert_eq!(document.matches(part).count(), 2, "{document}");
    assert!(document.contains("deleted file mode 100644"), "{document}");
    assert!(document.contains("new file mode 120000"), "{document}");
    assert!(document.contains("-a file\n") && document.contains("+b.txt\n"));
    // And the part of the file after it is that file's.
    assert!(document.contains("diff --git a/z.txt b/z.txt\n"));
    assert!(document.contains("-one\n+two\n"));
}

/// A name with what a line of a diff cannot hold is written in quotes there: the
/// part is still that of the file.
#[cfg(unix)]
#[test]
fn the_part_of_a_file_is_found_whatever_its_name_holds() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    let name = "ta\tb \"q\" \\ \u{fc}.txt";
    repository.write(name, "one\n");
    repository.write("plain.txt", "1\n2\n3\n4\n5\n6\n7\n8\n");
    repository.commit_all("first");
    repository.write(name, "two\n");
    repository.git(&["mv", "plain.txt", "li\nne.txt"]);
    repository.write("li\nne.txt", "1\n2\n3\n4\n5\n6\n7\n8\nmore\n");

    let output = concat(root)
        .changed(in_working_tree().with_diff(true))
        .format(Format::Xml)
        .tree(false)
        .run()
        .unwrap();
    assert_eq!(output.report.files.len(), 2);
    let diff = &xml_children(&output.document, "diff")[0].1;
    assert!(diff.contains("-one\n+two\n"), "{diff}");
    assert!(diff.contains("rename from plain.txt\n"), "{diff}");
    assert!(diff.contains("+more\n"), "{diff}");
}

/// Git records the name of a file as it was written when it was added, and on
/// some systems in a form of its own (macOS: characters composed), while the disk
/// has the name as it was created. The file is one, and its change is not lost.
#[test]
fn a_file_git_spells_otherwise_than_the_disk_is_the_file_on_disk() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    // "ü" as a "u" and the combining dots: what an older Mac wrote.
    let decomposed = "u\u{308}ber uns.txt";
    repository.write(decomposed, "one\n");
    repository.write("other.txt", "one\n");
    repository.commit_all("first");
    repository.write(decomposed, "two\n");

    for tree in [true, false] {
        let output = concat(root)
            .changed(in_working_tree().with_diff(true))
            .tree(tree)
            .run()
            .unwrap();
        let files = &output.report.files;
        assert_eq!(files.len(), 1, "{:?}", told(root, &output.report));
        assert_eq!(
            files[0].change.as_ref().map(|change| change.kind),
            Some(ChangeKind::Modified)
        );
        assert!(files[0].in_document && files[0].path.exists());
        // Under the name the disk has for it.
        let on_disk: Vec<PathBuf> = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert!(on_disk.contains(&files[0].path), "{:?}", files[0].path);
        assert!(
            output.document.contains("-one\n+two\n"),
            "{}",
            output.document
        );
    }
}

#[test]
fn the_diff_follows_the_selection_and_says_what_it_leaves_out() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("large.txt", "x".repeat(4096) + "\n");
    repository.write("logo.png", [0x89, b'P', b'N', b'G', 0, 1, 2]);
    repository.write("small.txt", "one\n");
    repository.write("other.md", "one\n");
    repository.commit_all("first");
    repository.write("large.txt", "y".repeat(4096) + "\n");
    repository.write("logo.png", [0x89, b'P', b'N', b'G', 0, 3, 4]);
    repository.write("small.txt", "two\n");
    repository.write("other.md", "two\n");

    let output = concat(root)
        .changed(in_working_tree().with_diff(true))
        .max_file_size(1024)
        .extension("txt")
        .extension("png")
        .tree(false)
        .run()
        .unwrap();
    assert_eq!(
        told(root, &output.report),
        [
            "modified large.txt (too_large)",
            "modified logo.png (binary)",
            "modified small.txt"
        ]
    );
    let document = portable(&output.document);
    let diff = document
        .split_once("# DIFF\n=====================\n")
        .and_then(|(_, rest)| rest.split_once("=====================\n\n"))
        .map(|(diff, _)| diff)
        .unwrap_or_else(|| panic!("{document}"));
    let lines: Vec<&str> = diff
        .lines()
        .filter(|line| line.starts_with("diff --git ") || line.starts_with("# no diff"))
        .collect();
    assert_eq!(
        lines,
        [
            "# no diff for project/large.txt: left out (too_large)",
            "# no diff for project/logo.png: left out (binary)",
            "diff --git a/small.txt b/small.txt",
        ]
    );
    // Nothing of what was left out, by its size or by a filter.
    assert!(!diff.contains("yyyy") && !diff.contains("other.md"));
}

#[test]
fn a_diff_beyond_the_limit_of_the_document_is_not_read_to_its_end() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    let lines = |word: &str| format!("{word} line\n").repeat(200_000);
    repository.write("large.txt", lines("one"));
    repository.write("small.txt", "one\n");
    repository.commit_all("first");
    repository.write("large.txt", lines("two"));
    repository.write("small.txt", "two\n");
    let changed = || concat(root).tree(false).max_output_size(64 * 1024);

    let error = changed()
        .changed(in_working_tree().with_diff(true))
        .max_file_size(u64::MAX)
        .run()
        .unwrap_err();
    assert_eq!(error, CoreError::OutputTooLarge { limit: 64 * 1024 });
    // What the diff is not wanted of does not count: the part of a file that is
    // left out is passed over.
    let output = changed()
        .changed(in_working_tree().with_diff(true))
        .extension("txt")
        .max_file_size(1024)
        .run()
        .unwrap();
    assert!(output.document.contains("-one\n+two\n"));
    assert!(output.document.contains("large.txt: left out (too_large)"));
    // A plan fetches no diff at all.
    let plan = changed()
        .changed(in_working_tree().with_diff(true))
        .plan()
        .unwrap();
    assert_eq!(plan.files().len(), 2);
    assert!(plan.estimated_size() < 10 * 1024 * 1024);
}

/// A repository inside the project is not entered, and one that git records as a
/// submodule is not among the changes when it has moved on.
#[test]
fn a_submodule_that_has_changed_is_not_among_the_changes() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "one\n");
    let Some(library) = Repository::init(&root.join("library")) else {
        return;
    };
    library.write("lib.txt", "one\n");
    library.commit_all("first of the library");
    // Recorded as git records a repository inside another: by its commit.
    repository.commit_all("first");
    if too_old_to_keep_to_a_project(repository.root()) {
        return;
    }
    library.write("lib.txt", "two\n");
    library.commit_all("second of the library");
    library.write("not committed.txt", "new\n");
    repository.write("a.txt", "two\n");

    for keep_to_project in [false, true] {
        let output = concat(root)
            .keep_to_project(keep_to_project)
            .changed(in_working_tree().with_diff(true))
            .tree(false)
            .run()
            .unwrap();
        assert_eq!(told(root, &output.report), ["modified a.txt"]);
        assert!(!output.document.contains("lib.txt"));
    }
}

#[test]
fn a_revision_without_a_common_history_is_none_the_changes_can_be_told_from() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "one\n");
    repository.commit_all("first");
    repository.git(&["checkout", "--quiet", "--orphan", "unrelated"]);
    repository.write("a.txt", "two\n");
    repository.commit_all("of another history");

    for diff in [false, true] {
        let error = concat(root)
            .changed(in_working_tree().since("main").with_diff(diff))
            .run()
            .unwrap_err();
        assert_eq!(
            error,
            CoreError::InvalidRevision {
                revision: "main".to_string()
            }
        );
    }
    assert_eq!(
        error_text(&CoreError::InvalidRevision {
            revision: "main".to_string()
        }),
        "Not a revision the changes can be told from: `main` (it names no commit of the \
         repository, or one without a common history)"
    );
}

fn error_text(error: &CoreError) -> String {
    error.to_string()
}

/// What git is asked with, for a run that reads wherever it is led and for one
/// that keeps to its project.
#[test]
fn git_is_told_what_it_must_not_do() {
    let Some((_dir, repository)) = changed_working_tree() else {
        return;
    };
    if too_old_to_keep_to_a_project(repository.root()) {
        return;
    }
    let cancel = CancellationToken::new();
    let arguments = |keep_within| {
        let git = Git::asked_by(&ChangeQuery {
            root: repository.root(),
            ignore_files: true,
            keep_within,
            cancel: &cancel,
        })
        .unwrap();
        let command = git.command();
        let arguments: Vec<String> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        let environment: Vec<String> = command
            .get_envs()
            .filter_map(|(name, value)| Some(format!("{}={}", name.to_str()?, value?.to_str()?)))
            .collect();
        (arguments, environment)
    };
    let (anywhere, environment) = arguments(KeepWithin::Anywhere);
    // Hooks are looked for below a file, where there is nothing on any platform.
    let hooks = anywhere
        .iter()
        .find_map(|argument| argument.strip_prefix("core.hooksPath="))
        .unwrap();
    assert!(Path::new(hooks).is_file(), "{hooks}");
    for setting in [
        "diff.autoRefreshIndex=false",
        "core.fsmonitor=",
        "protocol.allow=never",
        "protocol.ext.allow=never",
        "protocol.fd.allow=never",
        "protocol.ftp.allow=never",
        "protocol.ftps.allow=never",
        "protocol.file.allow=never",
        "protocol.https.allow=never",
        "protocol.ssh.allow=never",
    ] {
        assert!(
            anywhere.iter().any(|argument| argument == setting),
            "{setting}"
        );
    }
    assert!(environment.contains(&"GIT_NO_LAZY_FETCH=1".to_string()));
    assert!(!environment
        .iter()
        .any(|set| set.starts_with("GIT_WORK_TREE=")));

    let (kept, environment) = arguments(KeepWithin::Project);
    assert!(kept
        .iter()
        .any(|argument| argument == "core.excludesFile=/dev/null"));
    for name in [
        "GIT_WORK_TREE",
        "GIT_CEILING_DIRECTORIES",
        "GIT_CONFIG_GLOBAL",
    ] {
        let set = format!("{name}=");
        assert!(
            environment.iter().any(|entry| entry.starts_with(&set)),
            "{name}"
        );
    }
}

/// Git runs a hook where it writes the index. No command of this file writes it;
/// should one ever do, it still runs no hook: shown with a command that does
/// write the index, on every platform.
#[test]
fn git_finds_no_hook_of_the_repository() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "same\n");
    repository.commit_all("first");
    if too_old_to_keep_to_a_project(repository.root()) {
        return;
    }
    let hooks = root.join(".git/hooks");
    fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-index-change");
    fs::write(&hook, format!("#!/bin/sh\n{}\n", leaves(".git/hook-ran"))).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let index = root.join(".git/index");
    let cancel = CancellationToken::new();
    let record = words(&["add", "--", "a.txt"]);
    for (keep_within, content) in [
        (KeepWithin::Anywhere, "another\n"),
        (KeepWithin::Project, "and another\n"),
    ] {
        let git = Git::asked_by(&ChangeQuery {
            root,
            ignore_files: true,
            keep_within,
            cancel: &cancel,
        })
        .unwrap();
        repository.write("a.txt", content);
        let before = fs::read(&index).unwrap();
        git.read(&record, &cancel).unwrap();
        assert_ne!(
            fs::read(&index).unwrap(),
            before,
            "the index was to be written"
        );
        assert!(!root.join(".git/hook-ran").exists(), "a hook was run");
    }
    // The hook is one git runs, left to itself.
    repository.write("a.txt", "one more\n");
    repository.git(&["add", "--", "a.txt"]);
    assert!(root.join(".git/hook-ran").exists(), "the hook is none");
}

/// What a document says about the changes in lines of its own is on those lines,
/// whatever a name holds; in the diff a name is written as git writes it.
#[cfg(unix)]
#[test]
fn a_name_with_a_line_end_is_one_line_of_the_list_and_of_what_the_diff_leaves_out() {
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("new\nline.txt", "one\n");
    repository.write("large\nfile.txt", "x".repeat(4096) + "\n");
    repository.write("old\u{1b}[2J.txt", "1\n2\n3\n4\n5\n6\n7\n8\n");
    repository.commit_all("first");
    repository.write("new\nline.txt", "two\n");
    repository.write("large\nfile.txt", "y".repeat(4096) + "\n");
    repository.git(&["mv", "old\u{1b}[2J.txt", "moved\there.txt"]);

    let output = concat(root)
        .changed(in_working_tree().with_diff(true))
        .max_file_size(1024)
        .tree(false)
        .run()
        .unwrap();
    let document = &output.document;
    assert!(
        document.contains(
            "# CHANGES\n=====================\n\
             modified  project/large\\nfile.txt\n\
             renamed   project/moved\\there.txt (from project/old\\u{1b}[2J.txt)\n\
             modified  project/new\\nline.txt\n\
             =====================\n\n"
        ),
        "{document}"
    );
    assert!(
        document.contains("# no diff for project/large\\nfile.txt: left out (too_large)\n"),
        "{document}"
    );
    // The diff is git's, with the quoting of git.
    assert!(
        document.contains("diff --git \"a/new\\nline.txt\" \"b/new\\nline.txt\"\n"),
        "{document}"
    );
    assert!(document.contains("-one\n+two\n"));
    assert!(!document.contains('\u{1b}'));
    // The report names the files as they are.
    assert!(output
        .report
        .files
        .iter()
        .any(|file| file.path == root.join("new\nline.txt")));
}

/// A repository can name a program that watches its files, which git asks before
/// it looks at them. None is asked, by any run.
#[cfg(unix)]
#[test]
fn no_program_that_watches_the_files_is_run() {
    use std::os::unix::fs::PermissionsExt;
    let Some((dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "one\n");
    repository.commit_all("first");
    if too_old_to_keep_to_a_project(root) {
        return;
    }
    repository.write("a.txt", "two\n");
    let marker = dir.path().join("monitor-ran");
    let monitor = dir.path().join("monitor");
    fs::write(
        &monitor,
        format!("#!/bin/sh\necho ran > {}\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&monitor, fs::Permissions::from_mode(0o755)).unwrap();
    repository.git(&["config", "core.fsmonitor", monitor.to_str().unwrap()]);
    let _ = fs::remove_file(&marker);
    for keep_to_project in [false, true] {
        let output = concat(root)
            .keep_to_project(keep_to_project)
            .changed(in_working_tree().with_diff(true))
            .run()
            .unwrap();
        assert_eq!(told(root, &output.report), ["modified a.txt"]);
        assert!(!marker.exists(), "the program was run");
    }
}

#[test]
fn the_names_of_the_records_are_read_without_the_counts() {
    let output = b":100644 100644 1111111 0000000 M\0sub/a b.txt\0\
        :100644 000000 1111111 0000000 D\0gone.txt\0\
        :100644 100644 1111111 1111111 R100\0old name.txt\0new\nname.txt\0\
        :100644 100644 1111111 0000000 M\0:(top)odd.txt\0";
    let names: Vec<&[u8]> = recorded_names(output).collect();
    assert_eq!(
        names,
        [
            &b"sub/a b.txt"[..],
            b"gone.txt",
            b"new\nname.txt",
            b":(top)odd.txt"
        ]
    );
    assert_eq!(recorded_names(b"").count(), 0);
}

/// Git gives up on a comparison where something that is no file lies in the
/// place of a file it tracks. A run that keeps to its project does not fail for
/// what a project holds: the entry has changed, it is left out of what git
/// compares, and the scan says what it is. A run that reads wherever it is led
/// would open it, and is told by git instead.
#[cfg(unix)]
#[test]
fn a_special_file_in_the_place_of_a_tracked_one_is_left_to_the_scan() {
    use std::os::unix::ffi::OsStrExt;
    let Some((_dir, repository)) = repository() else {
        return;
    };
    let root = repository.root();
    repository.write("a.txt", "one\n");
    repository.write("sub/:(top)odd name.txt", "one\n");
    repository.write("b.txt", "one\n");
    repository.commit_all("first");
    if too_old_to_keep_to_a_project(root) {
        return;
    }
    for name in ["a.txt", "sub/:(top)odd name.txt"] {
        let path = root.join(name);
        fs::remove_file(&path).unwrap();
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o644) }, 0);
    }
    repository.write("b.txt", "two\n");

    for diff in [false, true] {
        let output = kept(root)
            .changed(in_working_tree().with_diff(diff))
            .run()
            .unwrap();
        assert_eq!(
            told(root, &output.report),
            [
                "modified a.txt (special_file)",
                "modified b.txt",
                "modified sub/:(top)odd name.txt (special_file)"
            ]
        );
        assert_eq!(output.document.contains("-one\n+two\n"), diff);
        assert_eq!(
            output
                .document
                .contains("# no diff for project/a.txt: left out (special_file)"),
            diff
        );
    }
    // From a directory of the repository, and since a revision.
    let mut repository_of_the_project = Boundary::new();
    repository_of_the_project.add(root).unwrap();
    let output = kept(&root.join("sub"))
        .parent_ignore_files_within(repository_of_the_project)
        .changed(in_working_tree().since("HEAD").with_diff(true))
        .run()
        .unwrap();
    assert_eq!(
        told(&root.join("sub"), &output.report),
        ["modified :(top)odd name.txt (special_file)"]
    );

    let error = concat(root).changed(in_working_tree()).run().unwrap_err();
    assert!(
        matches!(&error, CoreError::Git { message, .. } if message.contains(NO_FILE_TYPE)),
        "{error:?}"
    );
}
