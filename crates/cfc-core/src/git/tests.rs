//! What git writes is read without git; what a run makes of the changes is tested
//! against repositories that are made for the test (`cfc_test_support::repository`,
//! which skips a test where there is no git, unless the machine is CI).

use super::*;
use crate::{Concat, Format, Header, Report, SkipReason, TreeScope};
use cfc_test_support::repository::Repository;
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
        diff: None,
    }
}

#[test]
fn the_records_of_a_listing_are_read_with_their_names_as_they_are() {
    let output = b":100644 100644 1111111 2222222 M\0sub/a b.txt\0\
        :100644 000000 1111111 0000000 D\0gone.txt\0\
        :100644 100644 1111111 1111111 R100\0old name.txt\0new\nname.txt\0\
        :000000 100644 0000000 3333333 A\0:colon.txt\0";
    let (files, rest) = parse_raw(output).unwrap();
    assert_eq!(
        files,
        [
            tracked(b'M', "sub/a b.txt", None),
            tracked(b'D', "gone.txt", None),
            tracked(b'R', "new\nname.txt", Some("old name.txt")),
            tracked(b'A', ":colon.txt", None),
        ]
    );
    assert_eq!(rest, b"");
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

    assert_eq!(parse_raw(b"").unwrap(), (Vec::new(), &b""[..]));
    // A listing that was cut off is none.
    assert!(parse_raw(b":100644 100644 1 2 M\0a.txt").is_err());
    assert!(parse_raw(b":100644 100644 1 2 R90\0a.txt\0").is_err());
}

#[test]
fn the_parts_of_a_diff_belong_to_the_records_in_their_order() {
    let output = b":100644 100644 1 2 M\0a.txt\0:100644 000000 1 0 D\0b.txt\0\0\
        diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+diff --git x\n\
        diff --git a/b.txt b/b.txt\ndeleted file mode 100644\n@@ -1 +0,0 @@\n-two\n";
    let files = parse_tracked(output, true).unwrap();
    assert_eq!(files.len(), 2);
    // A line of content that looks like the first line of a part begins with a
    // sign, and so is none.
    assert_eq!(
        files[0].diff.as_deref(),
        Some("diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+diff --git x\n")
    );
    assert!(files[1]
        .diff
        .as_deref()
        .unwrap()
        .starts_with("diff --git a/b.txt b/b.txt\ndeleted file"));

    // Without a diff the records are all there is.
    let files = parse_tracked(b":100644 100644 1 2 M\0a.txt\0", false).unwrap();
    assert_eq!(files, [tracked(b'M', "a.txt", None)]);
    // A path with a conflict may have a record without a part of its own.
    let conflict = b":000000 000000 0 0 U\0a.txt\0:100644 100644 1 2 M\0a.txt\0\0\
        diff --git a/a.txt b/a.txt\n-one\n+two\n";
    let files = parse_tracked(conflict, true).unwrap();
    assert_eq!(files[0].diff, None);
    assert!(files[1].diff.is_some());
    // Parts that cannot be told to belong to the records belong to none.
    let odd = b":100644 100644 1 2 M\0a.txt\0\0diff --git a/a b/a\n-1\ndiff --git a/b b/b\n-2\n";
    assert!(parse_tracked(odd, true).is_err());
}

#[test]
fn a_diff_is_decoded_as_the_files_it_is_made_of() {
    let mut output = b":100644 100644 1 2 M\0a.txt\0\0diff --git a/a.txt b/a.txt\n-caf".to_vec();
    output.extend([0xE9, b'\n']);
    let files = parse_tracked(&output, true).unwrap();
    assert_eq!(
        files[0].diff.as_deref(),
        Some("diff --git a/a.txt b/a.txt\n-caf\u{e9}\n")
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
            let section = plan.changes().unwrap();
            assert_eq!(section.len(), 6);
            assert_eq!(section.diff().is_some(), diff);
            let left_out: Vec<String> = plan
                .left_out()
                .iter()
                .map(|file| from_root(root, &file.path))
                .collect();
            assert_eq!(left_out, ["gone.txt"]);

            let output = plan.run().unwrap();
            assert_eq!(output.report.files, expected);
            // (On the high side by what the estimate allows for the path of a file.)
            assert!(
                estimate >= output.report.bytes,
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
        keep_within: None,
        cancel: &CancellationToken::new(),
    };
    let git = Git {
        root: query.root,
        confinement: None,
        cancel: query.cancel,
    };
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
    // Asking changes nothing: the index is as it was.
    let index = repository.root().join(".git/index");
    let before = fs::read(&index).unwrap();
    changes(&query, &ChangedFiles::in_working_tree().with_diff(true)).unwrap();
    assert_eq!(fs::read(&index).unwrap(), before);
}
