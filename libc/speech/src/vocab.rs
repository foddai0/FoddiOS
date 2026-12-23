//! The model's vocabulary: token ids back to text, and the special tokens.
//!
//! Tokens are stored in the GGUF file as strings in the byte-level form of
//! byte-pair encoding: every byte is one printable character (bytes that
//! are printable Latin-1 stand for themselves, the others are moved to
//! U+0100 and up, in order). Decoding maps each character back to its byte.

use alloc::string::String;
use alloc::vec::Vec;
use foddi_llm::gguf::Gguf;

use crate::model::Error;

pub struct Vocab {
    tokens: Vec<Vec<u8>>,
    pub eot: u32,
    pub sot: u32,
    pub transcribe: u32,
    pub translate: u32,
    pub no_timestamps: u32,
    /// Language codes in the order of their tokens, which follow `sot`.
    pub languages: Vec<String>,
    /// The token of a lone space, if there is one.
    pub space: Option<u32>,
}

/// The byte a character of the byte-level form stands for.
fn char_byte(c: char) -> Option<u8> {
    let printable =
        |b: u32| (33..=126).contains(&b) || (161..=172).contains(&b) || (174..=255).contains(&b);
    let u = c as u32;
    if u < 256 && printable(u) {
        return Some(u as u8);
    }
    // The other bytes, in increasing order, are U+0100, U+0101, ...
    let k = u.checked_sub(256)?;
    let mut seen = 0;
    for b in 0u32..256 {
        if !printable(b) {
            if seen == k {
                return Some(b as u8);
            }
            seen += 1;
        }
    }
    None
}

impl Vocab {
    pub fn load(file: &Gguf) -> Result<Vocab, Error> {
        let arr = file
            .get("tokenizer.ggml.tokens")
            .and_then(|v| v.as_array())
            .ok_or(Error::Missing("tokenizer.ggml.tokens"))?;
        let strings = arr.strings().map_err(Error::File)?;
        let mut tokens = Vec::with_capacity(strings.len());
        for s in strings {
            let mut b = Vec::with_capacity(s.len());
            for c in s.chars() {
                // Special tokens such as <|endoftext|> are plain ASCII.
                b.push(char_byte(c).unwrap_or(b'?'));
            }
            tokens.push(b);
        }
        let id = |k: &'static str| -> Result<u32, Error> {
            file.get_u64(k).map(|v| v as u32).ok_or(Error::Missing(k))
        };
        let languages = match file.get("whisper.languages").and_then(|v| v.as_array()) {
            Some(a) => a.strings().map_err(Error::File)?.into_iter().map(String::from).collect(),
            None => Vec::new(),
        };
        let space = tokens.iter().position(|t| t.as_slice() == b" ").map(|p| p as u32);
        Ok(Vocab {
            eot: id("whisper.token.eot")?,
            sot: id("whisper.token.sot")?,
            transcribe: id("whisper.token.transcribe")?,
            translate: id("whisper.token.translate")?,
            no_timestamps: id("whisper.token.no_timestamps")?,
            tokens,
            languages,
            space,
        })
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    /// The token of language `code` ("it", "en"), if the model knows it.
    pub fn language(&self, code: &str) -> Option<u32> {
        self.languages.iter().position(|l| l == code).map(|i| self.sot + 1 + i as u32)
    }

    /// The bytes of the text tokens among `ids` (special tokens are skipped).
    pub fn bytes(&self, ids: &[u32]) -> Vec<u8> {
        let mut out = Vec::new();
        for &i in ids {
            if i < self.eot
                && let Some(t) = self.tokens.get(i as usize)
            {
                out.extend_from_slice(t);
            }
        }
        out
    }

    /// The text of `ids`, with invalid UTF-8 replaced and the edges trimmed.
    pub fn text(&self, ids: &[u32]) -> String {
        String::from(String::from_utf8_lossy(&self.bytes(ids)).trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_level_characters() {
        assert_eq!(char_byte('a'), Some(b'a'));
        assert_eq!(char_byte('\u{0120}'), Some(b' ')); // the usual "Ġ"
        assert_eq!(char_byte('\u{0100}'), Some(0));
        assert_eq!(char_byte('é'), Some(0xe9));
    }
}
