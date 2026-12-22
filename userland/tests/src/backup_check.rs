//! Backup check (S7, ADR-0058). Runs only when a USB disk is mounted (the
//! USB boot test attaches one). Through backupd it sets up a plan that
//! backs up `/disk/BackupTest` to `/usb/BackupCheck` (primary) and
//! `/disk/FoddiOS-Replica` (replica), runs it, changes a file, runs it
//! again, restores the first snapshot and compares the bytes, then joins
//! the replica alone and restores the second snapshot from it. Then it
//! forgets the plan and removes its folders. The passphrase is random,
//! made at run time.
//!
//! In the network boot test the disk holds `backup-net-test` (credentials
//! made for that run by the Makefile, also given to the stand-in servers
//! of `tools/nethelper.py`). Then the plan has a WebDAV primary and an S3
//! replica instead, and the second snapshot is restored from the S3
//! replica alone. Last, an SMB leg: the check adds an account with a
//! random password to `FoddiOS/accounts` and backs up to the `Disk` share
//! of this same machine's smbd, reached through the host's port forward
//! (`smb://10.0.2.2:18445/Disk/...`), then restores from it. Then the
//! cloud drives: it signs in to the stand-ins for Dropbox, Google Drive
//! and OneDrive, backs up to one with the other two as replicas, and
//! restores from the last replica alone.
//!
//! Capabilities: 0 = vfs, 1 = backupd.

#![no_std]
#![no_main]

use core::fmt::Write;
use libfoddi::backup::{self as bk, TextBuf};
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::{println, syscall};

libfoddi::entry!(main);

const VFS: Handle = 0;
const BACKUPD: Handle = 1;
const BIG: usize = 300_000;

/// A small text buffer for `write!`.
struct Buf<const N: usize> {
    b: [u8; N],
    n: usize,
}
impl<const N: usize> Buf<N> {
    fn new() -> Self {
        Buf { b: [0; N], n: 0 }
    }
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.n]).unwrap_or("")
    }
}
impl<const N: usize> Write for Buf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let end = self.n + s.len();
        if end > N {
            return Err(core::fmt::Error);
        }
        self.b[self.n..end].copy_from_slice(s.as_bytes());
        self.n = end;
        Ok(())
    }
}

/// Byte `i` of the big test file (a fixed pseudo-random pattern).
fn big_byte(i: usize) -> u8 {
    let x = (i as u32).wrapping_mul(2_654_435_761) ^ (i as u32 >> 7);
    (x >> 13) as u8
}

fn write_file(m: &mut Mount, path: &str, data: &[u8]) -> bool {
    m.save(path, data).is_ok()
}

fn write_big(m: &mut Mount, path: &str) -> bool {
    let _ = m.remove(path);
    let Ok(mut f) = m.create(path, false) else { return false };
    let mut chunk = [0u8; 4096];
    let mut at = 0;
    let mut ok = true;
    while at < BIG {
        let n = (BIG - at).min(chunk.len());
        for (j, b) in chunk[..n].iter_mut().enumerate() {
            *b = big_byte(at + j);
        }
        ok &= m.write_all(&mut f, at as u64, &chunk[..n]).is_ok();
        at += n;
    }
    m.close(f);
    ok
}

fn same_text(m: &mut Mount, path: &str, want: &[u8]) -> bool {
    let Ok(f) = m.open(path) else { return false };
    let mut buf = [0u8; 64];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    f.size == want.len() as u64 && &buf[..n] == want
}

fn same_big(m: &mut Mount, path: &str) -> bool {
    let Ok(f) = m.open(path) else { return false };
    let mut buf = [0u8; 4096];
    let mut at = 0;
    let mut ok = f.size == BIG as u64;
    while ok && at < BIG {
        match m.read(&f, at as u64, &mut buf) {
            Ok(0) | Err(_) => ok = false,
            Ok(n) => {
                ok = buf[..n].iter().enumerate().all(|(j, b)| *b == big_byte(at + j));
                at += n;
            }
        }
    }
    m.close(f);
    ok && at == BIG
}

fn fail(what: &str) -> i32 {
    println!("backup-check: FAILED: {what}");
    1
}

/// The credentials of the network test: `h` is 48 hex digits.
struct NetCreds<'a> {
    user: &'a str,
    pass: &'a str,
    key: Buf<24>,
    secret: &'a str,
}

fn net_creds(h: &str) -> Option<NetCreds<'_>> {
    if h.len() != 48 || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = Buf::<24>::new();
    let _ = write!(key, "FT{}", &h[24..40]);
    key.b[..key.n].make_ascii_uppercase();
    Some(NetCreds { user: &h[..8], pass: &h[8..24], key, secret: &h[8..48] })
}

fn main() -> i32 {
    if let Ok(mut disk) = Mount::connect(VFS, "disk", 0x1000_0000) {
        let mut raw = [0u8; 64];
        let n = match disk.open("backup-net-test") {
            Ok(f) => {
                let n = disk.read(&f, 0, &mut raw).unwrap_or(0);
                disk.close(f);
                n
            }
            Err(_) => 0,
        };
        if n > 0 {
            let h = core::str::from_utf8(&raw[..n]).unwrap_or("").trim();
            let Some(c) = net_creds(h) else { return fail("bad backup-net-test") };
            let code = run_net(&mut disk, &c);
            let _ = bk::call(BACKUPD, bk::BK_FORGET);
            for dir in ["BackupTest", "BackupRestore"] {
                if remove_all(&mut disk, dir).is_err() {
                    return fail("cleaning up");
                }
            }
            if code == 0 {
                println!("backup-check: done");
            }
            return code;
        }
        disk.detach();
    }
    // The USB disk shows up a few seconds after boot.
    let mut usb = None;
    for _ in 0..40 {
        if let Ok(m) = Mount::connect(VFS, "usb", 0x3000_0000) {
            usb = Some(m);
            break;
        }
        syscall::sleep_ms(500);
    }
    // Only the stick of the USB test (it holds usb.txt) is used: other
    // tests plug in disks that are not FAT32 or must stay as they are.
    let Some(mut usb) = usb else {
        println!("backup-check: no USB disk, skipped");
        return 0;
    };
    let marked = match usb.open("usb.txt") {
        Ok(f) => {
            usb.close(f);
            true
        }
        Err(_) => false,
    };
    usb.detach();
    if !marked {
        println!("backup-check: not the test stick, skipped");
        return 0;
    }
    let Ok(mut disk) = Mount::connect(VFS, "disk", 0x1000_0000) else { return fail("no disk") };
    let code = run(&mut disk);
    // Leave the disk as it was, also after a failure: the desktop test that
    // follows counts its folders.
    let _ = bk::call(BACKUPD, bk::BK_FORGET);
    for dir in ["BackupTest", "BackupRestore", "BackupRestore2", "FoddiOS-Replica"] {
        if remove_all(&mut disk, dir).is_err() {
            return fail("cleaning up");
        }
    }
    if code == 0 {
        println!("backup-check: done");
    }
    code
}

fn run(disk: &mut Mount) -> i32 {
    for dir in ["BackupTest", "BackupTest/sub"] {
        if let Ok(f) = disk.create(dir, true) {
            disk.close(f);
        }
    }
    if !(write_file(disk, "BackupTest/a.txt", b"first version")
        && write_file(disk, "BackupTest/empty.txt", b"")
        && write_big(disk, "BackupTest/sub/big.bin"))
    {
        return fail("cannot write the test files");
    }
    let Ok(mut text) = TextBuf::new(0x2000_0000) else { return fail("no text buffer") };

    let mut raw = [0u8; 12];
    syscall::random(&mut raw);
    let mut req = Buf::<1024>::new();
    for b in raw {
        let _ = write!(req, "{b:02x}");
    }
    let pass_len = req.n;
    let _ = write!(
        req,
        "\nname Test\nsource /disk/BackupTest\nschedule manual\nkeep last=10\n\
         destination folder /usb/BackupCheck\ndestination folder /disk/FoddiOS-Replica\n"
    );
    let mut pass = [0u8; 24];
    pass.copy_from_slice(&req.b[..pass_len]);
    let pass = core::str::from_utf8(&pass).unwrap_or("");

    let reply = match text.call(BACKUPD, bk::BK_SETUP, req.as_str()) {
        Ok(r) => r,
        Err(e) => {
            println!("backup-check: setup refused: error {e}");
            return 1;
        }
    };
    let code_len = text.text(&reply).len();
    text.clear();
    println!("backup-check: set up, recovery code of {code_len} characters");
    if code_len != 30 {
        return fail("recovery code length");
    }

    let Ok(r1) = text.call(BACKUPD, bk::BK_RUN, "") else { return fail("first run") };
    println!(
        "backup-check: first run: {} files, {} bytes, primary {}, replica {}",
        r1.data[1],
        r1.data[2],
        bk::outcome(r1.data[5], 0),
        bk::outcome(r1.data[5], 1)
    );
    if r1.data[1] != 3
        || r1.data[2] != (13 + BIG) as u64
        || r1.data[5] != (bk::OUT_WRITTEN | bk::OUT_MIRRORED << 2)
    {
        return fail("first run results");
    }

    // A new size: the file is read again even if its time did not change.
    if !write_file(disk, "BackupTest/a.txt", b"second version") {
        return fail("cannot change a file");
    }
    let Ok(r2) = text.call(BACKUPD, bk::BK_RUN, "") else { return fail("second run") };
    println!("backup-check: second run: {} new bytes", r2.data[3]);
    if r2.data[3] == 0 || r2.data[3] > 1000 {
        return fail("second run should store only the changed file");
    }

    let Ok(s) = text.call(BACKUPD, bk::BK_SNAPSHOTS, "") else { return fail("snapshots") };
    let n = text.text(&s).lines().count();
    println!("backup-check: {n} snapshots");
    if n != 2 {
        return fail("snapshot count");
    }

    if text.call(BACKUPD, bk::BK_RESTORE, "0\nBackupTest\n/disk/BackupRestore\n").is_err() {
        return fail("restore of the first snapshot");
    }
    if !same_text(disk, "BackupRestore/BackupTest/a.txt", b"first version")
        || !same_text(disk, "BackupRestore/BackupTest/empty.txt", b"")
        || !same_big(disk, "BackupRestore/BackupTest/sub/big.bin")
    {
        return fail("restored files differ");
    }
    println!("backup-check: first snapshot restored, files match");

    // The replica alone is a complete backup.
    let mut req = Buf::<512>::new();
    let _ = write!(
        req,
        "{pass}\nname Replica\nsource /disk/BackupTest\nschedule manual\ndestination folder /disk/FoddiOS-Replica\n"
    );
    match text.call(BACKUPD, bk::BK_SETUP, req.as_str()) {
        Ok(r) if text.text(&r).is_empty() => {}
        _ => return fail("joining the replica"),
    }
    if text.call(BACKUPD, bk::BK_RESTORE, "1\nBackupTest/a.txt\n/disk/BackupRestore2\n").is_err() {
        return fail("restore from the replica");
    }
    if !same_text(disk, "BackupRestore2/a.txt", b"second version") {
        return fail("file restored from the replica differs");
    }
    println!("backup-check: restored from the replica alone");

    if bk::call(BACKUPD, bk::BK_FORGET).is_err() {
        return fail("forgetting the plan");
    }
    0
}

/// The network test: a WebDAV primary and an S3 replica.
fn run_net(disk: &mut Mount, c: &NetCreds) -> i32 {
    if let Ok(f) = disk.create("BackupTest", true) {
        disk.close(f);
    }
    if !(write_file(disk, "BackupTest/a.txt", b"first version")
        && write_big(disk, "BackupTest/big.bin"))
    {
        return fail("cannot write the test files");
    }
    let Ok(mut text) = TextBuf::new(0x2000_0000) else { return fail("no text buffer") };
    let mut raw = [0u8; 12];
    syscall::random(&mut raw);
    let mut pass = Buf::<32>::new();
    for b in raw {
        let _ = write!(pass, "{b:02x}");
    }
    // The stand-in servers live for the whole test run (BIOS, then UEFI):
    // each boot uses folders of its own.
    let mut tag_raw = [0u8; 4];
    syscall::random(&mut tag_raw);
    let mut tag = Buf::<16>::new();
    for b in tag_raw {
        let _ = write!(tag, "{b:02x}");
    }
    let mut req = Buf::<1024>::new();
    let _ = write!(
        req,
        "{}\nname Net\nsource /disk/BackupTest\nschedule manual\n\
         destination webdav https://foddios.test:8453/dav/My%20Backups/{} user={}\n\
         destination s3 https://foddios.test:8454/foddios-test/pc-{} region=eu-test-1 key={}\n\
         secret 1 {}\nsecret 2 {}\n",
        pass.as_str(),
        tag.as_str(),
        c.user,
        tag.as_str(),
        c.key.as_str(),
        c.pass,
        c.secret
    );
    let reply = match text.call(BACKUPD, bk::BK_SETUP, req.as_str()) {
        Ok(r) => r,
        Err(e) => {
            println!("backup-check: network setup refused: error {e}");
            return 1;
        }
    };
    let code_len = text.text(&reply).len();
    text.clear();
    println!("backup-check: WebDAV and S3 set up, recovery code of {code_len} characters");
    let Ok(r1) = text.call(BACKUPD, bk::BK_RUN, "") else { return fail("first network run") };
    println!(
        "backup-check: network run: {} files, {} bytes, WebDAV {}, S3 {}",
        r1.data[1],
        r1.data[2],
        bk::outcome(r1.data[5], 0),
        bk::outcome(r1.data[5], 1)
    );
    if r1.data[1] != 2 || r1.data[5] != (bk::OUT_WRITTEN | bk::OUT_MIRRORED << 2) {
        return fail("network run results");
    }
    if !write_file(disk, "BackupTest/a.txt", b"second version") {
        return fail("cannot change a file");
    }
    if text.call(BACKUPD, bk::BK_RUN, "").is_err() {
        return fail("second network run");
    }
    // The S3 replica alone holds both snapshots.
    let mut req = Buf::<1024>::new();
    let _ = write!(
        req,
        "{}\nname Replica\nsource /disk/BackupTest\nschedule manual\n\
         destination s3 https://foddios.test:8454/foddios-test/pc-{} region=eu-test-1 key={}\nsecret 1 {}\n",
        pass.as_str(),
        tag.as_str(),
        c.key.as_str(),
        c.secret
    );
    match text.call(BACKUPD, bk::BK_SETUP, req.as_str()) {
        Ok(r) if text.text(&r).is_empty() => {}
        _ => return fail("joining the S3 replica"),
    }
    text.clear();
    let Ok(s) = text.call(BACKUPD, bk::BK_SNAPSHOTS, "") else { return fail("snapshots on S3") };
    let n = text.text(&s).lines().count();
    println!("backup-check: {n} snapshots on the S3 replica");
    if n != 2 {
        return fail("snapshot count on S3");
    }
    if text.call(BACKUPD, bk::BK_RESTORE, "0\nBackupTest\n/disk/BackupRestore\n").is_err() {
        return fail("restore from S3");
    }
    if !same_text(disk, "BackupRestore/BackupTest/a.txt", b"first version")
        || !same_big(disk, "BackupRestore/BackupTest/big.bin")
    {
        return fail("files restored from S3 differ");
    }
    println!("backup-check: first snapshot restored from S3, files match");
    match run_smb(disk, &mut text, pass.as_str(), tag.as_str()) {
        0 => run_clouds(disk, &mut text, pass.as_str(), tag.as_str()),
        code => code,
    }
}

/// Backs up to this machine's own SMB server and restores from it.
fn run_smb(disk: &mut Mount, text: &mut TextBuf, pass: &str, tag: &str) -> i32 {
    // An administrator account for the check, with a password made now.
    let mut raw = [0u8; 40];
    syscall::random(&mut raw);
    let mut smb_pass = Buf::<32>::new();
    for b in &raw[..10] {
        let _ = write!(smb_pass, "{b:02x}");
    }
    let nt = foddi_smb::ntlm::nt_hash(smb_pass.as_str());
    // The web panel password hash is random bytes: nobody can sign in
    // there with it.
    let mut acc = Buf::<512>::new();
    let _ = write!(acc, "foddios-accounts 1\nuser backup admin pbkdf2=pbkdf2-sha256$1$");
    for b in &raw[10..26] {
        let _ = write!(acc, "{b:02x}");
    }
    let _ = write!(acc, "$");
    for b in raw[10..40].iter().chain(&raw[10..12]) {
        let _ = write!(acc, "{b:02x}");
    }
    let _ = write!(acc, " nt=");
    for b in nt {
        let _ = write!(acc, "{b:02x}");
    }
    let _ = write!(acc, " groups=\nend\n");
    if let Ok(f) = disk.create("FoddiOS", true) {
        disk.close(f);
    }
    if !write_file(disk, "FoddiOS/accounts", acc.as_str().as_bytes()) {
        return fail("cannot write the accounts");
    }
    let mut req = Buf::<512>::new();
    let _ = write!(
        req,
        "{pass}\nname Nas\nsource /disk/BackupTest\nschedule manual\n\
         destination smb smb://10.0.2.2:18445/Disk/BackupSmb-{tag} user=backup\nsecret 1 {}\n",
        smb_pass.as_str()
    );
    match text.call(BACKUPD, bk::BK_SETUP, req.as_str()) {
        Ok(r) => {
            let n = text.text(&r).len();
            println!("backup-check: SMB set up, recovery code of {n} characters");
        }
        Err(e) => {
            println!("backup-check: SMB setup refused: error {e}");
            return 1;
        }
    }
    text.clear();
    let Ok(r) = text.call(BACKUPD, bk::BK_RUN, "") else { return fail("SMB run") };
    println!(
        "backup-check: SMB run: {} files, {} bytes, SMB {}",
        r.data[1],
        r.data[2],
        bk::outcome(r.data[5], 0)
    );
    if r.data[1] != 2 || r.data[5] != bk::OUT_WRITTEN {
        return fail("SMB run results");
    }
    if text.call(BACKUPD, bk::BK_RESTORE, "0\nBackupTest\n/disk/BackupRestoreSmb\n").is_err() {
        return fail("restore from SMB");
    }
    if !same_text(disk, "BackupRestoreSmb/BackupTest/a.txt", b"second version")
        || !same_big(disk, "BackupRestoreSmb/BackupTest/big.bin")
    {
        return fail("files restored from SMB differ");
    }
    println!("backup-check: restored from SMB, files match");
    let mut dir = Buf::<64>::new();
    let _ = write!(dir, "BackupSmb-{tag}");
    if remove_all(disk, dir.as_str()).is_err()
        || remove_all(disk, "BackupRestoreSmb").is_err()
        || disk.remove("FoddiOS/accounts").is_err()
    {
        return fail("cleaning up the SMB leg");
    }
    0
}

/// Signs in to the stand-in for the cloud `name`.
fn sign_in(text: &mut TextBuf, name: &str) -> bool {
    let Ok(r) = text.call(BACKUPD, bk::BK_SIGNIN, name) else { return false };
    let mut code = Buf::<64>::new();
    let interval = r.data[1];
    let Some((url, user_code)) = text.text(&r).split_once('\n') else { return false };
    if user_code.is_empty() {
        // The page would show this code (tools/nethelper.py).
        let Some((_, c)) = url.split_once("code_challenge=") else { return false };
        let _ = write!(code, "ok-{}", c.get(..12).unwrap_or(""));
        // A wrong one is refused, and can be typed again.
        if text.call(BACKUPD, bk::BK_SIGNIN_POLL, "wrong").err() != Some(syscall::EACCES) {
            return false;
        }
    }
    for polls in 1..10 {
        match text.call(BACKUPD, bk::BK_SIGNIN_POLL, code.as_str()) {
            Ok(r) if r.data[1] == bk::SIGNIN_DONE => {
                println!("backup-check: signed in to {name} after {polls} poll(s)");
                return true;
            }
            Ok(_) => syscall::sleep_ms(interval * 1000),
            Err(_) => return false,
        }
    }
    false
}

/// Backs up to the three stand-in cloud drives and restores from one.
fn run_clouds(disk: &mut Mount, text: &mut TextBuf, pass: &str, tag: &str) -> i32 {
    let mut req = Buf::<512>::new();
    let _ = write!(req, "{pass}\nname Clouds\nsource /disk/BackupTest\nschedule manual\n");
    for name in bk::CLOUDS {
        let _ = writeln!(req, "destination {name} Backup-{tag}");
    }
    // Without a sign-in the plan is refused.
    if text.call(BACKUPD, bk::BK_SETUP, req.as_str()).err() != Some(syscall::EPERM) {
        return fail("a cloud plan without a sign-in should be refused");
    }
    for name in bk::CLOUDS {
        if !sign_in(text, name) {
            println!("backup-check: signing in to {name}");
            return fail("cloud sign-in");
        }
    }
    if let Err(e) = text.call(BACKUPD, bk::BK_SETUP, req.as_str()) {
        println!("backup-check: cloud setup refused: error {e}");
        return 1;
    }
    text.clear();
    let Ok(r) = text.call(BACKUPD, bk::BK_RUN, "") else { return fail("cloud run") };
    println!(
        "backup-check: cloud run: {} files, Dropbox {}, Google Drive {}, OneDrive {}",
        r.data[1],
        bk::outcome(r.data[5], 0),
        bk::outcome(r.data[5], 1),
        bk::outcome(r.data[5], 2)
    );
    if r.data[1] != 2
        || r.data[5] != (bk::OUT_WRITTEN | bk::OUT_MIRRORED << 2 | bk::OUT_MIRRORED << 4)
    {
        return fail("cloud run results");
    }
    // OneDrive alone, on a "new machine": the accounts were handed to the
    // plan, so it needs a sign-in of its own.
    let mut req = Buf::<256>::new();
    let _ = write!(
        req,
        "{pass}\nname One\nsource /disk/BackupTest\nschedule manual\ndestination onedrive Backup-{tag}\n"
    );
    if !sign_in(text, "onedrive") {
        return fail("second sign-in");
    }
    match text.call(BACKUPD, bk::BK_SETUP, req.as_str()) {
        Ok(r) if text.text(&r).is_empty() => {}
        _ => return fail("joining the OneDrive replica"),
    }
    text.clear();
    if text.call(BACKUPD, bk::BK_RESTORE, "0\nBackupTest\n/disk/BackupRestoreCloud\n").is_err() {
        return fail("restore from OneDrive");
    }
    if !same_text(disk, "BackupRestoreCloud/BackupTest/a.txt", b"second version")
        || !same_big(disk, "BackupRestoreCloud/BackupTest/big.bin")
    {
        return fail("files restored from OneDrive differ");
    }
    println!("backup-check: restored from OneDrive alone, files match");
    if remove_all(disk, "BackupRestoreCloud").is_err() {
        return fail("cleaning up the cloud leg");
    }
    0
}

/// Removes a folder and everything in it.
/// A folder that is not there is fine.
fn remove_all(m: &mut Mount, path: &str) -> Result<(), i64> {
    let Ok(dir) = m.open(path) else { return Ok(()) };
    if dir.is_dir {
        loop {
            // Always the first entry: each one is removed before the next.
            let mut child = Buf::<320>::new();
            let mut found = false;
            let mut i = 0;
            while let Some(e) = m.read_dir(&dir, i)? {
                i += 1;
                if e.name() != "." && e.name() != ".." {
                    let _ = write!(child, "{}/{}", path, e.name());
                    found = true;
                    break;
                }
            }
            if !found {
                break;
            }
            remove_all(m, child.as_str())?;
        }
    }
    m.close(dir);
    m.remove(path)
}
