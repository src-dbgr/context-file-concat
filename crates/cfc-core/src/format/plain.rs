//! [`Format::Plain`](super::Format::Plain): plain text with marker lines, the layout
//! of the desktop application. Nothing of it may change: documents are compared with
//! those of earlier versions byte by byte.

use super::{missing_line_end, Overhead, Part, Renderer, Summary};
use crate::SkipReason;

/// What precedes the directory tree.
const TREE_SECTION_START: &str = "# DIRECTORY TREE\n=====================\n";
/// What follows the directory tree.
const TREE_SECTION_END: &str = "=====================\n\n";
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

    /// A file that was skipped looks like any other: its marker is its body.
    fn file<'a>(
        &self,
        display_path: &'a str,
        body: &'a str,
        _skipped: Option<&SkipReason>,
    ) -> Part<'a> {
        Part::new()
            .with(display_path)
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
}
