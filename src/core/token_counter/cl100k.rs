//! The `cl100k_base` encoding, as far as counting its tokens needs it.
//!
//! The encoding works in three steps, and so does [`Counter`]:
//!
//! 1. The special tokens ([`SPECIAL_TOKENS`]) are taken out of the text; each is one
//!    token.
//! 2. The text between them is cut into words ([`WORD_PATTERNS`]).
//! 3. Each word is encoded by itself with the byte pair encoding of the vocabulary.
//!
//! The byte pair encoding is the one of the `bpe` crate, which encodes a word in
//! linear time; the vocabulary is that of `bpe-openai` (see `build.rs`). The word
//! splitter of `bpe-openai` is not used: it takes the memory its regex searches in
//! from a pool that all threads share, and that pool is what a count on several
//! threads then waits for (measured: no gain beyond 4 threads). Here every
//! [`Counter`] owns that memory, and the count scales with the threads.
//!
//! The reference for the result is `tiktoken`; the tests compare against it.

use std::sync::LazyLock;

use bpe::byte_pair_encoding::BytePairEncoding;
use memchr::memmem;
use regex_automata::meta::{Cache, Regex};
use regex_automata::{Anchored, Input};

/// The special tokens of the encoding. Each is counted as one token wherever it
/// occurs in a text.
const SPECIAL_TOKENS: [&str; 5] = [
    "<|endoftext|>",
    "<|fim_prefix|>",
    "<|fim_middle|>",
    "<|fim_suffix|>",
    "<|endofprompt|>",
];

/// What every special token starts with.
const SPECIAL_TOKEN_START: &str = "<|";

/// The patterns that cut a text into words. At every place the first pattern that
/// matches decides, and a pattern matches as much as it can.
///
/// The encoding defines the words with a single pattern that ends in
/// `…|\s+(?!\S)|\s+`: whitespace that is not followed by text, or else any
/// whitespace. A look-ahead rules out the fast regex engines, so it is written
/// without one here (as `bpe-openai` does): whitespace up to the end of the text
/// (`\s+$`), or whitespace followed by whitespace, of which the last character is
/// given back ([`LOOKAHEAD_PATTERN`]), or else any whitespace.
const WORD_PATTERNS: [&str; 3] = [
    concat!(
        r"(?i:'s|'t|'re|'ve|'m|'ll|'d)",
        r"|[^\r\n\p{L}\p{N}]?\p{L}+",
        r"|\p{N}{1,3}",
        r"| ?[^\s\p{L}\p{N}]+[\r\n]*",
        r"|\s*[\r\n]+",
        r"|\s+$",
    ),
    r"\s+\s",
    r"\s+",
];

/// The index in [`WORD_PATTERNS`] of the pattern whose last character is not part of
/// the word.
const LOOKAHEAD_PATTERN: usize = 1;

/// About how much text a [`Counter`] counts between two looks at the cancellation.
const CANCEL_CHECK_INTERVAL: usize = 64 * 1024;

/// The tokens of the encoding in the order of their ids, each as one byte with its
/// length followed by its bytes (written by `build.rs`).
static VOCABULARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/cl100k_base.vocabulary"));

/// The factor that keeps the hashes of the tokens apart, which the byte pair encoding
/// needs for its tables. It is the one `bpe-openai` uses for this vocabulary; with a
/// factor that lets two tokens collide the encoding refuses to be built.
const HASH_FACTOR: u64 = 17_846_336_922_010_275_747;

/// The byte pair encoding of the vocabulary, built once per process. That takes about
/// 0.2 s (the encoding checks itself against every token), which is why the
/// application has it built before the first count (see [`prepare`]).
static ENCODING: LazyLock<BytePairEncoding> =
    LazyLock::new(|| BytePairEncoding::from_dictionary(tokens(VOCABULARY), Some(HASH_FACTOR)));

/// The tokens `vocabulary` lists.
fn tokens(mut vocabulary: &[u8]) -> impl Iterator<Item = Vec<u8>> + '_ {
    std::iter::from_fn(move || {
        let (&len, rest) = vocabulary.split_first()?;
        let (token, rest) = rest.split_at_checked(usize::from(len))?;
        vocabulary = rest;
        Some(token.to_vec())
    })
}

/// Builds what every count needs, so that the first count does not wait for it.
pub(super) fn prepare() {
    LazyLock::force(&ENCODING);
    LazyLock::force(&WORDS);
}

/// The word splitter, built once per process (about a millisecond).
static WORDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new_many(&WORD_PATTERNS).expect("the word patterns are valid"));

/// Counts the tokens of texts. Holds the working memory of one thread, so every
/// thread that counts has its own.
pub(super) struct Counter {
    encoding: &'static BytePairEncoding,
    words: &'static Regex,
    /// The memory `words` searches in.
    search: Cache,
    word_counts: WordCounts,
    /// How much text was counted since the last look at the cancellation.
    unchecked: usize,
}

impl Counter {
    pub(super) fn new() -> Self {
        Self::with_word_counts(WordCounts::new(WordCounts::SLOT_BITS))
    }

    fn with_word_counts(word_counts: WordCounts) -> Self {
        let words: &'static Regex = &WORDS;
        Self {
            encoding: &ENCODING,
            words,
            search: words.create_cache(),
            word_counts,
            unchecked: 0,
        }
    }

    /// Counts the tokens of `text`, special tokens included.
    ///
    /// Asks `cancelled` about every [`CANCEL_CHECK_INTERVAL`] bytes and returns `None`
    /// once it says yes. A single word is never interrupted: a megabyte of nothing
    /// but letters is counted (in about 30 ms) before the next look.
    pub(super) fn count(&mut self, text: &str, cancelled: impl Fn() -> bool) -> Option<usize> {
        let mut total = 0;
        let mut rest = text;
        while let Some((at, special_token)) = next_special_token(rest) {
            total += self.count_ordinary(&rest[..at], &cancelled)? + 1;
            self.unchecked += special_token.len();
            rest = &rest[at + special_token.len()..];
        }
        Some(total + self.count_ordinary(rest, &cancelled)?)
    }

    /// Counts the tokens of a text without special tokens.
    fn count_ordinary(&mut self, text: &str, cancelled: &impl Fn() -> bool) -> Option<usize> {
        let mut total = 0;
        let mut rest = text;
        while !rest.is_empty() {
            if self.unchecked >= CANCEL_CHECK_INTERVAL {
                if cancelled() {
                    return None;
                }
                self.unchecked = 0;
            }
            let (word, tail) = rest.split_at(self.word_len(rest));
            total += self.word_counts.count(word.as_bytes(), self.encoding);
            self.unchecked += word.len();
            rest = tail;
        }
        Some(total)
    }

    /// The length of the word `text` starts with. `text` is not empty.
    fn word_len(&mut self, text: &str) -> usize {
        let input = Input::new(text).anchored(Anchored::Yes);
        let word = self
            .words
            .search_with(&mut self.search, &input)
            .expect("the word patterns match any character");
        if word.pattern().as_usize() == LOOKAHEAD_PATTERN {
            let lookahead = text[..word.end()].chars().next_back();
            word.end() - lookahead.map_or(0, char::len_utf8)
        } else {
            word.end()
        }
    }
}

/// Where the first special token in `text` starts, and which one it is.
fn next_special_token(text: &str) -> Option<(usize, &'static str)> {
    let bytes = text.as_bytes();
    memmem::find_iter(bytes, SPECIAL_TOKEN_START).find_map(|at| {
        let special_token = SPECIAL_TOKENS
            .into_iter()
            .find(|token| bytes[at..].starts_with(token.as_bytes()))?;
        Some((at, special_token))
    })
}

/// The token counts of the short words a [`Counter`] has seen.
///
/// Text, and source code above all, repeats its words: looking the count of a word
/// up here takes a fraction of the time of encoding it again (measured on the
/// sources of VS Code: 94 % of the words are found, and the count takes half as
/// long). A word has one slot it can be in, by its hash; a word that needs the slot
/// of another one replaces it. The slot holds the word itself, so what is found is
/// the count of exactly this word.
struct WordCounts {
    /// A power of two of them.
    slots: Box<[WordCount]>,
}

/// The slot of a word: its bytes, padded with zeros, its length and its token count.
/// An empty slot has the length 0, which no word has.
#[derive(Clone, Copy, Default)]
struct WordCount {
    padded_word: u128,
    len: u8,
    tokens: u8,
}

impl WordCounts {
    /// The longest word that is remembered: what fits into a [`WordCount`].
    const MAX_WORD_LEN: usize = size_of::<u128>();

    /// 16384 slots of 32 bytes, half a megabyte per thread: more slots find few more
    /// words (measured: 4096 slots miss 9 % of the words, 16384 miss 6 %, 65536 miss
    /// 5 %) and no longer fit into the cache of a core.
    const SLOT_BITS: u32 = 14;

    fn new(slot_bits: u32) -> Self {
        Self {
            slots: vec![WordCount::default(); 1 << slot_bits].into_boxed_slice(),
        }
    }

    /// The number of tokens `word` is encoded with. `word` is not empty.
    fn count(&mut self, word: &[u8], encoding: &BytePairEncoding) -> usize {
        if word.len() > Self::MAX_WORD_LEN {
            return encoding.count(word);
        }
        let mut padded = [0; Self::MAX_WORD_LEN];
        padded[..word.len()].copy_from_slice(word);
        let padded_word = u128::from_le_bytes(padded);
        // At most MAX_WORD_LEN, and a word has at most as many tokens as bytes.
        let len = word.len() as u8;

        let index = Self::hash(padded_word, len) as usize & (self.slots.len() - 1);
        let slot = &mut self.slots[index];
        if slot.padded_word != padded_word || slot.len != len {
            *slot = WordCount {
                padded_word,
                len,
                tokens: encoding.count(word) as u8,
            };
        }
        usize::from(slot.tokens)
    }

    /// Spreads the words over the slots: both halves of the word and its length,
    /// multiplied by a large odd number, of which the upper half is taken, the bits
    /// that every byte of the word reaches.
    fn hash(padded_word: u128, len: u8) -> u32 {
        let low = padded_word as u64;
        let high = (padded_word >> u64::BITS) as u64;
        let mixed =
            (low ^ high.rotate_left(23) ^ u64::from(len)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (mixed >> u32::BITS) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::cell::Cell;
    use tiktoken_rs::cl100k_base_singleton;

    /// The reference: the count of `tiktoken`.
    fn reference_count(text: &str) -> usize {
        cl100k_base_singleton()
            .encode_with_special_tokens(text)
            .len()
    }

    fn count(text: &str) -> usize {
        Counter::new().count(text, || false).expect("not cancelled")
    }

    #[test]
    fn the_vocabulary_is_that_of_the_encoding() {
        let reference = cl100k_base_singleton();
        assert_eq!(tokens(VOCABULARY).count(), ENCODING.num_tokens());
        // The reference has no token beyond the last one of the vocabulary.
        let beyond = ENCODING.num_tokens() as u32;
        assert!(reference.decode_bytes(&[beyond]).is_err());

        for (id, token) in tokens(VOCABULARY).enumerate() {
            assert_eq!(ENCODING.token_bytes(id as u32), token);
            assert_eq!(
                reference.decode_bytes(&[id as u32]).ok(),
                Some(token),
                "token {id}"
            );
        }
    }

    #[test]
    fn a_vocabulary_that_ends_within_a_token_ends_there() {
        assert_eq!(tokens(&[1, b'a', 2, b'b', b'c']).count(), 2);
        assert_eq!(tokens(&[1, b'a', 2, b'b']).count(), 1);
        assert_eq!(tokens(&[]).count(), 0);
    }

    #[test]
    fn the_special_tokens_are_those_of_the_encoding() {
        let mut reference: Vec<&str> = cl100k_base_singleton()
            .special_tokens()
            .into_iter()
            .collect();
        reference.sort_unstable();
        let mut special_tokens = SPECIAL_TOKENS.to_vec();
        special_tokens.sort_unstable();

        assert_eq!(special_tokens, reference);
        for special_token in SPECIAL_TOKENS {
            assert!(special_token.starts_with(SPECIAL_TOKEN_START));
            assert_eq!(count(special_token), 1);
        }
    }

    #[test]
    fn counts_like_the_reference() {
        let texts = [
            "",
            " ",
            "\n",
            "hello world",
            "Hello, World! It's 12345 o'clock; they'LL say: don'T.",
            "a  b   c    d\te\t\tf \n g\n\n  h  ",
            "trailing whitespace   ",
            "   leading whitespace",
            "line\r\nline\r\n\r\n  indented\r\n",
            "x = y;\n\n\n}\n\n\n",
            "ünïcödé Ελληνικά 日本語 한국어 العربية 🙂👍🏽 e\u{301}",
            "\u{a0}\u{2028}\u{3000}\u{b}\u{c}\u{85} mixed\u{a0} \u{2028}spaces",
            "١٢٣٤٥ ⅓ ²³ 1234567890 1,000,000.00 0x1F",
            "<|endoftext|>",
            "a<|endoftext|>b <|fim_prefix|> <|fim_middle|>\n<|fim_suffix|><|endofprompt|>",
            "<|endoftext|><|endoftext|>  <|endoftext|>  ",
            "<|endoftext <|> <|endoftext|",
            "<|<|endoftext|>|> <<|fim_prefix|>> <|ENDOFTEXT|> <|unknown|>",
            "'s't're've'm'll'd 'S'T'RE'VE'M'LL'D ' s",
            "!!!???...;;;:::---___===+++***///\\\\\\|||&&&%%%$$$###@@@",
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "                                                                        x",
            include_str!("cl100k.rs"),
            include_str!("../token_counter.rs"),
            include_str!("../../../Cargo.lock"),
            include_str!("../../../README.md"),
        ];
        for text in texts {
            assert_eq!(count(text), reference_count(text), "{text:?}");
        }
    }

    #[test]
    fn a_counter_counts_one_text_after_another() {
        let mut counter = Counter::new();
        for text in ["one two three", "one\n  two <|endoftext|>", "", "three"] {
            assert_eq!(
                counter.count(text, || false),
                Some(reference_count(text)),
                "{text:?}"
            );
        }
    }

    #[test]
    fn words_that_share_a_slot_are_not_mistaken_for_one_another() {
        // Two slots: nearly every word replaces another one.
        let mut counter = Counter::with_word_counts(WordCounts::new(1));
        assert_eq!(counter.word_counts.slots.len(), 2);
        let text = include_str!("cl100k.rs");
        assert_eq!(counter.count(text, || false), Some(reference_count(text)));

        // Words that differ only in the zeros a short word is padded with, in one slot.
        let encoding: &BytePairEncoding = &ENCODING;
        let mut word_counts = WordCounts::new(0);
        for word in [&b"a"[..], b"a\0", b"a\0\0", b"\0", b"\0\0", b"a"] {
            assert_eq!(
                word_counts.count(word, encoding),
                encoding.count(word),
                "{word:?}"
            );
        }
    }

    #[test]
    fn words_of_any_length_are_counted() {
        for len in 1..=3 * WordCounts::MAX_WORD_LEN {
            for unit in ["a", "ä", "x1", "_", "é"] {
                let text = format!("{} {}", unit.repeat(len), unit.repeat(len));
                assert_eq!(count(&text), reference_count(&text), "{text:?}");
            }
        }
    }

    #[test]
    fn a_cancelled_count_ends_at_the_next_look() {
        let line = "word ".repeat(CANCEL_CHECK_INTERVAL);
        let looks = Cell::new(0);
        let cancelled_at_the_third_look = || {
            looks.set(looks.get() + 1);
            looks.get() == 3
        };

        let result = Counter::new().count(&line, cancelled_at_the_third_look);

        assert_eq!(result, None);
        assert_eq!(looks.get(), 3);
    }

    #[test]
    fn a_count_looks_at_the_cancellation_at_its_interval() {
        // Special tokens do not make the looks rarer.
        for unit in ["word ", "<|endoftext|>word "] {
            let text = unit.repeat(8 * CANCEL_CHECK_INTERVAL / unit.len());
            let looks = Cell::new(0);

            let result = Counter::new().count(&text, || {
                looks.set(looks.get() + 1);
                false
            });

            assert_eq!(result, Some(reference_count(&text)));
            assert!((6..=8).contains(&looks.get()), "{} looks", looks.get());
        }
    }

    /// Pieces of everything the encoding tells apart: letters, digits, punctuation,
    /// contractions, all kinds of whitespace and line ends, special tokens and what
    /// only looks like one.
    fn fragment() -> impl Strategy<Value = String> {
        prop_oneof![
            8 => prop::sample::select(vec![
                "\n", "\r\n", "\r", " ", "  ", "\t", "\u{a0}", "\u{2028}", "\u{3000}", "\u{b}",
                "word", "Über", "x", "I", "42", "1234567", "٣", "²",
                ";", "});", "'", "\"", "//", "_", ".", "->", "::", "#",
                "'s", "'T", "'re", "'VE", "'m", "'ll", "'D",
                "日本", "한", "🙂", "e\u{301}", "\u{200d}", "\u{feff}", "\0",
            ]).prop_map(str::to_owned),
            2 => prop::sample::select(SPECIAL_TOKENS.to_vec()).prop_map(str::to_owned),
            1 => prop::sample::select(vec![
                "<|", "|>", "<", "|", "<|endoftext", "endoftext|>", "<|fim_", "<|ENDOFTEXT|>",
            ]).prop_map(str::to_owned),
            2 => "[a-zA-Z]{1,40}",
            1 => "[0-9]{1,12}",
            1 => "[ \t]{1,40}",
            1 => "[\r\n \t]{1,12}",
            1 => "[!-/:-@\\[-`{-~]{1,20}",
            2 => "\\PC{1,8}",
            1 => any::<String>(),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(3000))]

        #[test]
        fn any_text_is_counted_like_the_reference(
            fragments in prop::collection::vec(fragment(), 0..40),
        ) {
            let text = fragments.concat();
            prop_assert_eq!(count(&text), reference_count(&text));
        }

        #[test]
        fn any_characters_are_counted_like_the_reference(text in any::<String>()) {
            prop_assert_eq!(count(&text), reference_count(&text));
        }
    }
}
