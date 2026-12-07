//! [`Format::Plain`](super::Format::Plain): plain text with marker lines, the layout
//! of the desktop application. Nothing of it may change: documents are compared with
//! those of earlier versions byte by byte.
//!
//! The one thing that is not written as it is given is a path that would not be a
//! line: the path of a file is the first line of its block, and a line end in it
//! (a file name may hold one) is shown escaped, by the rule of the tree.

use super::{missing_line_end, Overhead, Part, Renderer, Summary};
use crate::changes::ChangeLine;
use crate::one_line::on_one_line;
use crate::SkipReason;

/// What precedes the directory tree.
const TREE_SECTION_START: &str = "# DIRECTORY TREE\n=====================\n";
/// What follows the directory tree.
const TREE_SECTION_END: &str = "=====================\n\n";
/// What precedes the list of the changes.
const CHANGES_SECTION_START: &str = "# CHANGES\n=====================\n";
/// What precedes the diff.
const DIFF_SECTION_START: &str = "# DIFF\n=====================\n";
/// What follows the list of the changes, and the diff.
const SECTION_END: &str = "=====================\n\n";
/// What the list of the changes says if there is none.
const NO_CHANGES: &str = "(none)\n";
/// What follows the display path of a file block, up to its body.
const FILE_BLOCK_START: &str = "\n===FILE-START===\n";
/// What follows the body of a file block.
const FILE_BLOCK_END: &str = "---FILE-END-----\n\n";
/// Room for the header of a document (the date and the number of files).
const HEADER_SIZE_ESTIMATE: u64 = 72;

pub(super) struct Plain;

impl Renderer for Plain {
    fn name(&self) -> &'static str {
        "plain"
    }

    fn file_extension(&self) -> &'static str {
        "txt"
    }

    fn opening(&self, summary: Option<&Summary<'_>>) -> String {
        summary.map_or_else(String::new, |summary| {
            format!(
                "# CFC Output - Generated: {}\n# Total files: {}\n\n",
                summary.generated_at, summary.total_files
            )
        })
    }

    fn tree<'a>(&self, tree: &'a str) -> Part<'a> {
        Part::new()
            .with(TREE_SECTION_START)
            .with(tree)
            .with(TREE_SECTION_END)
    }

    /// One line per file: what became of it, and its path, which is on that line
    /// whatever it holds ([`on_one_line`]).
    fn changes<'a>(&self, changes: &'a [ChangeLine]) -> Part<'a> {
        let mut list = String::new();
        for change in changes {
            let path = on_one_line(&change.display_path);
            list += &format!("{:<9} {path}", change.kind.name());
            if let Some(from) = &change.renamed_from {
                list += &format!(" (from {})", on_one_line(from));
            }
            list.push('\n');
        }
        if changes.is_empty() {
            list += NO_CHANGES;
        }
        Part::new()
            .with(CHANGES_SECTION_START)
            .with(list)
            .with(SECTION_END)
    }

    fn diff<'a>(&self, diff: &'a str) -> Part<'a> {
        Part::new()
            .with(DIFF_SECTION_START)
            .with(diff)
            .with(missing_line_end(diff))
            .with(SECTION_END)
    }

    /// A file that was skipped looks like any other: its marker is its body. The
    /// path is one line, whatever it holds ([`on_one_line`]).
    fn file<'a>(
        &self,
        display_path: &'a str,
        body: &'a str,
        _skipped: Option<&SkipReason>,
    ) -> Part<'a> {
        Part::new()
            .with(on_one_line(display_path))
            .with(FILE_BLOCK_START)
            .with(body)
            // The content block ends with a line end, for consistent formatting.
            .with(missing_line_end(body))
            .with(FILE_BLOCK_END)
    }

    fn closing(&self) -> &'static str {
        ""
    }

    fn overhead(&self) -> Overhead {
        let len = |text: &str| text.len() as u64;
        Overhead {
            frame: HEADER_SIZE_ESTIMATE,
            tree: len(TREE_SECTION_START) + len(TREE_SECTION_END),
            file: len(FILE_BLOCK_START) + len(FILE_BLOCK_END) + 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_is_that_of_the_application() {
        let summary = Summary {
            generated_at: "2026-01-02 03:04:05",
            total_files: 2,
        };
        assert_eq!(
            Plain.opening(Some(&summary)),
            "# CFC Output - Generated: 2026-01-02 03:04:05\n# Total files: 2\n\n"
        );
        assert_eq!(Plain.opening(None), "");
        assert_eq!(
            Plain.tree("project/\n└── 📄 a.txt\n").text(),
            "# DIRECTORY TREE\n=====================\nproject/\n└── 📄 a.txt\n=====================\n\n"
        );
        assert_eq!(
            Plain.file("project/a.txt", "line\n", None).text(),
            "project/a.txt\n===FILE-START===\nline\n---FILE-END-----\n\n"
        );
        assert_eq!(
            Plain.file("project/b.txt", "no line end", None).text(),
            "project/b.txt\n===FILE-START===\nno line end\n---FILE-END-----\n\n"
        );
        assert_eq!(
            Plain
                .file("project/c.png", "[MARKER]", Some(&SkipReason::Binary))
                .text(),
            "project/c.png\n===FILE-START===\n[MARKER]\n---FILE-END-----\n\n"
        );
        assert_eq!(Plain.closing(), "");
    }

    /// The path of a file is the first line of its block, and one line: a control
    /// character in it is shown as the tree shows it.
    #[test]
    fn a_path_with_a_line_end_is_one_line() {
        assert_eq!(
            Plain
                .file("project/sub/new\nline.txt", "content\n", None)
                .text(),
            "project/sub/new\\nline.txt\n===FILE-START===\ncontent\n---FILE-END-----\n\n"
        );
        for path in [
            "a\r\nb",
            "tab\there",
            "esc\u{1b}[2J",
            "sep\u{2028}x\u{2029}",
        ] {
            let block = Plain.file(path, "x\n", None).text();
            let heading = block.strip_suffix("\n===FILE-START===\nx\n---FILE-END-----\n\n");
            assert_eq!(heading, Some(&*on_one_line(path)), "{path:?}");
            assert_eq!(block.lines().count(), 5, "{path:?}");
            assert!(!block.contains(['\r', '\t', '\u{1b}', '\u{2028}', '\u{2029}']));
        }
    }

    #[test]
    fn the_changes_are_a_list_and_the_diff_is_as_it_was_written() {
        use crate::ChangeKind;
        let line = |kind, path: &str, from: Option<&str>| ChangeLine {
            kind,
            display_path: path.to_string(),
            renamed_from: from.map(str::to_string),
        };
        let changes = [
            line(ChangeKind::Modified, "project/a.txt", None),
            line(
                ChangeKind::Renamed,
                "project/new.txt",
                Some("project/old.txt"),
            ),
            line(ChangeKind::Untracked, "project/sp ace.txt", None),
            line(ChangeKind::Deleted, "project/gone.txt", None),
        ];
        assert_eq!(
            Plain.changes(&changes).text(),
            "# CHANGES\n=====================\n\
             modified  project/a.txt\n\
             renamed   project/new.txt (from project/old.txt)\n\
             untracked project/sp ace.txt\n\
             deleted   project/gone.txt\n\
             =====================\n\n"
        );
        // A change is one line, whatever the names hold.
        let odd = [line(
            ChangeKind::Renamed,
            "project/new\nline.txt",
            Some("project/old\r\u{1b}[2J.txt"),
        )];
        assert_eq!(
            Plain.changes(&odd).text(),
            "# CHANGES\n=====================\n\
             renamed   project/new\\nline.txt (from project/old\\r\\u{1b}[2J.txt)\n\
             =====================\n\n"
        );
        assert_eq!(
            Plain.changes(&[]).text(),
            "# CHANGES\n=====================\n(none)\n=====================\n\n"
        );
        assert_eq!(
            Plain.diff("diff --git a/a.txt b/a.txt\n-a\n+b").text(),
            "# DIFF\n=====================\ndiff --git a/a.txt b/a.txt\n-a\n+b\n=====================\n\n"
        );
    }
}
