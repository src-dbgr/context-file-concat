//! [`Format::Markdown`](super::Format::Markdown): headings and fenced code blocks
//! (CommonMark). The rules are spelled out at the format.

use super::{missing_line_end, Overhead, Part, Renderer, Summary};
use crate::changes::ChangeLine;
use crate::SkipReason;
use std::borrow::Cow;
use std::path::Path;

/// The heading of the directory tree.
const TREE_HEADING: &str = "## Directory tree\n\n";
/// The heading of the list of the changes.
const CHANGES_HEADING: &str = "## Changes\n\n";
/// What the list of the changes says if there is none.
const NO_CHANGES: &str = "None.\n";
/// The heading of the diff.
const DIFF_HEADING: &str = "## Diff\n\n";
/// What the fence of the diff says its content is.
const DIFF_INFO: &str = "diff";
/// The shortest fence of a code block.
const MIN_FENCE_LEN: usize = 3;
/// The longest extension that becomes the info string of a fence.
const MAX_INFO_LEN: usize = 16;

pub(super) struct Markdown;

impl Renderer for Markdown {
    fn name(&self) -> &'static str {
        "markdown"
    }

    fn file_extension(&self) -> &'static str {
        "md"
    }

    fn opening(&self, summary: Option<&Summary<'_>>) -> String {
        summary.map_or_else(String::new, |summary| {
            format!(
                "# CFC Output\n\n- Generated: {}\n- Total files: {}\n\n",
                summary.generated_at, summary.total_files
            )
        })
    }

    fn tree<'a>(&self, tree: &'a str) -> Part<'a> {
        let fence = fence_for(tree);
        Part::new()
            .with(format!("{TREE_HEADING}{fence}\n"))
            .with(tree)
            .with(missing_line_end(tree))
            .with(format!("{fence}\n\n"))
    }

    /// A list item per file: what became of it, and its path as a code span.
    fn changes<'a>(&self, changes: &'a [ChangeLine]) -> Part<'a> {
        let mut list = String::new();
        for change in changes {
            list += &format!(
                "- {}: {}",
                change.kind.name(),
                code_span(&change.display_path)
            );
            if let Some(from) = &change.renamed_from {
                list += &format!(" (from {})", code_span(from));
            }
            list.push('\n');
        }
        if changes.is_empty() {
            list += NO_CHANGES;
        }
        list.push('\n');
        Part::new().with(CHANGES_HEADING).with(list)
    }

    fn diff<'a>(&self, diff: &'a str) -> Part<'a> {
        let fence = fence_for(diff);
        Part::new()
            .with(format!("{DIFF_HEADING}{fence}{DIFF_INFO}\n"))
            .with(diff)
            .with(missing_line_end(diff))
            .with(format!("{fence}\n\n"))
    }

    fn file<'a>(
        &self,
        display_path: &'a str,
        body: &'a str,
        skipped: Option<&SkipReason>,
    ) -> Part<'a> {
        let fence = fence_for(body);
        // A marker is not code of the language the file is written in.
        let info = match skipped {
            None => info_string(display_path),
            Some(_) => "",
        };
        Part::new()
            .with(format!("## {}\n\n{fence}{info}\n", code_span(display_path)))
            .with(body)
            .with(missing_line_end(body))
            .with(format!("{fence}\n\n"))
    }

    fn closing(&self) -> &'static str {
        ""
    }

    fn overhead(&self) -> Overhead {
        let len = |text: &str| text.len() as u64;
        // Twice the fence and its line end, and the empty line after the block.
        let block = 2 * (MIN_FENCE_LEN as u64 + 1) + 1;
        Overhead {
            frame: 80,
            // The line end the tree might lack.
            tree: len(TREE_HEADING) + block + 1,
            // "## `path`", the empty line, the info string, the line end the content
            // might lack.
            file: len("## ``\n\n") + MAX_INFO_LEN as u64 + block + 1,
        }
    }
}

/// The length of the longest run of backticks in `text`.
fn longest_backtick_run(text: &str) -> usize {
    let bytes = text.as_bytes();
    let (mut longest, mut from) = (0, 0);
    while let Some(found) = memchr::memchr(b'`', &bytes[from..]) {
        let start = from + found;
        let run = bytes[start..]
            .iter()
            .take_while(|&&byte| byte == b'`')
            .count();
        longest = longest.max(run);
        from = start + run;
    }
    longest
}

/// The fence of a code block that holds `content`: longer than every run of backticks
/// in it, so nothing in the content closes the block (a closing fence is at least as
/// long as the opening one).
fn fence_for(content: &str) -> String {
    "`".repeat((longest_backtick_run(content) + 1).max(MIN_FENCE_LEN))
}

/// `text` as a code span, on one line.
///
/// The delimiter is longer than every run of backticks in the text. A text that
/// begins or ends with a backtick would merge with the delimiter, and of a text with
/// a space at both ends a reader strips one each: both are prevented by a space on
/// either side, which a reader strips again.
fn code_span(text: &str) -> String {
    let text: Cow<'_, str> = if text.contains(['\n', '\r']) {
        Cow::Owned(text.replace(['\n', '\r'], " "))
    } else {
        Cow::Borrowed(text)
    };
    let delimiter = "`".repeat(longest_backtick_run(&text) + 1);
    let at_edge = |c: char| c == '`' || c == ' ';
    let pad = if text.starts_with(at_edge) || text.ends_with(at_edge) {
        " "
    } else {
        ""
    };
    format!("{delimiter}{pad}{text}{pad}{delimiter}")
}

/// What the fence of the file says its content is: the extension of the file, if it
/// is short and made of characters that are harmless in an info string.
fn info_string(display_path: &str) -> &str {
    Path::new(display_path)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| {
            extension.len() <= MAX_INFO_LEN
                && extension
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'_'))
        })
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Parser, Tag, TagEnd};

    /// What a CommonMark parser makes of a document: its level 2 headings (their
    /// text and the code spans in them) and its code blocks (info string and
    /// content), in order.
    #[derive(Debug, Default, PartialEq)]
    struct Parsed {
        headings: Vec<String>,
        code_blocks: Vec<(String, String)>,
        /// Whatever else the document holds besides headings and code blocks.
        other: Vec<String>,
    }

    fn parse(document: &str) -> Parsed {
        let mut parsed = Parsed::default();
        let (mut in_heading, mut in_code_block) = (false, false);
        for event in Parser::new(document) {
            match event {
                Event::Start(Tag::Heading {
                    level: HeadingLevel::H2,
                    ..
                }) => {
                    in_heading = true;
                    parsed.headings.push(String::new());
                }
                Event::End(TagEnd::Heading(_)) => in_heading = false,
                Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                    in_code_block = true;
                    parsed.code_blocks.push((info.to_string(), String::new()));
                }
                Event::End(TagEnd::CodeBlock) => in_code_block = false,
                Event::Code(text) | Event::Text(text) if in_heading => {
                    parsed.headings.last_mut().unwrap().push_str(&text);
                }
                Event::Text(text) if in_code_block => {
                    parsed.code_blocks.last_mut().unwrap().1.push_str(&text);
                }
                other => parsed.other.push(format!("{other:?}")),
            }
        }
        parsed
    }

    #[test]
    fn the_layout() {
        let summary = Summary {
            generated_at: "2026-01-02 03:04:05",
            total_files: 2,
        };
        assert_eq!(
            Markdown.opening(Some(&summary)),
            "# CFC Output\n\n- Generated: 2026-01-02 03:04:05\n- Total files: 2\n\n"
        );
        assert_eq!(Markdown.opening(None), "");
        assert_eq!(
            Markdown.tree("project/\n└── 📄 a.rs\n").text(),
            "## Directory tree\n\n```\nproject/\n└── 📄 a.rs\n```\n\n"
        );
        assert_eq!(
            Markdown.file("project/a.rs", "fn a() {}\n", None).text(),
            "## `project/a.rs`\n\n```rs\nfn a() {}\n```\n\n"
        );
        assert_eq!(
            Markdown.file("project/Makefile", "all:", None).text(),
            "## `project/Makefile`\n\n```\nall:\n```\n\n"
        );
        // Skipped: the marker, without the language of the file.
        assert_eq!(
            Markdown
                .file("project/a.rs", "[MARKER]", Some(&SkipReason::Binary))
                .text(),
            "## `project/a.rs`\n\n```\n[MARKER]\n```\n\n"
        );
        assert_eq!(Markdown.closing(), "");
    }

    #[test]
    fn a_fence_is_longer_than_every_run_of_backticks_in_the_content() {
        assert_eq!(fence_for(""), "```");
        assert_eq!(fence_for("a ` b `` c"), "```");
        assert_eq!(fence_for("```rust\nfn a() {}\n```\n"), "````");
        assert_eq!(fence_for("`````"), "``````");
        assert_eq!(fence_for("````\n``\n```````x"), "````````");

        // A document about Markdown inside the document.
        let body = "Use a fence:\n\n```sh\nls\n```\n\n````md\n```\n````\n";
        assert_eq!(
            Markdown.file("docs/fences.md", body, None).text(),
            format!("## `docs/fences.md`\n\n`````md\n{body}`````\n\n")
        );
    }

    #[test]
    fn a_path_is_a_code_span_whatever_it_contains() {
        assert_eq!(code_span("a/b.rs"), "`a/b.rs`");
        assert_eq!(code_span("a/`b`.rs"), "``a/`b`.rs``");
        assert_eq!(code_span("`b`"), "`` `b` ``");
        assert_eq!(code_span("a/b``"), "``` a/b`` ```");
        assert_eq!(code_span(" a "), "`  a  `");
        assert_eq!(code_span("a\nb\r\nc"), "`a b  c`");
        assert_eq!(
            code_span("a/*b*_c_ # [d](e) <f>"),
            "`a/*b*_c_ # [d](e) <f>`"
        );
    }

    #[test]
    fn the_info_string_is_a_harmless_extension_or_nothing() {
        assert_eq!(info_string("a/b.rs"), "rs");
        assert_eq!(info_string("a/b.tar.gz"), "gz");
        assert_eq!(info_string("a/b.c++"), "c++");
        assert_eq!(info_string("a/.gitignore"), "");
        assert_eq!(info_string("a/Makefile"), "");
        assert_eq!(info_string("a.b/c"), "");
        assert_eq!(info_string("a/b.x`y"), "");
        assert_eq!(info_string("a/b.x y"), "");
        assert_eq!(info_string("a/b.é"), "");
        assert_eq!(info_string("a/b.abcdefghijklmnopq"), "");
    }

    #[test]
    fn a_parser_reads_back_what_went_in() {
        let files = [
            ("project/src/a.rs", "fn a() {}\n"),
            ("project/docs/`ticks`.md", "```\ncode\n```\n"),
            ("project/empty", ""),
            ("project/no line end.txt", "last line"),
            (
                "project/heading.md",
                "# Not a heading of the document\n\n## Nor this\n",
            ),
            ("project/tilde.md", "~~~\n```` ```\n~~~\n"),
            ("project/indented", "    ```\n   ```\n\t```\n"),
        ];
        let mut document = Markdown.opening(None);
        document += &Markdown.tree("project/\n└── 📄 `ticks`.md\n").text();
        for (path, body) in files {
            document += &Markdown.file(path, body, None).text();
        }

        let parsed = parse(&document);
        assert_eq!(parsed.other, Vec::<String>::new());
        let mut headings = vec!["Directory tree".to_string()];
        headings.extend(files.iter().map(|(path, _)| path.to_string()));
        assert_eq!(parsed.headings, headings);
        let bodies: Vec<String> = parsed.code_blocks[1..]
            .iter()
            .map(|(_, body)| body.clone())
            .collect();
        let expected: Vec<String> = files
            .iter()
            .map(|(_, body)| format!("{body}{}", missing_line_end(body)))
            .collect();
        assert_eq!(bodies, expected);
        assert_eq!(parsed.code_blocks[0].1, "project/\n└── 📄 `ticks`.md\n");
        assert_eq!(parsed.code_blocks[1].0, "rs");
    }

    /// Text as source files hold it, rich in what Markdown gives a meaning to. No
    /// carriage returns: a parser normalizes line ends.
    fn content() -> impl Strategy<Value = String> {
        proptest::collection::vec(
            prop_oneof![
                Just("`".to_string()),
                Just("```".to_string()),
                Just("~~~".to_string()),
                Just("\n".to_string()),
                Just(" ".to_string()),
                Just("#".to_string()),
                Just(">".to_string()),
                "[a-z*_<&\\\\\\[\\]]{1,3}",
            ],
            0..40,
        )
        .prop_map(|pieces| pieces.concat())
    }

    /// A path of one line: what a file system allows, short of line breaks (which a
    /// heading replaces by spaces).
    fn path() -> impl Strategy<Value = String> {
        "[a-z`*_ #<>\\[\\]]{0,12}[a-z][a-z`*_ #<>\\[\\]]{0,12}"
    }

    proptest! {
        #[test]
        fn a_file_block_is_one_heading_and_one_code_block_with_the_content(
            path in path(),
            body in content(),
        ) {
            let document = Markdown.file(&path, &body, None).text();
            let parsed = parse(&document);

            prop_assert_eq!(&parsed.other, &Vec::<String>::new());
            prop_assert_eq!(&parsed.headings, &vec![path.clone()]);
            prop_assert_eq!(parsed.code_blocks.len(), 1);
            prop_assert_eq!(
                &parsed.code_blocks[0].1,
                &format!("{body}{}", missing_line_end(&body))
            );
        }
    }
}
