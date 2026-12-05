//! Writes the vocabulary of the `cl100k_base` encoding into the build directory, from
//! where `src/core/token_counter/cl100k.rs` embeds it.
//!
//! The vocabulary is taken from `bpe-openai`, which the application itself does not
//! depend on: that crate embeds its encodings in the form it works with, 15 MB for
//! this one, where the tokens themselves are 0.7 MB.
//!
//! The format: the tokens in the order of their ids, each as one byte with its length
//! followed by its bytes.

use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");

    let encoding = &bpe_openai::cl100k_base().bpe;
    let mut vocabulary = Vec::new();
    for token in 0..encoding.num_tokens() {
        let bytes = encoding.token_bytes(token as u32);
        let len = u8::try_from(bytes.len()).expect("a token is at most 255 bytes long");
        vocabulary.push(len);
        vocabulary.extend_from_slice(bytes);
    }

    let out_dir = std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR for build scripts");
    let path = PathBuf::from(out_dir).join("cl100k_base.vocabulary");
    std::fs::write(&path, vocabulary)
        .unwrap_or_else(|e| panic!("writing {} failed: {e}", path.display()));
}
