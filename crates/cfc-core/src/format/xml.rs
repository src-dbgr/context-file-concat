//! [`Format::Xml`](super::Format::Xml): a well-formed XML 1.0 document, content in
//! CDATA sections. The rules are spelled out at the format.

use super::{Overhead, Part, Renderer, Summary};
use crate::changes::ChangeLine;
use crate::SkipReason;
use memchr::memmem;
use std::borrow::Cow;

const DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";
const ROOT_END: &str = "</cfc_output>\n";
const TREE_START: &str = "<directory_tree><![CDATA[";
const TREE_END: &str = "]]></directory_tree>\n";
const FILE_END: &str = "]]></file>\n";
const CHANGES_START: &str = "<changes>\n";
const CHANGES_END: &str = "</changes>\n";
const DIFF_START: &str = "<diff><![CDATA[";
const DIFF_END: &str = "]]></diff>\n";
/// What ends a CDATA section, and so cannot be inside of one.
const CDATA_END: &str = "]]>";
/// [`CDATA_END`] spread over two sections: `]]` ends the first, `>` begins the next.
const CDATA_END_SPLIT: &str = "]]]]><![CDATA[>";
/// What stands in for a character XML cannot hold.
const REPLACEMENT: char = '\u{FFFD}';

pub(super) struct Xml;

impl Renderer for Xml {
    fn name(&self) -> &'static str {
        "xml"
    }

    fn file_extension(&self) -> &'static str {
        "xml"
    }

    fn opening(&self, summary: Option<&Summary<'_>>) -> String {
        match summary {
            Some(summary) => format!(
                "{DECLARATION}<cfc_output generated=\"{}\" total_files=\"{}\">\n",
                attribute(summary.generated_at),
                summary.total_files
            ),
            None => format!("{DECLARATION}<cfc_output>\n"),
        }
    }

    fn tree<'a>(&self, tree: &'a str) -> Part<'a> {
        Part::new()
            .with(TREE_START)
            .with(cdata(tree))
            .with(TREE_END)
    }

    /// An empty element per file, which says what became of it in attributes.
    fn changes<'a>(&self, changes: &'a [ChangeLine]) -> Part<'a> {
        let mut list = String::new();
        for change in changes {
            list += &format!(
                "<change kind=\"{}\" path=\"{}\"",
                change.kind.name(),
                attribute(&change.display_path)
            );
            if let Some(from) = &change.renamed_from {
                list += &format!(" from=\"{}\"", attribute(from));
            }
            list += "/>\n";
        }
        Part::new().with(CHANGES_START).with(list).with(CHANGES_END)
    }

    fn diff<'a>(&self, diff: &'a str) -> Part<'a> {
        Part::new()
            .with(DIFF_START)
            .with(cdata(diff))
            .with(DIFF_END)
    }

    /// A file that was skipped is an empty element that names the reason in
    /// attributes; the marker other formats show is not written.
    fn file<'a>(
        &self,
        display_path: &'a str,
        body: &'a str,
        skipped: Option<&SkipReason>,
    ) -> Part<'a> {
        let path = attribute(display_path);
        let Some(reason) = skipped else {
            return Part::new()
                .with(format!("<file path=\"{path}\"><![CDATA["))
                .with(cdata(body))
                .with(FILE_END);
        };
        let name = reason.name();
        let details = match reason {
            // (A directory has no block, nor has what a run leaves aside that
            // keeps to its project, so they are never laid out.)
            SkipReason::Binary
            | SkipReason::Directory
            | SkipReason::LinkOutOfProject
            | SkipReason::SpecialFile
            | SkipReason::Ignored
            | SkipReason::VcsMetadata
            | SkipReason::Deleted
            | SkipReason::OverBudget => String::new(),
            SkipReason::TooLarge { size } => format!(" size=\"{size}\""),
            SkipReason::Unreadable { message } => {
                format!(" reason=\"{}\"", attribute(message))
            }
        };
        Part::new().with(format!(
            "<file path=\"{path}\" skipped=\"{name}\"{details}/>\n"
        ))
    }

    fn closing(&self) -> &'static str {
        ROOT_END
    }

    fn overhead(&self) -> Overhead {
        let len = |text: &str| text.len() as u64;
        Overhead {
            frame: len(DECLARATION) + 96 + len(ROOT_END),
            tree: len(TREE_START) + len(TREE_END),
            file: len("<file path=\"\"><![CDATA[") + len(FILE_END),
        }
    }
}

/// Whether XML 1.0 can hold `c` (the production `Char`).
fn is_xml_char(c: char) -> bool {
    matches!(c,
        '\t' | '\n' | '\r'
        | '\u{20}'..='\u{D7FF}'
        | '\u{E000}'..='\u{FFFD}'
        | '\u{10000}'..='\u{10FFFF}')
}

/// Whether `text` holds a character XML 1.0 cannot hold. Looks at bytes: this runs
/// over every file.
fn has_forbidden_char(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes
        .iter()
        .any(|&byte| byte < 0x20 && !matches!(byte, b'\t' | b'\n' | b'\r'))
        || memmem::find(bytes, "\u{FFFE}".as_bytes()).is_some()
        || memmem::find(bytes, "\u{FFFF}".as_bytes()).is_some()
}

/// `text` with every character XML cannot hold replaced.
fn sanitized(text: &str) -> Cow<'_, str> {
    if !has_forbidden_char(text) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .map(|c| if is_xml_char(c) { c } else { REPLACEMENT })
            .collect(),
    )
}

/// `text` as the content of a CDATA section (what stands between `<![CDATA[` and
/// `]]>`). Nothing is escaped in there, so the one sequence that would end the
/// section is spread over two sections.
fn cdata(text: &str) -> Cow<'_, str> {
    let text = sanitized(text);
    if memmem::find(text.as_bytes(), CDATA_END.as_bytes()).is_none() {
        return text;
    }
    Cow::Owned(text.replace(CDATA_END, CDATA_END_SPLIT))
}

/// `text` as the value of an attribute in double quotes. Tab and line breaks are
/// written as character references: a parser turns literal ones into spaces.
fn attribute(text: &str) -> Cow<'_, str> {
    let needs_escaping = |c: char| matches!(c, '&' | '<' | '>' | '"' | '\t' | '\n' | '\r');
    if !text.contains(needs_escaping) && !has_forbidden_char(text) {
        return Cow::Borrowed(text);
    }
    let mut escaped = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\t' => escaped.push_str("&#9;"),
            '\n' => escaped.push_str("&#10;"),
            '\r' => escaped.push_str("&#13;"),
            c if is_xml_char(c) => escaped.push(c),
            _ => escaped.push(REPLACEMENT),
        }
    }
    Cow::Owned(escaped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A document with these file blocks and nothing else.
    fn document_of(files: &[(&str, &str)]) -> String {
        let mut document = Xml.opening(None);
        for (path, body) in files {
            document += &Xml.file(path, body, None).text();
        }
        document + Xml.closing()
    }

    /// What an XML parser reads from a document: path and content of its files.
    fn parsed_files(document: &str) -> Vec<(String, String)> {
        let parsed = roxmltree::Document::parse(document)
            .unwrap_or_else(|error| panic!("not well-formed ({error}):\n{document}"));
        assert_eq!(parsed.root_element().tag_name().name(), "cfc_output");
        parsed
            .root_element()
            .children()
            .filter(|node| node.has_tag_name("file"))
            .map(|file| {
                let content: String = file.children().filter_map(|node| node.text()).collect();
                (file.attribute("path").unwrap().to_string(), content)
            })
            .collect()
    }

    #[test]
    fn the_layout() {
        let summary = Summary {
            generated_at: "2026-01-02 03:04:05",
            total_files: 2,
        };
        assert_eq!(
            Xml.opening(Some(&summary)),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <cfc_output generated=\"2026-01-02 03:04:05\" total_files=\"2\">\n"
        );
        assert_eq!(
            Xml.opening(None),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<cfc_output>\n"
        );
        assert_eq!(
            Xml.tree("project/\n└── 📄 a.rs\n").text(),
            "<directory_tree><![CDATA[project/\n└── 📄 a.rs\n]]></directory_tree>\n"
        );
        assert_eq!(
            Xml.file("project/a.rs", "fn a() -> &'static str { \"<a>\" }\n", None)
                .text(),
            "<file path=\"project/a.rs\"><![CDATA[fn a() -> &'static str { \"<a>\" }\n]]></file>\n"
        );
        assert_eq!(Xml.closing(), "</cfc_output>\n");
    }

    #[test]
    fn a_file_that_was_skipped_is_an_empty_element_with_the_reason() {
        let skipped = |reason: SkipReason| Xml.file("p/a", "[MARKER]", Some(&reason)).text();
        assert_eq!(
            skipped(SkipReason::Binary),
            "<file path=\"p/a\" skipped=\"binary\"/>\n"
        );
        assert_eq!(
            skipped(SkipReason::TooLarge { size: 52_428_800 }),
            "<file path=\"p/a\" skipped=\"too_large\" size=\"52428800\"/>\n"
        );
        let unreadable = SkipReason::Unreadable {
            message: "denied: \"<a&b>\"\nreally".to_string(),
        };
        assert_eq!(
            skipped(unreadable.clone()),
            "<file path=\"p/a\" skipped=\"unreadable\" \
             reason=\"denied: &quot;&lt;a&amp;b&gt;&quot;&#10;really\"/>\n"
        );

        let document = Xml.opening(None)
            + &Xml.file("p/a", "text", None).text()
            + &skipped(SkipReason::Binary)
            + &skipped(unreadable)
            + Xml.closing();
        let parsed = roxmltree::Document::parse(&document).unwrap();
        let files: Vec<_> = parsed
            .root_element()
            .children()
            .filter(|node| node.has_tag_name("file"))
            .collect();
        let read = |attribute: &str| -> Vec<Option<&str>> {
            files.iter().map(|file| file.attribute(attribute)).collect()
        };
        assert_eq!(read("skipped"), [None, Some("binary"), Some("unreadable")]);
        assert_eq!(
            read("reason"),
            [None, None, Some("denied: \"<a&b>\"\nreally")]
        );
        // Nothing stands in for the content that is not there.
        assert!(files[1].children().next().is_none());
        assert_eq!(files[0].text(), Some("text"));
    }

    #[test]
    fn the_end_of_a_cdata_section_in_the_content_is_spread_over_two_sections() {
        assert_eq!(cdata("a]]>b"), "a]]]]><![CDATA[>b");
        assert_eq!(cdata("]]>"), "]]]]><![CDATA[>");
        assert_eq!(cdata("]]>]]>"), "]]]]><![CDATA[>]]]]><![CDATA[>");
        // Brackets that end no section stay as they are, and nothing is copied.
        for harmless in ["", "a]]b", "]] >", "]>", "x[0]]", "<![CDATA[", "&amp; <b>"] {
            assert!(matches!(cdata(harmless), Cow::Borrowed(text) if text == harmless));
        }
        // Overlapping candidates: every `]]>` is one.
        assert_eq!(cdata("]]]>"), "]]]]]><![CDATA[>");

        let bodies = [
            "if a[b[0]]>c { }\n",
            "]]>",
            "]]]]>>",
            "<![CDATA[nested]]>",
            "a]]>b]]>c",
        ];
        let files: Vec<(&str, &str)> = bodies.iter().map(|body| ("f", *body)).collect();
        let parsed = parsed_files(&document_of(&files));
        let contents: Vec<&str> = parsed.iter().map(|(_, content)| &**content).collect();
        assert_eq!(contents, bodies);
    }

    #[test]
    fn a_path_is_escaped_as_an_attribute_value() {
        assert!(matches!(attribute("src/a.rs"), Cow::Borrowed("src/a.rs")));
        assert_eq!(attribute("a&b"), "a&amp;b");
        assert_eq!(attribute("<a>"), "&lt;a&gt;");
        assert_eq!(attribute("say \"hi\""), "say &quot;hi&quot;");
        assert_eq!(attribute("it's"), "it's");
        assert_eq!(attribute("a\tb\nc\rd"), "a&#9;b&#10;c&#13;d");
        assert_eq!(attribute("&amp;"), "&amp;amp;");
        assert_eq!(attribute("a\u{1}b"), "a\u{FFFD}b");

        let paths = [
            "a&b/<c>/\"d\"/'e'.rs",
            "tab\there",
            "line\nbreak",
            "carriage\rreturn",
            " spaces  inside ",
            "]]>",
            "ünïcödé/📄",
        ];
        let files: Vec<(&str, &str)> = paths.iter().map(|path| (*path, "")).collect();
        let parsed = parsed_files(&document_of(&files));
        let read: Vec<&str> = parsed.iter().map(|(path, _)| &**path).collect();
        assert_eq!(read, paths);
    }

    #[test]
    fn characters_xml_cannot_hold_are_replaced() {
        assert_eq!(cdata("form\u{c}feed"), "form\u{FFFD}feed");
        assert_eq!(cdata("\u{0}\u{1}\u{1f}"), "\u{FFFD}\u{FFFD}\u{FFFD}");
        assert_eq!(cdata("\u{FFFE}\u{FFFF}"), "\u{FFFD}\u{FFFD}");
        assert_eq!(cdata("esc\u{1b}[0m]]>"), "esc\u{FFFD}[0m]]]]><![CDATA[>");
        // What XML can hold stays, the unusual included.
        let allowed = "\t\n\r \u{7f}\u{85}\u{FFFD}\u{E000}\u{10FFFF}é📄";
        assert!(matches!(cdata(allowed), Cow::Borrowed(text) if text == allowed));

        let parsed = parsed_files(&document_of(&[("a\u{8}b", "x\u{b}y\u{FFFF}z")]));
        assert_eq!(
            parsed,
            [("a\u{FFFD}b".to_string(), "x\u{FFFD}y\u{FFFD}z".to_string())]
        );
    }

    #[test]
    fn a_whole_document_is_well_formed() {
        let summary = Summary {
            generated_at: "<now> & \"then\"",
            total_files: 1,
        };
        let document = Xml.opening(Some(&summary))
            + &Xml.tree("project/\n└── 📄 ]]>.rs\n").text()
            + &Xml.file("project/]]>.rs", "]]>\n", None).text()
            + Xml.closing();

        let parsed = roxmltree::Document::parse(&document).unwrap();
        let root = parsed.root_element();
        assert_eq!(root.attribute("generated"), Some("<now> & \"then\""));
        assert_eq!(root.attribute("total_files"), Some("1"));
        let tree = root
            .children()
            .find(|node| node.has_tag_name("directory_tree"))
            .unwrap();
        let tree: String = tree.children().filter_map(|node| node.text()).collect();
        assert_eq!(tree, "project/\n└── 📄 ]]>.rs\n");
        assert_eq!(
            parsed_files(&document),
            [("project/]]>.rs".to_string(), "]]>\n".to_string())]
        );
    }

    /// Text rich in what XML gives a meaning to, with characters it cannot hold. No
    /// carriage returns: a parser normalizes line ends in content.
    fn content() -> impl Strategy<Value = String> {
        proptest::collection::vec(
            prop_oneof![
                Just("]".to_string()),
                Just("]]>".to_string()),
                Just("<![CDATA[".to_string()),
                Just("&".to_string()),
                Just("\n".to_string()),
                Just("\u{c}".to_string()),
                Just("\u{FFFE}".to_string()),
                "[a-z<>\"' \\t]{1,3}",
                "\\PC{1,2}",
            ],
            0..40,
        )
        .prop_map(|pieces| pieces.concat())
    }

    proptest! {
        #[test]
        fn a_parser_reads_back_path_and_content(path in content(), body in content()) {
            let path = path.replace('\r', "");
            let body = body.replace('\r', "");
            let parsed = parsed_files(&document_of(&[(&path, &body)]));

            let expected = |text: &str| sanitized(text).into_owned();
            prop_assert_eq!(parsed, vec![(expected(&path), expected(&body))]);
        }
    }
}
