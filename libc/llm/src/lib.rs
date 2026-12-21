//! foddi-llm: local language models for FoddiOS (ADR-0055).
//!
//! The engine reads GGUF model files ([`gguf`]), keeps their quantized
//! weights as they are in the file ([`quant`]), turns text into tokens and
//! back ([`tokenizer`]), writes conversations in the model's chat format
//! ([`chat`]), runs the transformer on the CPU ([`model`]) and picks the
//! next token ([`sample`]). It is written from scratch; the design follows
//! the public GGUF format description and the papers of the models.

#![no_std]

extern crate alloc;

#[cfg(target_arch = "x86_64")]
mod avx2;
pub mod chat;
pub mod gguf;
#[cfg(target_arch = "x86_64")]
pub mod kernels;
pub mod math;
pub mod model;
pub mod quant;
pub mod sample;
pub mod simd;
pub mod tokenizer;

use alloc::string::String;
use alloc::vec::Vec;

/// Collects the bytes of generated tokens and hands out text only once it
/// is complete UTF-8 (a character can be split over several tokens).
#[derive(Default)]
pub struct TextStream {
    pending: Vec<u8>,
}

impl TextStream {
    pub fn new() -> TextStream {
        TextStream::default()
    }

    /// Adds a token's bytes; returns the text that is now complete.
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let valid = match core::str::from_utf8(&self.pending) {
            Ok(_) => self.pending.len(),
            Err(e) => {
                if e.error_len().is_some() {
                    // A byte that can never start valid text: drop it.
                    let bad = e.valid_up_to();
                    let mut out = String::from_utf8_lossy(&self.pending[..bad + 1]).into_owned();
                    self.pending.drain(..bad + 1);
                    out.push_str(&self.push(&[]));
                    return out;
                }
                e.valid_up_to()
            }
        };
        let out = String::from_utf8_lossy(&self.pending[..valid]).into_owned();
        self.pending.drain(..valid);
        out
    }

    /// What is left at the end (incomplete characters are replaced).
    pub fn finish(&mut self) -> String {
        let out = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_stream_waits_for_whole_characters() {
        let mut s = TextStream::new();
        let e = "è".as_bytes();
        assert_eq!(s.push(b"caff"), "caff");
        assert_eq!(s.push(&e[..1]), "");
        assert_eq!(s.push(&e[1..]), "è");
        assert_eq!(s.push(&[0xff, b'a']), "\u{fffd}a");
        assert_eq!(s.push(&e[..1]), "");
        assert_eq!(s.finish(), "\u{fffd}");
    }
}
