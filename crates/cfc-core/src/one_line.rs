//! A text on one line: the one place that knows which characters do not belong
//! into a line that stands for something, and how they are shown instead.
//!
//! A document, the list of a plan and a message for a person are made of lines,
//! and what is written into them comes from elsewhere: the name of a file may
//! hold every character but `/` and NUL, a time is a text a caller gives. Written
//! as it is, a line feed in it makes two lines of one, the second of which reads
//! like an entry that is not there; an escape sequence does to a terminal
//! whatever it says; a character that turns the direction of the text around
//! shows a name as another one (`gnp.exe` for `exe.png`).
//!
//! [`breaks_a_line`] is the one definition of those characters. There are two
//! ways to show them, for two kinds of text:
//!
//! - [`on_one_line`] escapes them, so that a reader sees what the text holds: for
//!   names and paths (the tree, the path that heads a block of the plain format,
//!   the lines `cfc` writes for a person).
//! - [`spaced_on_one_line`] puts a space in their place: for the time a header
//!   names, which is a text to read and no name of anything.

use std::borrow::Cow;

/// `text` on one line, whatever it holds: the one rule by which a name or a path
/// is written where a line stands for an entry (an entry of the tree, the line of
/// a file in the plain format, a line of `cfc plan`).
///
/// A file name may hold a line end or any other control character (every byte but
/// `/` and NUL is allowed in one). Written as it is, such a name breaks its line
/// in two, the second of which looks like an entry that is not there; an escape
/// sequence in a name does to a terminal whatever it says; a character that
/// changes the direction of the text shows the name as another one. So these
/// characters are shown the way Rust writes them in a string: a line feed as
/// `\n`, a carriage return as `\r`, a tab as `\t`, any other by its number
/// (`\u{1b}`, `\u{2028}`, `\u{202e}`). They are the control characters, the two
/// characters Unicode has for the end of a line (U+2028, U+2029) and the ones
/// that embed, override or isolate a direction (U+202A to U+202E, U+2066 to
/// U+2069). Every other character is shown as it is, a backslash included.
///
/// So the line is for a reader and cannot be turned back into the text: `a\nb`
/// is what a name with a line feed and a name with a backslash and an `n` both
/// look like. Whoever needs the path itself takes it from the report of a run
/// (the JSON of the tools), which is untouched by this.
///
/// A text without such a character is returned as it is, borrowed.
///
/// ```
/// assert_eq!(cfc_core::on_one_line("src/main.rs"), "src/main.rs");
/// assert_eq!(cfc_core::on_one_line("sub/new\nline.txt"), "sub/new\\nline.txt");
/// ```
pub fn on_one_line(text: &str) -> Cow<'_, str> {
    if is_plain(text.as_bytes()) || !text.contains(breaks_a_line) {
        return Cow::Borrowed(text);
    }
    let mut shown = String::with_capacity(text.len() + 8);
    for character in text.chars() {
        match breaks_a_line(character) {
            true => push_escaped(&mut shown, character),
            false => shown.push(character),
        }
    }
    Cow::Owned(shown)
}

/// `text` on one line, with a space for every character that does not belong
/// into a line ([`breaks_a_line`]): for a text that is read and names nothing,
/// where what the character was does not matter.
pub(crate) fn spaced_on_one_line(text: &str) -> Cow<'_, str> {
    if is_plain(text.as_bytes()) || !text.contains(breaks_a_line) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(text.replace(breaks_a_line, " "))
}

/// `true` if `text` is made of printable ASCII characters and nothing else, as
/// nearly every name is: it is shown as it is, and there is nothing to decode to
/// know that. (The trees of large projects have a hundred thousand names.)
pub(crate) fn is_plain(text: &[u8]) -> bool {
    text.iter().all(|byte| (0x20..0x7f).contains(byte))
}

/// `true` for a character that must not be written into a line as it is: a
/// control character, one of the separators of lines and paragraphs, or one that
/// changes the direction in which the text around it is shown (the embeddings,
/// overrides and isolates of the bidirectional algorithm).
fn breaks_a_line(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

/// Adds `character`, one that breaks a line, to `shown` in its escaped form:
/// `\n`, `\r` and `\t` for the three that have a short one, the number for the
/// others (`\u{1b}`).
fn push_escaped(shown: &mut String, character: char) {
    match character {
        '\n' | '\r' | '\t' => shown.extend(character.escape_default()),
        other => shown.extend(other.escape_unicode()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both ways of showing a text agree on which characters they show
    /// otherwise, and leave every other text as it is, without copying it.
    #[test]
    fn a_character_that_breaks_a_line_is_escaped_or_a_space() {
        for (text, escaped, spaced) in [
            ("new\nline", "new\\nline", "new line"),
            ("a\r\nb\tc", "a\\r\\nb\\tc", "a  b c"),
            ("esc\u{1b}[2J", "esc\\u{1b}[2J", "esc [2J"),
            ("nul\u{0}del\u{7f}", "nul\\u{0}del\\u{7f}", "nul del "),
            ("c1\u{85}", "c1\\u{85}", "c1 "),
            ("ls\u{2028}ps\u{2029}", "ls\\u{2028}ps\\u{2029}", "ls ps "),
            // The name that reads `gnp.exe` where the direction is obeyed.
            ("\u{202e}gnp.exe", "\\u{202e}gnp.exe", " gnp.exe"),
            (
                "\u{202a}\u{202b}\u{202c}\u{202d}",
                "\\u{202a}\\u{202b}\\u{202c}\\u{202d}",
                "    ",
            ),
            (
                "\u{2066}\u{2067}\u{2068}\u{2069}",
                "\\u{2066}\\u{2067}\\u{2068}\\u{2069}",
                "    ",
            ),
        ] {
            assert_eq!(on_one_line(text), escaped, "{text:?}");
            assert_eq!(spaced_on_one_line(text), spaced, "{text:?}");
        }
        for unchanged in [
            "",
            "plain.txt",
            "back\\slash",
            "späce and ünicode 📄.txt",
            // Their neighbours, and marks that change no direction of others.
            "\u{2027}\u{202f}\u{2065}\u{206a}",
            "\u{200e}\u{200f}",
        ] {
            assert!(matches!(on_one_line(unchanged), Cow::Borrowed(text) if text == unchanged));
            assert!(
                matches!(spaced_on_one_line(unchanged), Cow::Borrowed(text) if text == unchanged)
            );
        }
    }
}
