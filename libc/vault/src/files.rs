//! The key of the user's files (ADR-0112): 32 random bytes that `authd`
//! gives to the filesystem server after the sign-in, and whether new files
//! are to be encrypted. Both are sealed under the device key in
//! `files-key`: `FFK1`, nonce (12 bytes), the sealed key (32) and switch
//! (1), tag (16).
//!
//! Losing this file means losing the files, so there is a second copy
//! (`files-key.copy`), and a file that is there but does not open is never
//! written over.

use crate::{Error, Files, IO, KEY};
use alloc::vec::Vec;
use foddi_crypto::hash::{Sha256, hkdf_expand, hkdf_extract};
use foddi_crypto::{chacha, wipe};

pub const FILES_KEY: &str = "files-key";
pub const FILES_KEY_NEW: &str = "files-key.new";
pub const FILES_KEY_COPY: &str = "files-key.copy";

const MAGIC: &[u8; 4] = b"FFK1";
const HEAD: usize = 4 + 12;
const FILE: usize = HEAD + KEY + 1 + 16;

/// The key of the files and the user's choice.
pub struct FilesKey {
    pub key: [u8; KEY],
    /// Files are encrypted; otherwise they are being changed back, for
    /// which the key is still needed.
    pub on: bool,
}

impl Drop for FilesKey {
    fn drop(&mut self) {
        wipe(&mut self.key);
    }
}

fn sealing_key(device: &[u8; KEY]) -> [u8; 32] {
    let (mut prk, mut key) = ([0; 32], [0; 32]);
    hkdf_extract::<Sha256>(b"foddios files key", device, &mut prk);
    hkdf_expand::<Sha256>(&prk, &[b"seal"], &mut key);
    wipe(&mut prk);
    key
}

impl FilesKey {
    fn open(device: &[u8; KEY], file: &[u8]) -> Option<FilesKey> {
        if file.len() != FILE || !file.starts_with(MAGIC) {
            return None;
        }
        let nonce = file[4..HEAD].try_into().ok()?;
        let mut body = [0; KEY + 1];
        body.copy_from_slice(&file[HEAD..HEAD + KEY + 1]);
        let mut sealing = sealing_key(device);
        let ok = chacha::open(&sealing, &nonce, MAGIC, &mut body, &file[HEAD + KEY + 1..]);
        wipe(&mut sealing);
        let mut key = [0; KEY];
        key.copy_from_slice(&body[..KEY]);
        let found = FilesKey { key, on: body[KEY] == 1 };
        wipe(&mut body);
        ok.then_some(found)
    }

    fn seal(&self, device: &[u8; KEY], random: &mut dyn FnMut(&mut [u8])) -> Vec<u8> {
        let mut nonce = [0; 12];
        random(&mut nonce);
        let mut body = [0; KEY + 1];
        body[..KEY].copy_from_slice(&self.key);
        body[KEY] = self.on as u8;
        let mut sealing = sealing_key(device);
        let tag = chacha::seal(&sealing, &nonce, MAGIC, &mut body);
        wipe(&mut sealing);
        let mut file = Vec::with_capacity(FILE);
        file.extend_from_slice(MAGIC);
        file.extend_from_slice(&nonce);
        file.extend_from_slice(&body);
        file.extend_from_slice(&tag);
        file
    }
}

/// Reads the key, and repairs what a power cut or a damaged sector left.
/// `Ok(None)`: files were never encrypted. `Err(Wrong)`: there is a key and
/// it does not open.
pub fn load(files: &mut impl Files, device: &[u8; KEY]) -> Result<Option<FilesKey>, Error> {
    let mut there = false;
    for name in [FILES_KEY, FILES_KEY_NEW, FILES_KEY_COPY] {
        let Some(bytes) = files.read(name) else { continue };
        // A new file on its own that does not open is a first try cut short:
        // it never counted.
        there |= name != FILES_KEY_NEW;
        let Some(found) = FilesKey::open(device, &bytes) else { continue };
        if name != FILES_KEY {
            // The first file is missing or unreadable: this one replaces it.
            if files.read(FILES_KEY).is_some() {
                let _ = files.erase(FILES_KEY);
            }
            let _ = files.write(FILES_KEY, &bytes);
        }
        if files.read(FILES_KEY).as_deref() == Some(&bytes[..]) {
            if files.read(FILES_KEY_COPY).as_deref() != Some(&bytes[..]) {
                let _ = files.write(FILES_KEY_COPY, &bytes);
            }
            if files.read(FILES_KEY_NEW).is_some() {
                let _ = files.erase(FILES_KEY_NEW);
            }
        }
        return Ok(Some(found));
    }
    if there { Err(Error::Wrong) } else { Ok(None) }
}

/// Turns the encryption of files on or off, making the key the first time.
pub fn switch(files: &mut impl Files, device: &[u8; KEY], on: bool) -> Result<FilesKey, Error> {
    let found = load(files, device)?;
    let first = found.is_none();
    let mut value = found.unwrap_or_else(|| {
        let mut key = [0; KEY];
        files.random(&mut key);
        FilesKey { key, on }
    });
    if !first && value.on == on {
        return Ok(value);
    }
    value.on = on;
    let bytes = value.seal(device, &mut |b| files.random(b));
    files.write(FILES_KEY_NEW, &bytes).map_err(Error::Disk)?;
    if files.read(FILES_KEY_NEW).as_deref() != Some(&bytes[..]) {
        return Err(Error::Disk(IO));
    }
    if !first {
        files.erase(FILES_KEY).map_err(Error::Disk)?;
    }
    // The first time nothing was erased: should there be a file after all
    // that could not be read, the disk refuses to rename over it.
    files.rename(FILES_KEY_NEW, FILES_KEY).map_err(Error::Disk)?;
    files.write(FILES_KEY_COPY, &bytes).map_err(Error::Disk)?;
    Ok(value)
}
