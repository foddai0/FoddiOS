//! `.m3u` and `.m3u8` playlists: one path a line, and lines that start
//! with `#` for other things.

use alloc::string::String;
use alloc::vec::Vec;

/// The largest playlist read, and the most songs taken from one.
pub const FILE_MAX: usize = 256 * 1024;
const SONGS_MAX: usize = 2000;

/// The paths in the playlist `text`, which is in the folder `dir`, from
/// the root of the same disk. Those that lead elsewhere (another drive,
/// the internet, above the root) are left out.
pub fn paths(text: &[u8], dir: &str) -> Vec<String> {
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
    let mut out = Vec::new();
    for line in text.split(|b| *b == b'\n' || *b == b'\r') {
        // Old playlists are in Latin-1.
        let line = match core::str::from_utf8(line) {
            Ok(s) => String::from(s),
            Err(_) => line.iter().map(|b| *b as char).collect(),
        };
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.contains(':') {
            continue;
        }
        if let Some(p) = resolve(dir, line) {
            out.push(p);
        }
        if out.len() == SONGS_MAX {
            break;
        }
    }
    out
}

fn resolve(dir: &str, path: &str) -> Option<String> {
    let absolute = path.starts_with(['/', '\\']);
    let mut parts: Vec<&str> = Vec::new();
    if !absolute {
        parts.extend(dir.split('/').filter(|p| !p.is_empty()));
    }
    for p in path.split(['/', '\\']) {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    if parts.is_empty() { None } else { Some(parts.join("/")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_paths() {
        let t = b"\xef\xbb\xbf#EXTM3U\r\n#EXTINF:3,Uno\r\nuno.flac\r\nLe Rotte\\due.wav\n\n\
            ../Altro/tre.wav\n../../../etc/x\nhttp://example.org/a.mp3\nC:\\m\\q.wav\n/Music/4.wav\nperch\xe9.wav";
        assert_eq!(
            paths(t, "Music/Liste"),
            [
                "Music/Liste/uno.flac",
                "Music/Liste/Le Rotte/due.wav",
                "Music/Altro/tre.wav",
                "Music/4.wav",
                "Music/Liste/perché.wav"
            ]
        );
        assert!(paths(b"", "Music").is_empty());
        assert!(paths(b"..", "Music").is_empty());
    }
}
