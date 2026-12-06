//! The token count of a text that is never in memory as a whole:
//! [`TokenCountingWriter`].
//!
//! Nothing about the count is decided here. The text is cut where the count of a
//! whole text cuts it (`split_point`, with the same piece size), a piece is counted by
//! the same counter (`cl100k::Counter`), on as many threads (`workers_for`); this
//! module only finds the cuts in a text that arrives in parts.

use super::{cl100k, split_point, workers_for, PIECE_SIZE};
use crate::CancellationToken;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

/// How much of a write is looked at in one go. A write may hand over any amount of
/// text; taken in steps of this size, what waits for its cut stays about one piece
/// long, and little is moved when a piece is cut off.
const STEP_SIZE: usize = 64 * 1024;

/// A writer that counts the tokens (`cl100k_base`) of the text written through it,
/// and passes the bytes on to the writer it wraps.
///
/// The count is that of [`count_tokens`](super::count_tokens) for the whole text,
/// exactly, however the text is divided among the calls of `write` (a call may end
/// inside a character). The text is never held as a whole: it is counted piece by
/// piece (about a megabyte each, cut where `count_tokens` cuts) while it passes, on
/// threads of the writer's own, which hold a bounded number of pieces. Only a text
/// without a place to cut it (a single line of any length) is kept until its end, as
/// `count_tokens` counts such a text in one piece.
///
/// So a document can be streamed into a file and counted on the way:
///
/// ```
/// use cfc_core::token_counter::{count_tokens, TokenCountingWriter};
/// use cfc_core::CancellationToken;
/// use std::io::Write;
///
/// # fn main() -> std::io::Result<()> {
/// let cancel = CancellationToken::new();
/// let mut file = Vec::new(); // any `io::Write`: a file, a socket, `io::sink()`
/// let mut writer = TokenCountingWriter::new(&mut file, &cancel);
/// writer.write_all(b"fn main() {\n")?;
/// writer.write_all(b"    println!(\"hello\");\n}\n")?;
/// let tokens = writer.finish()?;
///
/// let text = std::str::from_utf8(&file).unwrap();
/// assert_eq!(tokens, count_tokens(text, &cancel));
/// # Ok(())
/// # }
/// ```
///
/// Bytes that are not UTF-8 are no text: the write that brings them fails with
/// [`io::ErrorKind::InvalidData`], after the bytes have gone to the inner writer.
///
/// Once the token is cancelled nothing is counted any more and
/// [`finish`](Self::finish) returns `None`; the bytes are still passed on, for the
/// caller to decide what becomes of the writing.
pub struct TokenCountingWriter<W> {
    inner: W,
    cancel: CancellationToken,
    piece_size: usize,
    /// How many threads count, the writing one included.
    workers: usize,
    /// The text that has arrived and is not counted yet: less than a piece, or a
    /// text that cannot be cut so far.
    pending: String,
    /// How far `pending` has been searched for a place to cut it.
    searched: usize,
    /// The first bytes of a character whose rest has not arrived yet.
    partial: Vec<u8>,
    /// The threads that count, once there is a piece for them.
    pool: Option<Pool>,
    /// Counts on the writing thread: the last piece, and all of them where one
    /// thread is all there is.
    counter: Option<cl100k::Counter>,
    /// What the writing thread has counted itself.
    counted_here: usize,
    /// A count on the writing thread was cancelled.
    incomplete: bool,
}

impl<W: io::Write> TokenCountingWriter<W> {
    /// A writer in front of `inner`. `cancel` ends the count early, as it ends
    /// [`count_tokens`](super::count_tokens); the writer keeps a clone of it.
    pub fn new(inner: W, cancel: &CancellationToken) -> Self {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self::with(inner, cancel, PIECE_SIZE, workers_for(cores))
    }

    fn with(inner: W, cancel: &CancellationToken, piece_size: usize, workers: usize) -> Self {
        Self {
            inner,
            cancel: cancel.clone(),
            piece_size,
            workers,
            pending: String::new(),
            searched: 0,
            partial: Vec::new(),
            pool: None,
            counter: None,
            counted_here: 0,
            incomplete: false,
        }
    }

    /// Ends the text and returns the number of its tokens, or `None` if the token
    /// was cancelled before the count was complete. Waits for the threads that are
    /// still counting. The inner writer is not flushed: flush before, or flush it
    /// yourself.
    ///
    /// Fails with [`io::ErrorKind::InvalidData`] if the text ends inside a
    /// character.
    pub fn finish(mut self) -> io::Result<Option<usize>> {
        if !self.partial.is_empty() && !self.cancel.is_cancelled() {
            return Err(not_utf8());
        }
        // What is left is the last piece, as it is for a text that is counted as a
        // whole.
        let rest = std::mem::take(&mut self.pending);
        if !rest.is_empty() {
            self.count_here(&rest);
        }
        let counted_by_the_pool = match self.pool.take() {
            Some(pool) => pool.finish(),
            None => Some(0),
        };
        let complete = !self.incomplete && !self.cancel.is_cancelled();
        Ok(counted_by_the_pool
            .filter(|_| complete)
            .map(|counted| counted + self.counted_here))
    }

    /// Takes over a part of the text.
    fn take(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.cancel.is_cancelled() {
            // Nobody waits for the count: nothing is kept for it.
            self.pending = String::new();
            self.partial.clear();
            return Ok(());
        }
        for step in bytes.chunks(STEP_SIZE) {
            self.append(step)?;
            self.cut();
        }
        Ok(())
    }

    /// Appends `bytes` to the text that waits for its cut. A character that is not
    /// complete yet waits in `partial` for the bytes that follow.
    fn append(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !self.partial.is_empty() {
            let Some((&byte, rest)) = bytes.split_first() else {
                return Ok(());
            };
            self.partial.push(byte);
            bytes = rest;
            match std::str::from_utf8(&self.partial) {
                Ok(character) => {
                    self.pending.push_str(character);
                    self.partial.clear();
                }
                Err(error) if error.error_len().is_some() => return Err(not_utf8()),
                // Still not the whole character.
                Err(_) => {}
            }
        }
        match std::str::from_utf8(bytes) {
            Ok(text) => self.pending.push_str(text),
            Err(error) if error.error_len().is_some() => return Err(not_utf8()),
            // The bytes end inside a character.
            Err(error) => {
                let (text, beginning) = bytes.split_at(error.valid_up_to());
                self.pending
                    .push_str(std::str::from_utf8(text).map_err(|_| not_utf8())?);
                self.partial.extend_from_slice(beginning);
            }
        }
        Ok(())
    }

    /// Cuts off the pieces that are complete, as `pieces` cuts a whole text: a piece
    /// ends at the first place after `piece_size` bytes where a text may be cut.
    fn cut(&mut self) {
        while self.pending.len() > self.piece_size {
            // What has been searched holds no place to cut; whether the line feed it
            // may end with is one shows only now (`split_point` begins a byte early).
            let from = self.piece_size.max(self.searched);
            let Some(end) = split_point(&self.pending, from) else {
                self.searched = self.pending.len();
                return;
            };
            // What follows the cut moves into a buffer of a piece that has been
            // counted, if there is one: the same few buffers go round.
            let mut rest = self
                .pool
                .as_ref()
                .and_then(Pool::used_buffer)
                .unwrap_or_default();
            rest.push_str(&self.pending[end..]);
            self.pending.truncate(end);
            let piece = std::mem::replace(&mut self.pending, rest);
            self.searched = 0;
            self.count(piece);
        }
    }

    /// Has `piece` counted: by the pool, or here if there is none.
    fn count(&mut self, piece: String) {
        if self.pool.is_none() && self.workers > 1 {
            self.pool = Pool::start(self.workers - 1, &self.cancel);
            // If no thread could be started, the writing thread is all there is.
            if self.pool.is_none() {
                self.workers = 1;
            }
        }
        match &self.pool {
            Some(pool) => pool.count(piece),
            None => self.count_here(&piece),
        }
    }

    fn count_here(&mut self, piece: &str) {
        let cancel = &self.cancel;
        let counter = self.counter.get_or_insert_with(cl100k::Counter::new);
        match counter.count(piece, || cancel.is_cancelled()) {
            Some(tokens) => self.counted_here += tokens,
            None => self.incomplete = true,
        }
    }
}

impl<W: io::Write> io::Write for TokenCountingWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(bytes)?;
        self.take(&bytes[..written])?;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn not_utf8() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the text is not valid UTF-8: its tokens cannot be counted",
    )
}

/// The threads that count the pieces of a [`TokenCountingWriter`].
///
/// A piece waits in a queue of bounded length, so a writer that is faster than the
/// count waits for it instead of piling the text up. The buffer of a piece that has
/// been counted comes back to the writer, which fills it with the text of a later
/// piece: the count allocates as many buffers as are on their way at a time, not one
/// per piece.
struct Pool {
    pieces: SyncSender<String>,
    used_buffers: Receiver<String>,
    threads: Vec<JoinHandle<()>>,
    counted: Arc<Counted>,
}

/// What the threads of a [`Pool`] have counted.
#[derive(Default)]
struct Counted {
    tokens: AtomicUsize,
    /// A piece was not counted to its end: the count was cancelled.
    incomplete: AtomicBool,
}

impl Pool {
    /// Starts up to `threads` threads. `None` if not one of them could be started.
    fn start(threads: usize, cancel: &CancellationToken) -> Option<Self> {
        let (pieces, queue) = sync_channel::<String>(threads);
        let queue = Arc::new(Mutex::new(queue));
        let (used, used_buffers) = channel::<String>();
        let counted = Arc::new(Counted::default());
        let threads: Vec<JoinHandle<()>> = (0..threads)
            .filter_map(|_| {
                let (queue, counted, cancel) = (queue.clone(), counted.clone(), cancel.clone());
                let used = used.clone();
                std::thread::Builder::new()
                    .name("cfc-token-count".to_string())
                    .spawn(move || count_pieces_of(&queue, &used, &counted, &cancel))
                    .ok()
            })
            .collect();
        (!threads.is_empty()).then_some(Self {
            pieces,
            used_buffers,
            threads,
            counted,
        })
    }

    /// The buffer of a piece that has been counted, empty, if one has come back.
    fn used_buffer(&self) -> Option<String> {
        self.used_buffers.try_recv().ok()
    }

    /// Queues `piece`; waits while the queue is full.
    fn count(&self, piece: String) {
        // Refused only if every thread has ended, which they do not while the queue
        // is open unless they panicked: `finish` passes that on.
        if self.pieces.send(piece).is_err() {
            self.counted.incomplete.store(true, Ordering::SeqCst);
        }
    }

    /// Waits for the threads and returns what they counted, or `None` if a piece
    /// was not counted to its end. A panic of a thread is passed on, as a count on
    /// scoped threads passes it on.
    fn finish(self) -> Option<usize> {
        let Self {
            pieces,
            used_buffers,
            threads,
            counted,
        } = self;
        drop(pieces);
        drop(used_buffers);
        for thread in threads {
            if let Err(panic) = thread.join() {
                std::panic::resume_unwind(panic);
            }
        }
        (!counted.incomplete.load(Ordering::SeqCst)).then(|| counted.tokens.load(Ordering::SeqCst))
    }
}

/// The work of a thread of a [`Pool`]: counts pieces until the queue is closed. Once
/// the count is cancelled the pieces are still taken (the writer must not wait
/// for room in the queue for ever) and no longer counted to their end.
fn count_pieces_of(
    queue: &Mutex<Receiver<String>>,
    used: &Sender<String>,
    counted: &Counted,
    cancel: &CancellationToken,
) {
    let mut counter = cl100k::Counter::new();
    loop {
        // The lock is held while waiting for a piece, not while counting it.
        let piece = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
        let Ok(mut piece) = piece else {
            return;
        };
        match counter.count(&piece, || cancel.is_cancelled()) {
            Some(tokens) => {
                counted.tokens.fetch_add(tokens, Ordering::SeqCst);
            }
            None => counted.incomplete.store(true, Ordering::SeqCst),
        }
        // Back to the writer, for the text of a later piece. Nobody takes it once
        // the writer is gone, which is as well.
        piece.clear();
        let _ = used.send(piece);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{count_tokens, pieces};
    use super::*;
    use proptest::prelude::*;
    use std::io::Write;
    use tiktoken_rs::cl100k_base_singleton;

    /// The reference: the count of `tiktoken` for the text as a whole.
    fn count_whole(text: &str) -> usize {
        cl100k_base_singleton()
            .encode_with_special_tokens(text)
            .len()
    }

    /// The count of a writer that is handed `text` in the given parts.
    fn count_written<'a>(
        parts: impl IntoIterator<Item = &'a [u8]>,
        piece_size: usize,
        workers: usize,
    ) -> io::Result<Option<usize>> {
        let cancel = CancellationToken::new();
        let mut writer = TokenCountingWriter::with(io::sink(), &cancel, piece_size, workers);
        for part in parts {
            writer.write_all(part)?;
        }
        writer.finish()
    }

    /// `bytes` cut at `cuts` (any positions, in any order, also inside a character).
    fn parts_at<'a>(bytes: &'a [u8], cuts: &[usize]) -> Vec<&'a [u8]> {
        let mut cuts: Vec<usize> = cuts.iter().map(|cut| cut % (bytes.len() + 1)).collect();
        cuts.push(bytes.len());
        cuts.sort_unstable();
        let mut parts = Vec::new();
        let mut start = 0;
        for cut in cuts {
            parts.push(&bytes[start..cut]);
            start = cut;
        }
        parts
    }

    #[test]
    fn counts_what_is_written_and_passes_it_on() {
        let cancel = CancellationToken::new();
        let mut written = Vec::new();
        let mut writer = TokenCountingWriter::new(&mut written, &cancel);
        writer.write_all(b"hello ").unwrap();
        writer.write_all(b"world<|endoftext|>").unwrap();
        writer.flush().unwrap();
        assert_eq!(writer.finish().unwrap(), Some(3));
        assert_eq!(written, b"hello world<|endoftext|>");

        let nothing = TokenCountingWriter::new(io::sink(), &cancel);
        assert_eq!(nothing.finish().unwrap(), Some(0));
    }

    /// The cuts are those of `pieces`, so the counts are the same by construction;
    /// this shows it for a text of many pieces, written in parts of every size.
    #[test]
    fn a_long_text_is_counted_like_the_text_as_a_whole() {
        let source = include_str!("writer.rs");
        let text = source.repeat(60);
        let whole = count_whole(&text);
        assert!(pieces(&text, 64 * 1024).len() > 10);
        assert_eq!(count_tokens(&text, &CancellationToken::new()), Some(whole));

        for workers in [1, 2, 8] {
            for part_size in [1 << 20, 64 * 1024 + 1, 4096, 7] {
                let counted = count_written(text.as_bytes().chunks(part_size), 64 * 1024, workers);
                assert_eq!(
                    counted.unwrap(),
                    Some(whole),
                    "{workers} threads, parts of {part_size} bytes"
                );
            }
        }
        // With the pieces of a megabyte that a writer cuts otherwise.
        let cancel = CancellationToken::new();
        let mut writer = TokenCountingWriter::new(io::sink(), &cancel);
        writer.write_all(text.as_bytes()).unwrap();
        assert_eq!(writer.finish().unwrap(), Some(whole));
    }

    #[test]
    fn a_write_may_end_anywhere_also_inside_a_character() {
        let texts = [
            "a \n\n  \nb\n \n\t\nc \r\n\r\nd\n",
            "end.\n<|endoftext|>\n<|endoftext|>next\n  <|endoftext|>\n",
            "it's\n'll\n12345\n ünïcödé\n日本語\n🙂\n\u{a0}\nnbsp\n\u{2028}separator\n",
            "äöü\näöü\nx",
            "\n\n\n\nleading\ntrailing   \n   \n",
        ];
        for text in texts {
            let (bytes, whole) = (text.as_bytes(), count_whole(text));
            for piece_size in [1, 2, 3, 5, 8, 1000] {
                // Two parts, cut at every byte; and one byte at a time.
                for cut in 0..=bytes.len() {
                    let (head, tail) = bytes.split_at(cut);
                    assert_eq!(
                        count_written([head, tail], piece_size, 2).unwrap(),
                        Some(whole),
                        "{text:?} cut at {cut}, pieces of {piece_size}"
                    );
                }
                assert_eq!(
                    count_written(bytes.chunks(1), piece_size, 1).unwrap(),
                    Some(whole),
                    "{text:?} byte by byte, pieces of {piece_size}"
                );
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(400))]

        /// Text made of everything the encoding tells apart, written in parts that
        /// end at any byte: the count is that of the text as a whole, by
        /// `count_tokens` and by the reference.
        #[test]
        fn any_division_into_writes_counts_like_the_whole(
            fragments in prop::collection::vec(
                prop_oneof![
                    Just("\n"), Just("\n"), Just("\r\n"), Just(" "), Just("  "), Just("\t"),
                    Just("word"), Just("Über"), Just("x"), Just("42"), Just("1234567"),
                    Just(";"), Just("});"), Just("'s"), Just("'"), Just("\""), Just("//"),
                    Just("<|endoftext|>"), Just("<|"), Just("|>"), Just("日本"), Just("🙂"),
                    Just("\u{a0}"), Just("\u{2028}"), Just("\u{b}"), Just("_"), Just("."),
                ],
                0..60,
            ),
            cuts in prop::collection::vec(any::<usize>(), 0..12),
            piece_size in 1usize..24,
            workers in 1usize..4,
        ) {
            let text = fragments.concat();
            let whole = count_tokens(&text, &CancellationToken::new());
            prop_assert_eq!(whole, Some(count_whole(&text)));
            let parts = parts_at(text.as_bytes(), &cuts);
            prop_assert_eq!(count_written(parts, piece_size, workers).unwrap(), whole);
        }

        /// Any characters at all, in any division.
        #[test]
        fn any_text_in_any_division_counts_like_the_whole(
            text in any::<String>(),
            cuts in prop::collection::vec(any::<usize>(), 0..6),
            piece_size in 1usize..16,
        ) {
            let whole = count_tokens(&text, &CancellationToken::new());
            let parts = parts_at(text.as_bytes(), &cuts);
            prop_assert_eq!(count_written(parts, piece_size, 2).unwrap(), whole);
        }
    }

    #[test]
    fn bytes_that_are_no_text_are_refused() {
        let refused = |parts: &[&[u8]]| {
            let error = count_written(parts.iter().copied(), 4, 2).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{parts:?}");
        };
        refused(&[b"text \xff more"]);
        // The beginning of a character, followed by something else.
        refused(&[b"a\xc3", b"(b"]);
        refused(&[b"a\xf0\x9f", b"\x99", b"x"]);
        // A text that ends inside a character.
        refused(&[b"a\xc3"]);
        refused(&["🙂".as_bytes().split_at(3).0]);
    }

    #[test]
    fn the_inner_writer_decides_how_much_is_written() {
        /// Takes three bytes at a time.
        struct Slow(Vec<u8>);
        impl io::Write for Slow {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let taken = bytes.len().min(3);
                self.0.extend_from_slice(&bytes[..taken]);
                Ok(taken)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let text = "zwölf Wörter\nüber Größe\n🙂 und mehr\n";
        let cancel = CancellationToken::new();
        let mut slow = Slow(Vec::new());
        let mut writer = TokenCountingWriter::with(&mut slow, &cancel, 4, 2);
        assert_eq!(writer.write(text.as_bytes()).unwrap(), 3);
        writer.write_all(&text.as_bytes()[3..]).unwrap();
        assert_eq!(writer.finish().unwrap(), Some(count_whole(text)));
        assert_eq!(slow.0, text.as_bytes());

        /// Refuses everything.
        struct Full;
        impl io::Write for Full {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("full"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut writer = TokenCountingWriter::new(Full, &cancel);
        assert_eq!(writer.write(b"text").unwrap_err().to_string(), "full");
    }

    #[test]
    fn a_cancelled_count_has_no_result_and_keeps_nothing() {
        for workers in [1, 4] {
            let cancel = CancellationToken::new();
            let mut written = Vec::new();
            let mut writer = TokenCountingWriter::with(&mut written, &cancel, 8, workers);
            writer.write_all(b"one\ntwo\nthree\nfour\nfive\n").unwrap();
            cancel.cancel();
            // The bytes still go where they were to go; also half a character.
            writer.write_all(b"six\nseven\neight\n\xc3").unwrap();
            assert!(writer.pending.is_empty() && writer.partial.is_empty());
            assert_eq!(writer.finish().unwrap(), None, "{workers} threads");
            assert!(written.ends_with(b"eight\n\xc3"));
        }
    }

    /// The writer waits for the count when the count is slower, and a count that is
    /// cancelled still takes what the writer hands over: neither side waits for ever.
    #[test]
    fn many_pieces_pass_a_short_queue() {
        let text = "line of text\n".repeat(20_000);
        let whole = count_whole(&text);
        assert_eq!(
            count_written([text.as_bytes()], 16, 2).unwrap(),
            Some(whole)
        );

        let cancel = CancellationToken::new();
        let mut writer = TokenCountingWriter::with(io::sink(), &cancel, 16, 2);
        writer.write_all(&text.as_bytes()[..100_000]).unwrap();
        cancel.cancel();
        writer.write_all(&text.as_bytes()[100_000..]).unwrap();
        assert_eq!(writer.finish().unwrap(), None);
    }

    #[test]
    fn a_text_without_a_place_to_cut_is_one_piece() {
        // A single line: kept until its end, and searched once, not again and again.
        let line = "word ".repeat(40_000);
        let cancel = CancellationToken::new();
        let mut writer = TokenCountingWriter::with(io::sink(), &cancel, 1024, 2);
        for part in line.as_bytes().chunks(1000) {
            writer.write_all(part).unwrap();
            if writer.pending.len() > 1024 {
                assert_eq!(writer.searched, writer.pending.len());
            }
        }
        assert!(writer.pool.is_none());
        assert_eq!(writer.finish().unwrap(), Some(count_whole(&line)));
    }
}
