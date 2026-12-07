//! Counts the tokens of a text.
//!
//! The count is the one of the `cl100k_base` encoding, special tokens included (see
//! `cl100k`, which knows the encoding; this module shares the work out). The
//! encoder is built once per process and the text is only borrowed.
//!
//! A long text is counted in pieces, on several threads. This changes nothing about
//! the result (see `pieces`). The count is cancellable: the cancellation token is
//! asked before every piece and many times within one, so a count nobody waits
//! for any more ends within milliseconds instead of running through the whole text.
//!
//! A text that is never in memory as a whole (a document that is streamed into a
//! file) is counted while it is written: [`TokenCountingWriter`], which cuts the text
//! by the same rule and so counts the same.

mod cl100k;
mod writer;

#[cfg(feature = "tokio")]
pub use crate::tokio_api::count_tokens_async;
pub use writer::TokenCountingWriter;

use crate::CancellationToken;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// About how much text a thread takes at a time. Small enough that the threads end
/// together, large enough that sharing the work out costs nothing.
const PIECE_SIZE: usize = 1024 * 1024;

/// The most threads a count uses.
///
/// The threads share nothing but the text, so the count scales with them: measured
/// for the sources of VS Code, 330 MB (on 12 performance and 4 efficiency cores), 1
/// thread takes 4.0 s, 2 take 2.2 s, 4 take 1.0 s, 8 take 0.5 s and 16 take 0.4 s. Beyond
/// eight threads there is little left to gain, a count of that size is the rare
/// case, and what the count takes is missing elsewhere: the application reads files
/// and searches on all cores as well.
const MAX_WORKERS: usize = 8;

/// How many threads a count uses on a machine with `cores` cores: half of them, so
/// that the rest of the application keeps running, and at most [`MAX_WORKERS`].
fn workers_for(cores: usize) -> usize {
    (cores / 2).clamp(1, MAX_WORKERS)
}

/// Builds the encoder, which the first count would otherwise wait for (about 0.2 s).
/// Blocks for that time; has nothing to do once the encoder exists.
pub fn prepare() {
    cl100k::prepare();
}

/// Counts the tokens of `text`.
///
/// Returns `None` if `cancel` was cancelled before the count was complete. Blocks
/// for the time the count takes (roughly 10 ms per megabyte on one thread), so it
/// must not be called on the async runtime.
pub fn count_tokens(text: &str, cancel: &CancellationToken) -> Option<usize> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    count_pieces(
        &pieces(text, PIECE_SIZE),
        workers_for(cores),
        cancel,
        || {
            let mut counter = cl100k::Counter::new();
            move |piece: &str| counter.count(piece, || cancel.is_cancelled())
        },
    )
}

/// Counts one text after the other on the thread it is on, with one working memory
/// for all of them: for many short texts (the blocks of the files of a document
/// that has to fit a budget), where [`count_tokens`] would set up a counter per
/// text. The count of a text is the one [`count_tokens`] returns for it.
pub(crate) struct TextCounter(cl100k::Counter);

impl TextCounter {
    pub(crate) fn new() -> Self {
        Self(cl100k::Counter::new())
    }

    /// The tokens of `text`; `None` if `cancel` was cancelled before the count was
    /// complete.
    pub(crate) fn count(&mut self, text: &str, cancel: &CancellationToken) -> Option<usize> {
        if cancel.is_cancelled() {
            return None;
        }
        self.0.count(text, || cancel.is_cancelled())
    }
}

/// No text of `bytes` bytes has fewer tokens than this: a token stands for at most
/// as many bytes as the longest token of the vocabulary has. What a text holds
/// makes no difference, so the bound is known before the text is read.
pub(crate) fn fewest_tokens_of(bytes: u64) -> u64 {
    bytes.div_ceil(cl100k::LONGEST_TOKEN as u64)
}

/// Adds up the counts of `pieces` on up to `workers` threads, or returns `None` once
/// `cancel` is cancelled.
///
/// Each thread counts with a counter of its own, made by `new_counter`. It looks at
/// the token before it takes a piece; a counter that notices the cancellation within
/// a piece returns `None` for it.
fn count_pieces<C>(
    pieces: &[&str],
    workers: usize,
    cancel: &CancellationToken,
    new_counter: impl Fn() -> C + Sync,
) -> Option<usize>
where
    C: FnMut(&str) -> Option<usize>,
{
    let next = AtomicUsize::new(0);
    let total = AtomicUsize::new(0);
    let incomplete = AtomicBool::new(false);
    let work = || {
        let mut count = new_counter();
        while !cancel.is_cancelled() {
            let Some(piece) = pieces.get(next.fetch_add(1, Ordering::SeqCst)) else {
                return;
            };
            let Some(tokens) = count(piece) else {
                break;
            };
            total.fetch_add(tokens, Ordering::SeqCst);
        }
        incomplete.store(true, Ordering::SeqCst);
    };

    let helpers = workers.min(pieces.len()).saturating_sub(1);
    if helpers == 0 {
        work();
    } else {
        std::thread::scope(|scope| {
            for _ in 0..helpers {
                scope.spawn(work);
            }
            work();
        });
    }

    let complete = !incomplete.into_inner() && !cancel.is_cancelled();
    complete.then(|| total.into_inner())
}

/// Splits `text` into consecutive pieces of about `piece_size` bytes whose token
/// counts add up to the count of the whole text.
///
/// The encoding first cuts a text into words (runs of letters, of digits, of
/// punctuation with the line ends that follow, of whitespace) and then encodes each
/// word by itself, so a text may be cut wherever such a word ends in any case. That
/// is true right after a line end that is followed by something other than
/// whitespace: no word reaches across that place, and the words before it do not
/// depend on what follows it. A piece therefore ends at the first such place after
/// `piece_size` bytes; a text without one (a single long line) stays in one piece.
///
/// A line is therefore never divided, however long it is: a line of 20 MiB is one
/// piece, counted by one thread (in about 0.25 s, and cancellable like any other
/// piece). Cutting inside a line would need the places where the encoding ends a word
/// there, which only the encoding itself can tell, by going through the line.
fn pieces(text: &str, piece_size: usize) -> Vec<&str> {
    let mut pieces = Vec::with_capacity(text.len() / piece_size.max(1) + 1);
    let mut rest = text;
    while rest.len() > piece_size {
        let Some(end) = split_point(rest, piece_size) else {
            break;
        };
        let (piece, tail) = rest.split_at(end);
        pieces.push(piece);
        rest = tail;
    }
    if !rest.is_empty() {
        pieces.push(rest);
    }
    pieces
}

/// The first place at or after byte `from` where `text` may be cut: behind a line
/// feed, in front of a character that is not whitespace. `None` if there is none
/// before the end of the text.
fn split_point(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    // The byte before the cut is the line feed, so the search starts one earlier.
    let mut search = from.saturating_sub(1);
    loop {
        let line_feed = search + bytes.get(search..)?.iter().position(|&b| b == b'\n')?;
        // A line feed is a character of its own, so this is a character boundary.
        let after = line_feed + 1;
        let next = text[after..].chars().next()?;
        if !next.is_whitespace() {
            return Some(after);
        }
        search = after;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use tiktoken_rs::cl100k_base_singleton;

    /// The reference: the count of `tiktoken` for the text as a whole.
    fn count_whole(text: &str) -> usize {
        cl100k_base_singleton()
            .encode_with_special_tokens(text)
            .len()
    }

    /// The count of the reference for the pieces of the text, which shows that the
    /// text may be cut where it is cut, whatever counts the pieces.
    fn count_in_pieces(text: &str, piece_size: usize) -> usize {
        pieces(text, piece_size).into_iter().map(count_whole).sum()
    }

    /// What [`count_tokens`] does, with pieces of `piece_size`.
    fn count_tokens_in_pieces(text: &str, piece_size: usize, workers: usize) -> Option<usize> {
        count_pieces(
            &pieces(text, piece_size),
            workers,
            &CancellationToken::new(),
            || {
                let mut counter = cl100k::Counter::new();
                move |piece: &str| counter.count(piece, || false)
            },
        )
    }

    #[test]
    fn counts_the_tokens_of_a_text() {
        let never = CancellationToken::new();
        assert_eq!(count_tokens("", &never), Some(0));
        assert_eq!(count_tokens("hello world", &never), Some(2));
        // Special tokens count as the one token they are.
        assert_eq!(count_tokens("<|endoftext|>", &never), Some(1));
    }

    #[test]
    fn a_text_has_at_least_the_tokens_its_size_tells() {
        assert_eq!(fewest_tokens_of(0), 0);
        assert_eq!(fewest_tokens_of(1), 1);
        assert_eq!(fewest_tokens_of(128), 1);
        assert_eq!(fewest_tokens_of(129), 2);
        let never = CancellationToken::new();
        for text in [
            " ".repeat(5000),
            "-".repeat(5000),
            "=".repeat(777),
            "\n".repeat(3000),
            "a".repeat(4000),
            "<|endoftext|>".repeat(100),
            include_str!("token_counter.rs").to_string(),
        ] {
            let tokens = count_tokens(&text, &never).unwrap() as u64;
            assert!(
                tokens >= fewest_tokens_of(text.len() as u64),
                "{:?}",
                &text[..8]
            );
        }
    }

    #[test]
    fn pieces_are_the_text_cut_behind_line_feeds() {
        let text = "one\ntwo\n\n  three\nfour";
        assert_eq!(pieces(text, 1), vec!["one\n", "two\n\n  three\n", "four"]);
        assert_eq!(pieces(text, 5), vec!["one\ntwo\n\n  three\n", "four"]);
        assert_eq!(pieces(text, 1000), vec![text]);
        assert_eq!(pieces("", 4), Vec::<&str>::new());
        // No place to cut: one piece, however long.
        assert_eq!(pieces("a long line without an end", 4).len(), 1);
        assert_eq!(pieces("ends with line feeds\n\n\n", 4).len(), 1);
        // A piece never ends inside a character.
        assert_eq!(pieces("äöü\näöü\nx", 2), vec!["äöü\n", "äöü\n", "x"]);
    }

    #[test]
    fn a_long_text_is_counted_like_the_text_as_a_whole() {
        let source = include_str!("token_counter.rs");
        let text = source.repeat(200);
        let pieces_of_text = pieces(&text, 64 * 1024);
        assert!(pieces_of_text.len() > 10);
        assert_eq!(pieces_of_text.concat(), text);

        let whole = count_whole(&text);
        assert_eq!(count_in_pieces(&text, 64 * 1024), whole);
        assert_eq!(count_tokens(&text, &CancellationToken::new()), Some(whole));
        for workers in [1, 3, 8] {
            assert_eq!(
                count_tokens_in_pieces(&text, 64 * 1024, workers),
                Some(whole),
                "{workers} threads"
            );
        }
    }

    #[test]
    fn whitespace_and_special_tokens_at_the_cuts_do_not_change_the_count() {
        let texts = [
            "a \n\n  \nb\n \n\t\nc \r\n\r\nd\n",
            "x;\n\n\ny = 1;\n}\n\n\n{\n",
            "end.\n<|endoftext|>\n<|endoftext|>next\n  <|endoftext|>\n",
            "tabs\t\n\tindented\n\u{a0}\nnbsp\n\u{2028}separator\n",
            "it's\n'll\n's\n12345\n67\n ünïcödé\n日本語\n🙂\n",
            "\n\n\n\nleading\n",
            "trailing   \n   \n",
        ];
        for text in texts {
            for piece_size in 1..text.len() {
                assert_eq!(
                    count_in_pieces(text, piece_size),
                    count_whole(text),
                    "{text:?} in pieces of {piece_size}"
                );
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]

        /// Text made of everything the encoding tells apart, with many line ends:
        /// wherever it is cut into pieces, the counts add up to the count of the whole.
        #[test]
        fn pieces_add_up_to_the_count_of_the_whole(
            parts in prop::collection::vec(
                prop_oneof![
                    Just("\n"), Just("\n"), Just("\r\n"), Just(" "), Just("  "), Just("\t"),
                    Just("word"), Just("Über"), Just("x"), Just("42"), Just("1234567"),
                    Just(";"), Just("});"), Just("'s"), Just("'"), Just("\""), Just("//"),
                    Just("<|endoftext|>"), Just("<|"), Just("|>"), Just("日本"), Just("🙂"),
                    Just("\u{a0}"), Just("\u{2028}"), Just("\u{b}"), Just("_"), Just("."),
                ],
                0..60,
            ),
            piece_size in 1usize..24,
        ) {
            let text = parts.concat();
            let cut = pieces(&text, piece_size);
            prop_assert_eq!(cut.concat(), text.clone());
            let whole = count_whole(&text);
            prop_assert_eq!(count_in_pieces(&text, piece_size), whole);
            prop_assert_eq!(count_tokens_in_pieces(&text, piece_size, 2), Some(whole));
            prop_assert_eq!(count_tokens(&text, &CancellationToken::new()), Some(whole));
        }
    }

    #[test]
    fn a_cancelled_count_has_no_result_and_counts_nothing() {
        let cancelled = CancellationToken::cancelled();
        let counted = AtomicUsize::new(0);
        let pieces = ["a\n"; 100];

        let result = count_pieces(&pieces, 4, &cancelled, || {
            |_: &str| {
                counted.fetch_add(1, Ordering::SeqCst);
                Some(1)
            }
        });

        assert_eq!(result, None);
        assert_eq!(counted.into_inner(), 0);
        assert_eq!(count_tokens("some text", &cancelled), None);
    }

    #[test]
    fn cancelling_stops_a_count_between_two_pieces() {
        for workers in [1, 4] {
            let cancel = CancellationToken::new();
            let counted = AtomicUsize::new(0);
            let pieces = ["a\n"; 1000];

            // The third piece is the one during which the count is cancelled.
            let result = count_pieces(&pieces, workers, &cancel, || {
                |_: &str| {
                    if counted.fetch_add(1, Ordering::SeqCst) == 2 {
                        cancel.cancel();
                    }
                    Some(1)
                }
            });

            assert_eq!(result, None);
            // Each thread finishes at most the piece it is working on.
            let counted = counted.into_inner();
            assert!(
                (3..3 + workers).contains(&counted),
                "{counted} pieces counted by {workers} threads"
            );
        }
    }

    #[test]
    fn a_count_uses_half_of_the_cores_within_its_bounds() {
        assert_eq!(workers_for(0), 1);
        assert_eq!(workers_for(1), 1);
        assert_eq!(workers_for(2), 1);
        assert_eq!(workers_for(4), 2);
        assert_eq!(workers_for(8), 4);
        assert_eq!(workers_for(16), 8);
        assert_eq!(workers_for(64), MAX_WORKERS);
    }

    #[test]
    fn pieces_are_counted_once_each_by_any_number_of_threads() {
        let pieces: Vec<&str> = (0..257).map(|_| "piece\n").collect();
        for workers in [0, 1, 2, 8, 1000] {
            let result = count_pieces(&pieces, workers, &CancellationToken::new(), || {
                |piece: &str| Some(piece.len())
            });
            assert_eq!(result, Some(257 * 6), "{workers} threads");
        }
        assert_eq!(
            count_pieces(&[], 8, &CancellationToken::new(), || |_: &str| Some(1)),
            Some(0)
        );
    }

    #[test]
    fn every_thread_counts_with_a_counter_of_its_own() {
        let pieces = ["a\n"; 1000];
        let counters = AtomicUsize::new(0);

        let result = count_pieces(&pieces, 4, &CancellationToken::new(), || {
            counters.fetch_add(1, Ordering::SeqCst);
            |_: &str| Some(1)
        });

        assert_eq!(result, Some(1000));
        assert_eq!(counters.into_inner(), 4);
    }

    #[test]
    fn a_piece_whose_count_was_cancelled_leaves_no_result() {
        for workers in [1, 4] {
            let pieces = ["a\n"; 100];
            let counted = AtomicUsize::new(0);

            // The third piece is the one whose counter notices the cancellation.
            let result = count_pieces(&pieces, workers, &CancellationToken::new(), || {
                |_: &str| (counted.fetch_add(1, Ordering::SeqCst) != 2).then_some(1)
            });

            assert_eq!(result, None, "{workers} threads");
        }
    }

    #[test]
    fn a_count_is_cancelled_within_a_piece() {
        // One line, so one piece, however long it is.
        let line = "word ".repeat(1024 * 1024);
        assert_eq!(pieces(&line, PIECE_SIZE).len(), 1);
        let cancel = CancellationToken::new();
        let looks = AtomicUsize::new(0);

        let result = count_pieces(&pieces(&line, PIECE_SIZE), 4, &cancel, || {
            let mut counter = cl100k::Counter::new();
            let (cancel, looks) = (&cancel, &looks);
            move |piece: &str| {
                counter.count(piece, || {
                    // Cancelled while the piece is being counted.
                    looks.fetch_add(1, Ordering::SeqCst);
                    cancel.cancel();
                    cancel.is_cancelled()
                })
            }
        });

        assert_eq!(result, None);
        assert_eq!(looks.into_inner(), 1);
    }
}
