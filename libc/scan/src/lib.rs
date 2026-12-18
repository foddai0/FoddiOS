//! The Security Center's judgement of files (A4 step 2, ADR-0035).
//!
//! Three kinds of finding, from surest to weakest:
//!
//! - **known**: the file's SHA-256 is on the list of known malicious files
//!   ([`known`]). These are moved to the quarantine;
//! - **disguised**: the file is a Windows program (it starts with `MZ`) but
//!   its name says it is a document or a picture, or it has two extensions
//!   such as `invoice.pdf.exe` ([`judge`]). Reported, not moved;
//! - **script**: a script that Windows would run with a double click
//!   (`.bat`, `.cmd`, `.ps1`, `.vbs`, `.js`, `.hta`...) in a folder where
//!   downloads arrive. Reported, not moved.
//!
//! The crate does no I/O and computes no hashes (the caller uses
//! `foddi-crypto`), so it is tested on the host.

#![no_std]

pub mod exposure;
pub mod kev;
pub mod nvd;
pub mod score;

use core::fmt;

/// How sure a finding is.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum Level {
    /// A script in a downloads folder: worth a look.
    Script,
    /// A program pretending to be something else.
    Disguised,
    /// On the list of known malicious files.
    Known,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Script => "script",
            Level::Disguised => "disguised",
            Level::Known => "known",
        }
    }
}

/// A finding about one file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Finding {
    pub level: Level,
    /// English description, for the journal and Claude.
    pub what: &'static str,
}

/// SHA-256 hashes of known malicious files, with their names.
///
/// The list starts with the EICAR test file, the antivirus industry's
/// harmless standard test (68 bytes, see eicar.org): only its hash is kept
/// here, so FoddiOS's own files never look like it to other scanners.
pub const KNOWN: [([u8; 32], &str); 1] = [(
    hex32("275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f"),
    "the EICAR antivirus test file",
)];

const fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("not a lower-case hex digit"),
    }
}

/// A 64-digit hex string as 32 bytes, at compile time.
pub const fn hex32(s: &str) -> [u8; 32] {
    let b = s.as_bytes();
    assert!(b.len() == 64);
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = nibble(b[2 * i]) << 4 | nibble(b[2 * i + 1]);
        i += 1;
    }
    out
}

/// The name of a known malicious file with this hash.
pub fn known(hash: &[u8; 32]) -> Option<&'static str> {
    KNOWN.iter().find(|(h, _)| h == hash).map(|(_, name)| *name)
}

/// Extensions Windows runs as programs.
const PROGRAMS: [&str; 6] = ["exe", "scr", "com", "pif", "msi", "dll"];
/// Extensions Windows runs as scripts with a double click.
const SCRIPTS: [&str; 9] = ["bat", "cmd", "ps1", "vbs", "vbe", "js", "jse", "wsf", "hta"];
/// Extensions of documents and pictures people open without a second
/// thought.
const DOCUMENTS: [&str; 16] = [
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "rtf", "jpg", "jpeg", "png", "gif",
    "mp3", "mp4", "zip",
];

fn ext_is(ext: &str, list: &[&str]) -> bool {
    list.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

/// The last extension of a name and the one before it, if any.
fn extensions(name: &str) -> (Option<&str>, Option<&str>) {
    let Some((stem, last)) = name.rsplit_once('.') else { return (None, None) };
    // A leading dot makes a hidden file, not an extension.
    if stem.is_empty() {
        return (None, None);
    }
    let before = stem.rsplit_once('.').filter(|(s, _)| !s.is_empty()).map(|(_, b)| b);
    (Some(last), before)
}

/// Judges a file by its name and the first bytes of its content. `in_downloads`
/// says whether it is in a folder where downloads arrive.
pub fn judge(name: &str, head: &[u8], in_downloads: bool) -> Option<Finding> {
    let (last, before) = extensions(name);
    let program = head.starts_with(b"MZ");
    if let (Some(last), Some(before)) = (last, before)
        && (ext_is(last, &PROGRAMS) || ext_is(last, &SCRIPTS))
        && ext_is(before, &DOCUMENTS)
    {
        return Some(Finding {
            level: Level::Disguised,
            what: "a program or script with a document's extension before its own (double extension)",
        });
    }
    if program && last.is_some_and(|e| ext_is(e, &DOCUMENTS)) {
        return Some(Finding {
            level: Level::Disguised,
            what: "a Windows program named like a document or a picture",
        });
    }
    if in_downloads && last.is_some_and(|e| ext_is(e, &SCRIPTS)) {
        return Some(Finding {
            level: Level::Script,
            what: "a script that Windows would run with a double click",
        });
    }
    None
}

/// Writes a hash as 64 hex digits.
pub struct Hex<'a>(pub &'a [u8; 32]);

impl fmt::Display for Hex<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

/// One line of the quarantine index (`FoddiOS/quarantine/index`):
/// `stored-name<TAB>original-path<TAB>sha256<TAB>when<TAB>what`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry<'a> {
    pub stored: &'a str,
    pub original: &'a str,
    pub hash: &'a str,
    pub when: &'a str,
    pub what: &'a str,
}

impl<'a> Entry<'a> {
    pub fn parse(line: &'a str) -> Option<Entry<'a>> {
        let mut f = line.trim_end_matches(['\r', '\n']).splitn(5, '\t');
        let e = Entry {
            stored: f.next()?,
            original: f.next()?,
            hash: f.next()?,
            when: f.next()?,
            what: f.next()?,
        };
        (!e.stored.is_empty() && !e.original.is_empty() && e.hash.len() == 64).then_some(e)
    }
}

impl fmt::Display for Entry<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{}\t{}\t{}\t{}\t{}",
            self.stored, self.original, self.hash, self.when, self.what
        )
    }
}

/// Whether a folder is one where downloads arrive (`Downloads` or the
/// Italian `Scaricati`, at any depth).
pub fn is_downloads(dir: &str) -> bool {
    dir.rsplit('/')
        .next()
        .is_some_and(|d| d.eq_ignore_ascii_case("downloads") || d.eq_ignore_ascii_case("scaricati"))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;

    #[test]
    fn eicar_is_known() {
        // The hash of the 68-byte EICAR test string.
        let h = hex32("275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f");
        assert_eq!(known(&h), Some("the EICAR antivirus test file"));
        assert_eq!(known(&[0; 32]), None);
        assert_eq!(
            Hex(&h).to_string(),
            "275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f"
        );
    }

    #[test]
    fn disguised_and_scripts() {
        let mz = b"MZ\x90\x00";
        let j = |n, h: &[u8], d| judge(n, h, d).map(|f| f.level);
        assert_eq!(j("fattura.pdf.exe", b"", false), Some(Level::Disguised));
        assert_eq!(j("Foto.JPG.scr", mz, false), Some(Level::Disguised));
        assert_eq!(j("invoice.docx.js", b"", true), Some(Level::Disguised));
        assert_eq!(j("cv.pdf", mz, false), Some(Level::Disguised));
        assert_eq!(j("setup.exe", mz, true), None);
        assert_eq!(j("archive.tar.gz", b"", true), None);
        assert_eq!(j("my.program.exe", mz, true), None);
        assert_eq!(j("install.bat", b"@echo off", true), Some(Level::Script));
        assert_eq!(j("install.bat", b"@echo off", false), None);
        assert_eq!(j(".profile", b"", true), None);
        assert_eq!(j("README", b"", true), None);
        assert_eq!(j("notes.txt", b"hello", true), None);
    }

    #[test]
    fn index_lines() {
        let line = "20261217-101500-eicar.com\tDownloads/eicar.com\t275a021bbfb6489e54d471899f7db9d1663fc695ec2fe2a2c4538aabf651fd0f\t2026-12-17 10:15:00\tthe EICAR antivirus test file\n";
        let e = Entry::parse(line).unwrap();
        assert_eq!(e.original, "Downloads/eicar.com");
        assert_eq!(e.to_string(), line);
        assert_eq!(Entry::parse("short\tline\n"), None);
    }

    #[test]
    fn downloads_folders() {
        assert!(is_downloads("Downloads"));
        assert!(is_downloads("Users/valerio/Scaricati"));
        assert!(!is_downloads("Documents"));
    }
}
