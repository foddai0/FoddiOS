//! Title, artist, album and cover of a song: ID3 (versions 2.2 to 2.4,
//! from the public documents of id3.org), FLAC's comments and pictures
//! (RFC 9639) and the `INFO` list of WAV files. A file without a title
//! gets it from its name.

use alloc::string::String;
use alloc::vec::Vec;

use crate::{Format, Source, flac, format, read_exact, wav};

/// The longest text kept, in bytes.
const TEXT_MAX: usize = 120;
/// The largest block of text read.
const BLOCK_MAX: usize = 256 * 1024;
/// The largest cover kept.
const COVER_MAX: usize = 4 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Tags {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Number on the album; 0 if not known.
    pub track: u32,
    /// Where the cover picture is in the file: offset and length.
    pub cover: Option<(u64, usize)>,
}

/// The length of the ID3 tag that starts with `head`.
pub(crate) fn id3_len(head: &[u8; 12]) -> Option<u64> {
    if &head[..3] != b"ID3" || head[6..10].iter().any(|b| b & 0x80 != 0) {
        return None;
    }
    let foot = if head[5] & 0x10 != 0 { 10 } else { 0 };
    Some(10 + synchsafe(&head[6..10]) as u64 + foot)
}

/// A number of 7 bits a byte.
fn synchsafe(b: &[u8]) -> usize {
    b.iter().fold(0, |v, b| v << 7 | (b & 0x7f) as usize)
}

fn be(b: &[u8]) -> usize {
    b.iter().fold(0, |v, b| v << 8 | *b as usize)
}

/// Keeps what can be shown on one line, up to [`TEXT_MAX`] bytes.
fn clean(chars: impl Iterator<Item = char>) -> String {
    let mut out = String::new();
    for c in chars.take_while(|c| *c != '\0') {
        let c = if c.is_control() { ' ' } else { c };
        if out.len() + c.len_utf8() > TEXT_MAX {
            break;
        }
        out.push(c);
    }
    let end = out.trim_end().len();
    out.truncate(end);
    let start = out.len() - out.trim_start().len();
    out.drain(..start);
    out
}

fn utf8(b: &[u8]) -> String {
    let b = &b[..b.len().min(4 * TEXT_MAX)];
    match core::str::from_utf8(b) {
        Ok(s) => clean(s.chars()),
        // Cut in the middle of a character, or an old file in Latin-1.
        Err(e) if e.error_len().is_none() => {
            clean(core::str::from_utf8(&b[..e.valid_up_to()]).unwrap_or("").chars())
        }
        Err(_) => clean(b.iter().map(|b| *b as char)),
    }
}

/// ID3 text: a byte for the encoding, then the text.
fn id3_text(b: &[u8]) -> String {
    let Some((kind, b)) = b.split_first() else { return String::new() };
    match kind {
        1 | 2 => {
            let (big, b) = match b {
                [0xff, 0xfe, rest @ ..] => (false, rest),
                [0xfe, 0xff, rest @ ..] => (true, rest),
                _ => (*kind == 2, b),
            };
            let units = b.chunks_exact(2).map(|u| {
                let u = [u[0], u[1]];
                if big { u16::from_be_bytes(u) } else { u16::from_le_bytes(u) }
            });
            clean(char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)))
        }
        3 => utf8(b),
        _ => clean(b.iter().map(|b| *b as char)),
    }
}

fn number(s: &str) -> u32 {
    s.bytes().take_while(u8::is_ascii_digit).take(4).fold(0, |v, b| v * 10 + (b - b'0') as u32)
}

impl Tags {
    /// `name` is the file's, without its folders.
    pub fn read(s: &mut dyn Source, name: &str) -> Tags {
        let mut t = Tags::default();
        t.id3(s);
        match format(s) {
            Some((Format::Flac, at)) => t.flac(s, at),
            Some((Format::Wav, at)) => t.wav(s, at),
            Some((Format::Mp3, _)) if t.title.is_empty() => t.id3_old(s),
            Some((Format::Mp3, _)) | None => {}
        }
        if t.title.is_empty() {
            t.guess(name);
        }
        t
    }

    /// The first kind of ID3 tag: 128 bytes at the end of the file.
    fn id3_old(&mut self, s: &mut dyn Source) {
        let mut b = [0u8; 128];
        let at = s.size().saturating_sub(128);
        if read_exact(s, at, &mut b).is_some() && &b[..3] == b"TAG" {
            let text = |b: &[u8]| clean(b.iter().map(|c| *c as char));
            self.title = text(&b[3..33]);
            self.artist = text(&b[33..63]);
            self.album = text(&b[63..93]);
        }
    }

    fn id3(&mut self, s: &mut dyn Source) -> Option<()> {
        let mut head = [0u8; 12];
        read_exact(s, 0, &mut head)?;
        let end = id3_len(&head)?.min(s.size());
        let version = head[3];
        // Whole tags with inserted bytes (an old way around old players)
        // are rare; their texts are read as they are.
        let mut at = 10;
        if head[5] & 0x40 != 0 && version > 2 {
            let mut b = [0u8; 4];
            read_exact(s, at, &mut b)?;
            at += if version == 4 { synchsafe(&b) as u64 } else { 4 + be(&b) as u64 };
        }
        let (idlen, hlen) = if version == 2 { (3, 6) } else { (4, 10) };
        for _ in 0..512 {
            let mut h = [0u8; 10];
            if at + hlen as u64 >= end || read_exact(s, at, &mut h[..hlen]).is_none() || h[0] == 0 {
                break;
            }
            let size = match version {
                2 => be(&h[3..6]),
                4 => synchsafe(&h[4..8]),
                _ => be(&h[4..8]),
            };
            let body = at + hlen as u64;
            if size as u64 > end - body {
                break;
            }
            // Compressed or encrypted parts are left alone; a length in
            // front of the data (version 2.4) is passed over.
            let flags = if version == 4 { h[9] } else { h[9] & 0xc0 };
            let skip = if version == 4 && flags & 1 != 0 { 4 } else { 0 };
            let usable = if version == 4 { flags & 0x0c == 0 } else { flags == 0 || version == 2 };
            if usable && size > skip {
                self.id3_part(s, &h[..idlen], body + skip as u64, size - skip);
            }
            at = body + size as u64;
        }
        Some(())
    }

    fn id3_part(&mut self, s: &mut dyn Source, id: &[u8], at: u64, size: usize) -> Option<()> {
        let mut b = alloc::vec![0u8; size.min(if id[0] == b'T' { 1024 } else { 512 })];
        let field = match id {
            b"TIT2" | b"TT2" => &mut self.title,
            b"TPE1" | b"TP1" => &mut self.artist,
            b"TALB" | b"TAL" => &mut self.album,
            b"TRCK" | b"TRK" => {
                read_exact(s, at, &mut b)?;
                self.track = number(&id3_text(&b));
                return Some(());
            }
            b"APIC" | b"PIC" => {
                read_exact(s, at, &mut b)?;
                let kind = *b.first()?;
                // After the encoding: the picture's type, which ends with a
                // zero (three letters in version 2.2), one byte that says
                // what it shows, and a description.
                let mut i = 1 + if id.len() == 3 {
                    3
                } else {
                    b.get(1..)?.iter().position(|b| *b == 0)? + 1
                };
                let front = *b.get(i)? == 3;
                i += 1;
                if matches!(kind, 1 | 2) {
                    while *b.get(i)? != 0 || *b.get(i + 1)? != 0 {
                        i += 2;
                    }
                    i += 2;
                } else {
                    i += b.get(i..)?.iter().position(|b| *b == 0)? + 1;
                }
                if (front || self.cover.is_none()) && i < size && size - i <= COVER_MAX {
                    self.cover = Some((at + i as u64, size - i));
                }
                return Some(());
            }
            _ => return None,
        };
        read_exact(s, at, &mut b)?;
        *field = id3_text(&b);
        Some(())
    }

    fn flac(&mut self, s: &mut dyn Source, start: u64) {
        flac::metadata(s, start, |s, kind, at, size| {
            if kind == 4 && size <= BLOCK_MAX {
                let mut b = alloc::vec![0u8; size];
                if read_exact(s, at, &mut b).is_some() {
                    self.comments(&b);
                }
            } else if kind == 6 {
                let mut b = alloc::vec![0u8; size.min(1024)];
                if read_exact(s, at, &mut b).is_some() {
                    self.flac_picture(&b, at, size);
                }
            }
        });
    }

    /// `NAME=text` lines, each after its length.
    fn comments(&mut self, b: &[u8]) -> Option<()> {
        let mut at = 0;
        let mut take = |n: usize| {
            let part = b.get(at..)?.get(..n)?;
            at += n;
            Some(part)
        };
        let len = |b: &[u8]| Some(u32::from_le_bytes(b.try_into().ok()?) as usize);
        let vendor = len(take(4)?)?;
        take(vendor)?;
        let count = len(take(4)?)?;
        for _ in 0..count {
            let n = len(take(4)?)?;
            let line = take(n)?;
            let Some(eq) = line.iter().position(|b| *b == b'=') else { continue };
            let text = utf8(&line[eq + 1..]);
            let name = &line[..eq];
            let is = |s: &str| name.eq_ignore_ascii_case(s.as_bytes());
            if is("title") {
                self.title = text;
            } else if is("artist") {
                // Several artists have a line each.
                if self.artist.is_empty() {
                    self.artist = text;
                } else if self.artist.len() + text.len() + 2 <= TEXT_MAX && self.artist != text {
                    self.artist.push_str(", ");
                    self.artist.push_str(&text);
                }
            } else if is("album") {
                self.album = text;
            } else if is("tracknumber") {
                self.track = number(&text);
            }
        }
        Some(())
    }

    fn flac_picture(&mut self, b: &[u8], at: u64, size: usize) -> Option<()> {
        let word = |i: usize| Some(be(b.get(i..i + 4)?));
        let kind = word(0)?;
        let mime = word(4)?;
        let i = 8usize.checked_add(mime)?;
        let text = word(i)?;
        let i = i.checked_add(4)?.checked_add(text)?.checked_add(16)?;
        let len = word(i)?;
        let i = i + 4;
        let fits = i.checked_add(len)? <= size && len > 0 && len <= COVER_MAX;
        if fits && (kind == 3 || self.cover.is_none()) {
            self.cover = Some((at + i as u64, len));
        }
        Some(())
    }

    fn wav(&mut self, s: &mut dyn Source, start: u64) {
        wav::chunks(s, start, |s, id, at, size| {
            let mut kind = [0u8; 4];
            if id == b"LIST"
                && size > 4
                && read_exact(s, at, &mut kind).is_some()
                && &kind == b"INFO"
            {
                let mut b = alloc::vec![0u8; (size as usize - 4).min(BLOCK_MAX)];
                if read_exact(s, at + 4, &mut b).is_some() {
                    self.info_list(&b);
                }
            }
            true
        });
    }

    fn info_list(&mut self, mut b: &[u8]) {
        while let Some((h, rest)) = b.split_at_checked(8) {
            let n = u32::from_le_bytes([h[4], h[5], h[6], h[7]]) as usize;
            let Some(text) = rest.get(..n) else { return };
            match &h[..4] {
                b"INAM" => self.title = utf8(text),
                b"IART" => self.artist = utf8(text),
                b"IPRD" => self.album = utf8(text),
                b"ITRK" | b"IPRT" => self.track = number(&utf8(text)),
                _ => {}
            }
            b = rest.get(n + n % 2..).unwrap_or(&[]);
        }
    }

    /// `03 - Artist - Title.flac` and shorter forms of it.
    fn guess(&mut self, name: &str) {
        let stem = match name.rsplit_once('.') {
            Some((s, _)) if !s.is_empty() => s,
            _ => name,
        };
        let mut parts: Vec<&str> = stem.split(" - ").map(str::trim).collect();
        // A number in front, with or without a dash.
        let digits = parts[0].bytes().take_while(u8::is_ascii_digit).count();
        if (1..=3).contains(&digits) {
            let rest = parts[0][digits..].trim_start_matches(['.', ' ', '_', ')']);
            if rest.is_empty() && parts.len() > 1 {
                self.track = number(parts[0]);
                parts.remove(0);
            } else if digits == 2 && rest.len() < parts[0].len() - digits && !rest.is_empty() {
                self.track = number(parts[0]);
                parts[0] = rest;
            }
        }
        let fix = |s: &str| clean(s.chars().map(|c| if c == '_' { ' ' } else { c }));
        if parts.len() > 1 && self.artist.is_empty() {
            self.artist = fix(parts[0]);
            self.title = fix(parts[parts.len() - 1]);
        } else {
            self.title = fix(parts[parts.len() - 1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comment(lines: &[&str]) -> Vec<u8> {
        let mut b = vec![0, 0, 0, 0];
        b.extend((lines.len() as u32).to_le_bytes());
        for l in lines {
            b.extend((l.len() as u32).to_le_bytes());
            b.extend(l.as_bytes());
        }
        b
    }

    fn id3(version: u8, parts: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut b = Vec::new();
        for (id, body) in parts {
            b.extend(*id);
            let n = body.len();
            match version {
                2 => b.extend([0, 0, n as u8]),
                4 => b.extend([0, 0, (n >> 7) as u8, n as u8 & 127, 0, 0]),
                _ => b.extend([0, 0, (n >> 8) as u8, n as u8, 0, 0]),
            }
            b.extend(*body);
        }
        b.extend([0; 20]);
        let n = b.len();
        let mut f = vec![b'I', b'D', b'3', version, 0, 0, 0, 0, (n >> 7) as u8, n as u8 & 127];
        f.extend(b);
        f
    }

    #[test]
    fn flac_comments() {
        let c = comment(&[
            "title=Neve d'aprile",
            "ARTIST=Uno",
            "Artist=Due",
            "ALBUM=A",
            "TRACKNUMBER=7/12",
        ]);
        let f = flac::tests::file(&[[1, 2]; 300], &c);
        let t = Tags::read(&mut &f[..], "x.flac");
        assert_eq!((t.title.as_str(), t.artist.as_str()), ("Neve d'aprile", "Uno, Due"));
        assert_eq!((t.album.as_str(), t.track), ("A", 7));
        // Lengths that lie.
        for n in 0..c.len() {
            let mut c = c.clone();
            c[n] = 0xff;
            Tags::default().comments(&c);
            Tags::default().flac_picture(&c, 0, 50);
        }
    }

    #[test]
    fn id3_versions() {
        let utf16 = [1, 0xff, 0xfe, 0xe8, 0, b'!', 0];
        let pic = b"\0image/png\0\x03front\0PNGDATA";
        for v in [3, 4] {
            let parts: [(&[u8], &[u8]); 4] =
                [(b"TIT2", &utf16), (b"TPE1", b"\0Caf\xe9\0"), (b"TRCK", b"\x033"), (b"APIC", pic)];
            let f = id3(v, &parts);
            let t = Tags::read(&mut &f[..], "x");
            assert_eq!((t.title.as_str(), t.artist.as_str(), t.track), ("è!", "Café", 3));
            let (at, n) = t.cover.unwrap();
            assert_eq!(&f[at as usize..][..n], b"PNGDATA");
        }
        let f = id3(2, &[(b"TT2", b"\0Old"), (b"PIC", b"\0PNG\0\0DATA")]);
        let t = Tags::read(&mut &f[..], "x");
        assert_eq!((t.title.as_str(), t.cover.unwrap().1), ("Old", 4));
        for n in 0..f.len() {
            Tags::read(&mut &f[..n], "x");
            let mut g = f.clone();
            g[n] = 0x7f;
            Tags::read(&mut &g[..], "x");
        }
    }

    #[test]
    fn names() {
        let read = |n: &str| {
            let t = Tags::read(&mut &b""[..], n);
            (t.track, t.artist, t.title)
        };
        let is = |a: u32, b: &str, c: &str| (a, b.into(), c.into());
        assert_eq!(read("03 - Uno - Mare.flac"), is(3, "Uno", "Mare"));
        assert_eq!(read("03 - Mare.flac"), is(3, "", "Mare"));
        assert_eq!(read("03. Mare_mosso.wav"), is(3, "", "Mare mosso"));
        assert_eq!(read("99 Luftballons.wav"), is(99, "", "Luftballons"));
        assert_eq!(read("1999.wav"), is(0, "", "1999"));
        assert_eq!(read("7.wav"), is(0, "", "7"));
        assert_eq!(read(".wav"), is(0, "", ".wav"));
    }

    #[test]
    fn wav_info() {
        let mut f = wav::tests::file(1, 1, 8000, 16, &[0; 4]);
        f.extend(b"LIST\x1c\0\0\0INFOINAM\x05\0\0\0Mare\0\0IART\x02\0\0\0Io");
        let t = Tags::read(&mut &f[..], "x.wav");
        assert_eq!((t.title.as_str(), t.artist.as_str()), ("Mare", "Io"));
    }
}
