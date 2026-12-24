//! `authd`: keeps the user's password and what it protects (ADR-0096).
//!
//! The keys of the AI services and the apps' secrets are sealed under the
//! device key. `authd` is
//! the only program that reads or writes that key (`FoddiOS/device-key`
//! without a password, `FoddiOS/user-keys` with one) and hands it to the
//! services that need it after the user has signed in. It also keeps the
//! apps' own secrets (`FoddiOS/secrets/`), one file per app. The rules are
//! in the host-tested crate `foddi-vault`; this program adds the disk, the
//! messages and who may send which.
//!
//! Protocol: `libfoddi::auth`. Capabilities: 0 = its endpoint (RECV),
//! 1 = vfs (SEND), 2 = the server of `/disk` under a badge of its own, for
//! the key of the encrypted files (ADR-0112). It has no network and no other service. It never logs a
//! password, a key, a recovery code or the name of a secret.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::vec::Vec;
use foddi_backup::keys::{new_recovery_code, normalize_recovery_code};
use foddi_crypto::wipe;
use foddi_vault::attempts::Attempts;
use foddi_vault::files::{self, FilesKey};
use foddi_vault::keyfile::DEFAULT_COST;
use foddi_vault::secrets::{self, Secrets, app_key};
use foddi_vault::{Error, Files, PASSWORD_MAX, Vault};
use libfoddi::auth::*;
use libfoddi::fs::{self, Mount};
use libfoddi::ipc::{self, Handle, Message, NO_CAP};
use libfoddi::println;
use libfoddi::syscall::{
    self, EACCES, EAGAIN, EBUSY, EEXIST, EINVAL, EIO, ENODEV, ENOENT, ENOMEM, ENOSPC, EPERM,
};

libfoddi::entry!(main);
libfoddi::heap!();

const ENDPOINT: Handle = 0;
const VFS: Handle = 1;
const FAT: Handle = 2;
const DISK_BUF: u64 = 0x1000_0000;
/// Where a request's object is mapped.
const TEXT: u64 = 0x1100_0000;
const DIR: &str = "FoddiOS";
const SECRETS_DIR: &str = "FoddiOS/secrets";
/// Read errors are tried again this often before a file counts as missing.
const READ_TRIES: usize = 5;
const MAX_WATCHERS: usize = 16;

/// The `FoddiOS` folder of the disk.
struct Disk {
    mount: Mount,
}

impl Disk {
    fn read_path(&mut self, path: &str, max: usize) -> Option<Vec<u8>> {
        for t in 0..READ_TRIES {
            let result = self.mount.open(path).and_then(|f| {
                let size = (f.size as usize).min(max);
                self.mount.close(f);
                // One allocation, so nothing is left behind by growing.
                let mut buf = alloc::vec![0u8; size];
                let n = self.mount.read_file(path, &mut buf)?;
                buf.truncate(n);
                Ok(buf)
            });
            match result {
                Ok(buf) => return Some(buf),
                Err(ENOENT | ENODEV) => return None,
                Err(e) => println!("authd: cannot read {path}: error {e}"),
            }
            if t + 1 < READ_TRIES {
                syscall::sleep_ms(200);
            }
        }
        None
    }

    fn write_path(&mut self, path: &str, data: &[u8]) -> Result<(), i64> {
        for dir in [DIR, SECRETS_DIR] {
            if dir == SECRETS_DIR && !path.starts_with(SECRETS_DIR) {
                break;
            }
            match self.mount.create(dir, true) {
                Ok(f) => self.mount.close(f),
                Err(EEXIST) => {}
                Err(e) => return Err(e),
            }
        }
        self.mount.save(path, data)
    }

    fn erase_path(&mut self, path: &str) -> Result<(), i64> {
        let mut f = self.mount.open(path)?;
        // Zeroes over the old bytes first: removing only frees them. Not a
        // secure erase: flash disks may keep old blocks (ADR-0096).
        let zeros = alloc::vec![0u8; (f.size as usize).min(secrets::FILE_MAX)];
        let written = self.mount.write_all(&mut f, 0, &zeros);
        self.mount.close(f);
        written.and_then(|()| self.mount.remove(path))
    }
}

impl Files for Disk {
    fn read(&mut self, name: &str) -> Option<Vec<u8>> {
        self.read_path(&format!("{DIR}/{name}"), 4096)
    }
    fn write(&mut self, name: &str, data: &[u8]) -> Result<(), i64> {
        self.write_path(&format!("{DIR}/{name}"), data)
    }
    fn rename(&mut self, from: &str, to: &str) -> Result<(), i64> {
        self.mount.rename(&format!("{DIR}/{from}"), &format!("{DIR}/{to}"))
    }
    fn erase(&mut self, name: &str) -> Result<(), i64> {
        self.erase_path(&format!("{DIR}/{name}"))
    }
    fn random(&mut self, out: &mut [u8]) {
        syscall::random(out);
    }
}

struct Rng;
impl foddi_backup::Rng for Rng {
    fn fill(&mut self, out: &mut [u8]) {
        syscall::random(out);
    }
}

fn errno(e: Error) -> i64 {
    match e {
        Error::Wrong => EACCES,
        Error::Invalid => EINVAL,
        Error::Locked => EAGAIN,
        Error::NoPassword => ENOENT,
        Error::Disk(e) => e,
        Error::Memory => ENOMEM,
    }
}

/// Bytes that are wiped when they are no longer needed.
struct Secret(Vec<u8>);
impl Secret {
    fn text(&self) -> Result<&str, i64> {
        core::str::from_utf8(&self.0).map_err(|_| EINVAL)
    }
}
impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// The object of a request, mapped while the request is answered.
struct Text {
    mem: Handle,
}

impl Text {
    fn map(cap: u64) -> Result<Text, i64> {
        if cap == NO_CAP {
            return Err(EINVAL);
        }
        let mem = cap as Handle;
        match ipc::mem_map(mem, TEXT) {
            Ok(size) if size as usize >= PAGE => Ok(Text { mem }),
            r => {
                if r.is_ok() {
                    let _ = ipc::mem_unmap(TEXT);
                }
                let _ = ipc::cap_close(mem);
                Err(EINVAL)
            }
        }
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: mapped writable at TEXT with at least PAGE bytes until
        // drop; one thread, and one Text at a time.
        unsafe { core::slice::from_raw_parts_mut(TEXT as *mut u8, PAGE) }
    }

    /// Takes the request's two parts out of the object and zeroes it: the
    /// caller could change it while it is being checked.
    fn take(&mut self, msg: &Message, max: [usize; 2]) -> Result<[Secret; 2], i64> {
        let [a, b] = [msg.data[0] as usize, msg.data[1] as usize];
        let ok = a <= max[0] && b <= max[1] && a + b <= PAGE;
        let bytes = self.bytes();
        let parts = ok.then(|| [Secret(bytes[..a].to_vec()), Secret(bytes[a..a + b].to_vec())]);
        wipe(bytes);
        parts.ok_or(EINVAL)
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        let _ = ipc::mem_unmap(TEXT);
        let _ = ipc::cap_close(self.mem);
    }
}

struct Authd {
    vault: Vault<Disk>,
    attempts: Attempts,
    /// Who asked to hear about the sign-in: badge, notification, bits.
    watchers: Vec<(u64, Handle, u64)>,
    /// The user's files are encrypted.
    files_on: bool,
    /// Their key does not open, or it is gone while there are such files.
    files_damaged: bool,
}

impl Authd {
    /// Refuses while sign-in is paused; the pause goes into the reply.
    fn may_try(&self, reply: &mut Message) -> Result<(), i64> {
        reply.data[1] = self.attempts.wait(syscall::uptime_ms());
        if reply.data[1] > 0 { Err(EBUSY) } else { Ok(()) }
    }

    /// Counts the result of a try that needed the password or the code.
    fn tried(
        &mut self,
        result: Result<(), Error>,
        what: &str,
        reply: &mut Message,
    ) -> Result<(), i64> {
        match result {
            Ok(()) => self.attempts.right(),
            Err(Error::Wrong) => {
                let pause = self.attempts.wrong(syscall::uptime_ms());
                println!("authd: wrong {what}");
                if pause > 0 {
                    println!("authd: sign-in paused for {} s", pause / 1000);
                }
                reply.data[1] = pause;
            }
            Err(_) => {}
        }
        result.map_err(errno)
    }

    /// Gives the server of the disk the key of the encrypted files, if the
    /// user ever turned that on.
    fn open_files(&mut self) {
        let Ok(mut device) = self.vault.key() else { return };
        let found = files::load(&mut self.vault.files, &device);
        wipe(&mut device);
        match found {
            Ok(Some(key)) => {
                if let Err(e) = self.hand_over(&key) {
                    println!("authd: the encrypted files stay closed: error {e}");
                }
            }
            Ok(None) => {}
            Err(_) => {
                self.files_damaged = true;
                println!("authd: the key of the encrypted files does not open");
            }
        }
    }

    fn hand_over(&mut self, key: &FilesKey) -> Result<(), i64> {
        let mut msg = Message::new(fs::FS_ENCRYPT);
        msg.data[0] = key.on as u64;
        for (w, b) in msg.data[1..].iter_mut().zip(key.key.chunks_exact(8)) {
            *w = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        }
        let result = ipc::call(FAT, &mut msg).and_then(|()| fs::check(&msg));
        wipe_words(&mut msg.data);
        result?;
        self.files_on = key.on;
        Ok(())
    }

    fn any_encrypted(&self) -> Result<bool, i64> {
        let mut msg = Message::new(fs::FS_ANY_ENCRYPTED);
        ipc::call(FAT, &mut msg).and_then(|()| fs::check(&msg))?;
        Ok(msg.data[0] == 1)
    }

    /// The user turns the encryption of files on or off.
    fn encrypt_files(&mut self, on: bool) -> Result<(), i64> {
        if on && !self.vault.has_password() {
            return Err(ENOENT);
        }
        let mut device = self.vault.key().map_err(errno)?;
        let first = matches!(files::load(&mut self.vault.files, &device), Ok(None));
        // A new key would hide that the one of these files is lost, and
        // changing them back with it would destroy them.
        if first {
            let lost = self.any_encrypted();
            if !matches!(lost, Ok(false)) {
                wipe(&mut device);
            }
            if lost? {
                self.files_damaged = true;
                println!("authd: there are encrypted files and their key is missing");
                return Err(EACCES);
            }
        }
        let key = files::switch(&mut self.vault.files, &device, on);
        wipe(&mut device);
        self.hand_over(&key.map_err(errno)?)?;
        println!("authd: encryption of the user's files turned {}", if on { "on" } else { "off" });
        Ok(())
    }

    /// Tells the services that the device key can be had.
    fn opened(&mut self) {
        self.open_files();
        for &(_, n, bits) in &self.watchers {
            let _ = ipc::notify_signal(n, bits);
        }
    }

    /// Puts the new recovery code into the object, for the user to write
    /// down.
    fn answer_code(text: &mut Text, code: &str, reply: &mut Message) {
        text.bytes()[..code.len()].copy_from_slice(code.as_bytes());
        reply.data[1] = code.len() as u64;
    }

    /// Sets, changes or recovers the password.
    fn change(&mut self, msg: &Message, reply: &mut Message) -> Result<(), i64> {
        let mut text = Text::map(msg.cap)?;
        let [old, new] = text.take(msg, [PASSWORD_MAX, PASSWORD_MAX])?;
        let (old, new) = (old.text()?, new.text()?);
        let recovering = msg.label == AUTH_RECOVER;
        let had = self.vault.has_password();
        if had {
            self.may_try(reply)?;
        }
        let was_open = self.vault.is_open();
        let code = Secret(new_recovery_code(&mut Rng).into_bytes());
        let plain = Secret(normalize_recovery_code(code.text()?).into_bytes());
        let (result, what) = if recovering {
            let typed = Secret(normalize_recovery_code(old).into_bytes());
            (self.vault.recover(typed.text()?, new, plain.text()?), "recovery code")
        } else {
            (self.vault.set_password(old, new, plain.text()?), "password")
        };
        self.tried(result, what, reply)?;
        println!(
            "authd: password {}",
            match (recovering, had) {
                (true, _) => "replaced with the recovery code",
                (_, true) => "changed",
                _ => "set, the device key is encrypted with it",
            }
        );
        if !was_open {
            self.opened();
        }
        Self::answer_code(&mut text, code.text()?, reply);
        Ok(())
    }

    fn sign_in(&mut self, msg: &Message, reply: &mut Message) -> Result<(), i64> {
        let mut text = Text::map(msg.cap)?;
        let [password, _] = text.take(msg, [PASSWORD_MAX, 0])?;
        self.may_try(reply)?;
        let was_open = self.vault.is_open();
        let result = self.vault.sign_in(password.text()?);
        self.tried(result, "password", reply)?;
        println!("authd: password accepted");
        if !was_open {
            self.opened();
        }
        Ok(())
    }

    fn remove(&mut self, msg: &Message, reply: &mut Message) -> Result<(), i64> {
        let mut text = Text::map(msg.cap)?;
        let [password, _] = text.take(msg, [PASSWORD_MAX, 0])?;
        self.may_try(reply)?;
        let was_open = self.vault.is_open();
        let result = self.vault.remove_password(password.text()?);
        self.tried(result, "password", reply)?;
        println!("authd: password removed");
        if !was_open {
            self.opened();
        }
        Ok(())
    }

    /// An app's own secrets. The file is read each time: they are few and
    /// asked for seldom, and nothing opened stays in memory.
    fn secret(&mut self, badge: u64, msg: &Message, reply: &mut Message) -> Result<(), i64> {
        let mut text = Text::map(msg.cap)?;
        let [name, value] = text.take(msg, [secrets::NAME_MAX, secrets::VALUE_MAX])?;
        if name.0.is_empty() {
            return Err(EINVAL);
        }
        // Without a disk nothing lasts, and the app has to say so.
        if self.vault.files.mount.statfs().is_err() {
            return Err(ENODEV);
        }
        let app = badge & !BADGE_APP;
        let mut device = self.vault.key().map_err(errno)?;
        let key = Secret(app_key(&device, app).to_vec());
        wipe(&mut device);
        let key: &[u8; 32] = key.0[..].try_into().map_err(|_| EIO)?;
        let path = format!("{SECRETS_DIR}/{app:016x}.bin");
        let disk = &mut self.vault.files;
        let mut all = match disk.read_path(&path, secrets::FILE_MAX) {
            None => Secrets::default(),
            Some(file) => Secrets::open(key, &file).unwrap_or_else(|| {
                println!("authd: an app's secrets cannot be opened: it starts with none");
                Secrets::default()
            }),
        };
        match msg.label {
            SECRET_GET => {
                let v = all.get(&name.0).ok_or(ENOENT)?;
                text.bytes()[..v.len()].copy_from_slice(v);
                reply.data[1] = v.len() as u64;
                return Ok(());
            }
            SECRET_PUT if !all.put(&name.0, &value.0) => return Err(ENOSPC),
            SECRET_DELETE if !all.delete(&name.0) => return Err(ENOENT),
            _ => {}
        }
        if all.is_empty() {
            return disk.erase_path(&path);
        }
        let file = all.seal(key, &mut |b| syscall::random(b));
        disk.write_path(&path, &file)
    }

    fn handle(&mut self, badge: u64, msg: &Message, reply: &mut Message) -> Result<(), i64> {
        let user = badge == BADGE_SHELL || badge == BADGE_SETTINGS;
        let service = badge == BADGE_CLAUDE || badge == BADGE_BACKUP;
        match msg.label {
            AUTH_STATUS if user => {
                reply.data[0] = if self.vault.has_password() { HAS_PASSWORD } else { 0 }
                    | if self.vault.is_open() { OPEN } else { 0 };
                reply.data[1] = self.attempts.wait(syscall::uptime_ms());
                reply.data[2] = self.vault.files.mount.statfs().is_ok() as u64;
                reply.data[3] = if self.files_on { FILES_ON } else { 0 }
                    | if self.files_damaged { FILES_DAMAGED } else { 0 };
                Ok(())
            }
            AUTH_SET if user => self.change(msg, reply),
            AUTH_REMOVE if user => self.remove(msg, reply),
            AUTH_ENCRYPT_FILES if badge == BADGE_SETTINGS => self.encrypt_files(msg.data[0] == 1),
            AUTH_SIGN_IN | AUTH_RECOVER if badge == BADGE_SHELL => {
                if msg.label == AUTH_SIGN_IN {
                    self.sign_in(msg, reply)
                } else {
                    self.change(msg, reply)
                }
            }
            AUTH_KEY if service => {
                let mut key = self.vault.key().map_err(errno)?;
                for (w, b) in reply.data.iter_mut().zip(key.chunks_exact(8)) {
                    *w = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
                }
                wipe(&mut key);
                Ok(())
            }
            AUTH_WATCH if (service || badge & BADGE_APP != 0) && msg.cap != NO_CAP => {
                // One for each program: a restarted one watches again, and
                // none can push another out.
                if let Some(i) = self.watchers.iter().position(|w| w.0 == badge) {
                    let _ = ipc::cap_close(self.watchers.swap_remove(i).1);
                }
                if self.watchers.len() == MAX_WATCHERS {
                    let _ = ipc::cap_close(msg.cap as Handle);
                    return Err(ENOSPC);
                }
                self.watchers.push((badge, msg.cap as Handle, msg.data[0]));
                reply.data[0] = self.vault.is_open() as u64;
                Ok(())
            }
            SECRET_PUT | SECRET_GET | SECRET_DELETE if badge & BADGE_APP != 0 => {
                self.secret(badge, msg, reply)
            }
            _ => {
                if msg.cap != NO_CAP {
                    let _ = ipc::cap_close(msg.cap as Handle);
                }
                println!("authd: refused request {} from badge {badge:#x}", msg.label);
                Err(EPERM)
            }
        }
    }
}

fn main() -> i32 {
    let mount = match Mount::connect(VFS, "disk", DISK_BUF) {
        Ok(m) => m,
        Err(e) => {
            println!("authd: cannot reach the disk: error {e}");
            return 1;
        }
    };
    let vault = Vault::load(Disk { mount }, DEFAULT_COST);
    if let Some(note) = vault.note {
        println!("authd: {note}");
    }
    println!(
        "authd: ready, {}",
        if vault.has_password() { "waiting for the password" } else { "no password" }
    );
    let mut s = Authd {
        vault,
        attempts: Attempts::new(),
        watchers: Vec::new(),
        files_on: false,
        files_damaged: false,
    };
    if s.vault.is_open() && s.vault.files.read(files::FILES_KEY).is_some() {
        // No password any more: the files open without a sign-in.
        s.open_files();
    }
    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        if let Err(e) = s.handle(badge, &msg, &mut reply) {
            reply.label = e as u64;
        }
        let _ = ipc::reply(token, &reply);
        wipe_words(&mut reply.data);
        msg = Message::new(0);
        let Ok(next) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        (token, badge) = next;
    }
}

/// The reply may have held the device key.
fn wipe_words(words: &mut [u64]) {
    for w in words {
        // SAFETY: a valid, exclusive reference; volatile, so that the
        // compiler keeps the write.
        unsafe { core::ptr::write_volatile(w, 0) };
    }
}
