//! The layouts of an output document.
//!
//! A document is made of the same parts in every layout: an opening (with the header,
//! if it has one), the directory tree (if it has one), for a run over the changed
//! files the list of the changes and their diff (if it has one), one block per file,
//! and a closing. What the parts look like is the business of a [`Renderer`], one per
//! [`Format`]; the generation (`file_handler`) decides which parts there are, in which
//! order, and where the document ends, and knows no layout.
//!
//! A new layout is a renderer in a module of its own below this one, a new variant
//! of [`Format`], and the two lines that make it known ([`Format::ALL`],
//! [`Format::renderer`]). Nothing else changes: neither the generation nor the other
//! layouts.

mod markdown;
mod plain;
mod xml;

use crate::changes::ChangeLine;
use crate::SkipReason;
use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

/// The layout of an output document.
///
/// | Format     | Header                       | Tree                  | File                                  |
/// | ---------- | ---------------------------- | --------------------- | ------------------------------------- |
/// | `Plain`    | two `#` lines                | between `=====` lines | path, `===FILE-START===`, content, `---FILE-END-----` |
/// | `Markdown` | `# CFC Output` and a list    | fenced code block     | `## path` and a fenced code block      |
/// | `Xml`      | attributes of `<cfc_output>` | `<directory_tree>`    | `<file path="…">`, content as CDATA   |
///
/// A file whose content is not embedded (see [`SkipReason`]) is still a file of the
/// document. `Plain` and `Markdown` show a marker line in the place of the content
/// (`[BINARY OR NON-UTF8 FILE - CONTENT SKIPPED]`); `Xml` says it in attributes.
///
/// # Plain
///
/// The layout of the desktop application, and the default. Content is embedded as it
/// is; nothing of it is escaped, so a file that contains the line `---FILE-END-----`
/// looks like the end of its block. The path of a file is the first line of its
/// block, and one line whatever it holds: a control character in it is shown
/// escaped, as in [the tree](#the-tree) (`sub/new\nline.txt`,
/// [`on_one_line`](crate::on_one_line)).
///
/// # Markdown
///
/// - A file is a level 2 heading with its path as a code span, followed by a fenced
///   code block with its content. The fence is made of backticks: three, or one more
///   than the longest run of backticks in the content, so that no line of the content
///   can close it. The info string of the fence is the extension of the file if that
///   is made of ASCII letters, digits, `+`, `-` and `_` only (at most 16 of them),
///   otherwise there is none. The block of a file that was skipped holds the marker
///   and has no info string: a marker is not code of that language.
/// - The delimiter of the code span is one backtick more than the longest run of
///   backticks in the path, and the path is padded with a space on either side if it
///   begins or ends with a backtick or a space. A line break in a path is shown as a
///   space (a heading is one line).
/// - The tree is a fenced code block below the heading `## Directory tree`, fenced by
///   the same rule.
///
/// # Changes
///
/// The document of a run over the changed files (`Concat::changed`, with the
/// feature `git`) says what has changed, after the tree and before the files: a
/// list with one entry per changed file that passes the filters (what became of
/// it, by the [name of the kind](crate::ChangeKind::name), and its path; for a
/// renamed file also the path it had), and, if the run was asked for it, the
/// unified diff of these files as git writes it.
///
/// | Format     | List                                         | Diff                               |
/// | ---------- | -------------------------------------------- | ---------------------------------- |
/// | `Plain`    | `# CHANGES`, one line per file between `=====` lines | `# DIFF`, between `=====` lines |
/// | `Markdown` | `## Changes` and a list, paths as code spans | `## Diff` and a fenced code block (`diff`) |
/// | `Xml`      | `<changes>` with one `<change kind="…" path="…"/>` per file (`from` for a renamed one) | `<diff>`, content as CDATA |
///
/// The diff is content like that of a file and is escaped by the same rules: a
/// fence longer than every run of backticks in it, a CDATA section that is split
/// where the diff holds `]]>`. `Plain` writes the diff as it is, and a path in its list on one line whatever
/// the path holds ([`on_one_line`](crate::on_one_line)), as the line that stands
/// for a part the diff leaves out is in every format. A file that was deleted has
/// an entry in the list (and its part of the diff) and no block.
///
/// # The tree
///
/// The tree is the same text in every format: the name of the project, then one
/// line per entry. A name is on one line whatever it holds: a control character in
/// it (a file name may hold a line end, or an escape sequence) is shown escaped, the
/// way Rust writes it in a string (`new\nline.txt`, `\u{1b}`), and so are the
/// two characters Unicode has for the end of a line and the ones that change the
/// direction of the text (`\u{202e}`): the rule of [`on_one_line`](crate::on_one_line).
///
/// # Xml
///
/// A well-formed XML 1.0 document in UTF-8:
///
/// ```xml
/// <?xml version="1.0" encoding="UTF-8"?>
/// <cfc_output generated="2026-12-05T14:03:11Z" total_files="4">
/// <directory_tree><![CDATA[project/
/// └── 📄 main.rs
/// ]]></directory_tree>
/// <file path="project/main.rs"><![CDATA[fn main() {}
/// ]]></file>
/// <file path="project/logo.png" skipped="binary"/>
/// <file path="project/dump.sql" skipped="too_large" size="52428800"/>
/// <file path="project/gone.txt" skipped="unreadable" reason="No such file or directory (os error 2)"/>
/// </cfc_output>
/// ```
///
/// - The root element `<cfc_output>` has the attributes `generated` and
///   `total_files` if the document has a header, and none otherwise. Its children
///   are at most one `<directory_tree>`, for a run over the changed files one
///   `<changes>` and at most one `<diff>` (see [Changes](#changes)), and then one
///   `<file>` per file, in the order of the selection; each child is followed by a
///   line feed.
/// - `<file>` always has `path`. With content it has nothing else, and the content
///   is its text. Without content it is empty and has `skipped`, the
///   [name of the reason](SkipReason::name): `binary`, `too_large` (with `size`, in
///   bytes) or `unreadable` (with `reason`, what the operating system said). A
///   reader should take an unknown value of `skipped` as "no content".
/// - Content (of a file, and the tree) is one CDATA section, so code stays readable.
///   Where the content contains `]]>`, the section is ended and a new one begun
///   between `]]` and `>`; a parser yields the content as it was.
/// - A path is an attribute value: `&`, `<`, `>` and `"` are escaped as entities, tab
///   and line breaks as character references.
/// - Characters XML 1.0 cannot hold at all (control characters other than tab, line
///   feed and carriage return; U+FFFE and U+FFFF) are replaced by U+FFFD. A parser
///   normalizes line ends in content (`\r\n` and `\r` become `\n`), as XML demands.
///
/// More formats may follow: match with a wildcard arm. There is no JSON format; a
/// caller that wants structured output serializes the report of a run (feature
/// `serde`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "lowercase")
)]
pub enum Format {
    /// Plain text with marker lines.
    #[default]
    Plain,
    /// Markdown with fenced code blocks.
    Markdown,
    /// XML with CDATA sections.
    Xml,
}

impl Format {
    /// Every format, in the order of their declaration.
    pub const ALL: &'static [Format] = &[Format::Plain, Format::Markdown, Format::Xml];

    /// The name of the format: `plain`, `markdown` or `xml`. It is what
    /// [`FromStr`] reads and what the feature `serde` writes.
    pub fn name(self) -> &'static str {
        self.renderer().name()
    }

    /// The extension a file with a document of this format usually has, without the
    /// dot: `txt`, `md` or `xml`.
    pub fn file_extension(self) -> &'static str {
        self.renderer().file_extension()
    }

    /// What lays out a document of this format.
    pub(crate) fn renderer(self) -> &'static dyn Renderer {
        match self {
            Format::Plain => &plain::Plain,
            Format::Markdown => &markdown::Markdown,
            Format::Xml => &xml::Xml,
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A text that names no [`Format`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownFormat(String);

impl fmt::Display for UnknownFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown format `{}`, expected one of:", self.0)?;
        for format in Format::ALL {
            write!(f, " {format}")?;
        }
        Ok(())
    }
}

impl std::error::Error for UnknownFormat {}

/// Reads a format from its [name](Format::name), in any ASCII case; `md` and `txt`
/// are understood as well.
impl FromStr for Format {
    type Err = UnknownFormat;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Format::ALL
            .iter()
            .copied()
            .find(|format| {
                text.eq_ignore_ascii_case(format.name())
                    || text.eq_ignore_ascii_case(format.file_extension())
            })
            .ok_or_else(|| UnknownFormat(text.to_string()))
    }
}

/// What the header of a document says.
pub(crate) struct Summary<'a> {
    /// When the document was generated, as it is shown.
    pub generated_at: &'a str,
    /// The number of entries in the selection.
    pub total_files: usize,
}

/// What a layout adds to the content, in bytes, for the estimate of the size of a
/// document (`FileHandler::estimate_output_size`). On the high side for content
/// that needs no escaping.
pub(crate) struct Overhead {
    /// The opening with a header, and the closing.
    pub frame: u64,
    /// Around the tree.
    pub tree: u64,
    /// Around the path and the content of a file, including the line end a content
    /// without one gets.
    pub file: u64,
}

/// Lays out the parts of a document in one format. Pure: no IO, no state.
pub(crate) trait Renderer: Sync {
    /// See [`Format::name`]: lower case, the name of the variant.
    fn name(&self) -> &'static str;

    /// See [`Format::file_extension`].
    fn file_extension(&self) -> &'static str;

    /// What the document begins with. Without `summary` it has no header.
    fn opening(&self, summary: Option<&Summary<'_>>) -> String;

    /// The directory tree.
    fn tree<'a>(&self, tree: &'a str) -> Part<'a>;

    /// The list of the changes of a run over the changed files.
    fn changes<'a>(&self, changes: &'a [ChangeLine]) -> Part<'a>;

    /// The unified diff of the changed files.
    fn diff<'a>(&self, diff: &'a str) -> Part<'a>;

    /// The block of one file: the path it is shown under and what is embedded for
    /// it. `body` is its text, or, if `skipped` names a reason, the marker that
    /// stands in for it.
    fn file<'a>(
        &self,
        display_path: &'a str,
        body: &'a str,
        skipped: Option<&SkipReason>,
    ) -> Part<'a>;

    /// What the document ends with.
    fn closing(&self) -> &'static str;

    /// See [`Overhead`].
    fn overhead(&self) -> Overhead;
}

/// A part of a document as a renderer has laid it out: pieces of text that follow
/// each other. The pieces borrow what needs no change (the content of a file, above
/// all), so laying a part out does not copy it, and its length is known before
/// anything is written.
pub(crate) struct Part<'a> {
    pieces: [Cow<'a, str>; Part::MAX_PIECES],
    used: usize,
}

impl<'a> Part<'a> {
    /// The most pieces a part is made of.
    const MAX_PIECES: usize = 5;

    pub fn new() -> Self {
        Self {
            pieces: Default::default(),
            used: 0,
        }
    }

    /// Adds a piece. A part has room for [`Self::MAX_PIECES`] of them.
    pub fn with(mut self, piece: impl Into<Cow<'a, str>>) -> Self {
        self.pieces[self.used] = piece.into();
        self.used += 1;
        self
    }

    /// The pieces, in order.
    pub fn pieces(&self) -> impl Iterator<Item = &str> {
        self.pieces[..self.used].iter().map(|piece| &**piece)
    }

    /// The length of the part, in bytes.
    pub fn len(&self) -> usize {
        self.pieces().map(str::len).sum()
    }

    /// The part as one text.
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.pieces().collect()
    }
}

/// The line end that `text` lacks: every block of content ends with one.
fn missing_line_end(text: &str) -> &'static str {
    if text.ends_with('\n') {
        ""
    } else {
        "\n"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_format_is_read_from_its_name_and_written_as_it() {
        for &format in Format::ALL {
            assert_eq!(format.to_string().parse(), Ok(format));
            assert_eq!(format.name().to_uppercase().parse(), Ok(format));
            assert_eq!(format.file_extension().parse(), Ok(format));
        }
        assert_eq!("md".parse(), Ok(Format::Markdown));
        assert_eq!(Format::default(), Format::Plain);
        let names: Vec<&str> = Format::ALL.iter().map(|format| format.name()).collect();
        assert_eq!(names, ["plain", "markdown", "xml"]);
    }

    /// The name a format is serialized as is the name it has everywhere else.
    #[cfg(feature = "serde")]
    #[test]
    fn a_format_is_serialized_as_its_name() {
        for &format in Format::ALL {
            let json = serde_json::to_value(format).unwrap();
            assert_eq!(json, serde_json::json!(format.name()));
            assert_eq!(serde_json::from_value::<Format>(json).unwrap(), format);
        }
    }

    #[test]
    fn an_unknown_format_is_refused_with_the_names_of_the_known_ones() {
        let error = "json".parse::<Format>().unwrap_err();
        assert_eq!(
            error.to_string(),
            "unknown format `json`, expected one of: plain markdown xml"
        );
    }

    #[test]
    fn a_part_is_as_long_as_its_pieces() {
        let owned = String::from("owned");
        let part = Part::new().with("a").with(owned).with("").with("bc");
        assert_eq!(part.text(), "aownedbc");
        assert_eq!(part.len(), 8);
        assert_eq!(Part::new().len(), 0);
    }

    /// Every renderer: the overhead it announces covers what it adds to content that
    /// needs no escaping.
    #[test]
    fn the_overhead_of_a_format_is_not_below_what_it_adds() {
        for &format in Format::ALL {
            let renderer = format.renderer();
            let overhead = renderer.overhead();

            let summary = Summary {
                generated_at: "2026-12-05T12:00:00Z",
                total_files: 1_234_567,
            };
            let frame = renderer.opening(Some(&summary)).len() + renderer.closing().len();
            assert!(frame as u64 <= overhead.frame, "{format}: frame {frame}");

            let tree = "project/\n└── 📄 a.rs\n";
            let added = renderer.tree(tree).len() - tree.len();
            assert!(added as u64 <= overhead.tree, "{format}: tree {added}");

            for (path, body) in [
                ("project/src/a.rs", "fn a() {}\n"),
                ("project/src/a.rs", "no line end"),
                ("project/a.longextension1", ""),
            ] {
                let added = renderer.file(path, body, None).len() - path.len() - body.len();
                assert!(added as u64 <= overhead.file, "{format}: file {added}");
            }
            // A marker is what the estimate counts for a file that is skipped.
            let marker = "[BINARY OR NON-UTF8 FILE - CONTENT SKIPPED]";
            let skipped = renderer.file("project/a.png", marker, Some(&SkipReason::Binary));
            let estimated = "project/a.png".len() + marker.len() + overhead.file as usize;
            assert!(skipped.len() <= estimated, "{format}: skipped file");
        }
    }
}
