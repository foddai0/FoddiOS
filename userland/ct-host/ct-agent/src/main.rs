//! `ct-agent`: the guest agent of the FoddiOS container host (ADR-0056).
//!
//! It is `/init`, the only program of the container host's initramfs. At
//! boot it:
//! 1. mounts `/proc`, `/dev` (devtmpfs) and a tmpfs at `/ct`, and opens
//!    the console;
//! 2. reads the job disk (`/dev/vda`, format in `foddi-ctjob`) that
//!    containersd wrote: the image's layers and how to run it;
//! 3. applies the layers, lowest first, onto `/ct/root` with the OCI
//!    whiteout rules (`foddi-oci`), which refuse any path that leaves the
//!    tree;
//! 4. starts the container's command in new namespaces (`run.rs`),
//!    passes what it prints on to the console and keeps the last of it,
//!    waits for it, prints its exit code, writes the output and the
//!    outcome to the job disk's log and result regions for containersd and
//!    powers the guest off.
//!
//! Every line it prints starts with `ct-agent: `, so containersd and the
//! tests can tell them from the container's own output.

#![no_std]
#![no_main]

extern crate alloc;

mod run;
mod tree;
mod volume;

use alloc::vec;
use alloc::vec::Vec;
use foddi_ctjob::{Compression, Header, Outcome, Spec};
use foddi_oci::digest::{Algorithm, Digest};
use foddi_oci::layer::{self, Limits};
use foddi_oci::manifest;
use linux_rt::sys::*;
use linux_rt::{Start, println};

linux_rt::entry!(main);

const DISK: &str = "/dev/vda";
/// The largest layer blob read, and the most a layer may unpack to: the
/// guest's tmpfs lives in its memory anyway.
const MAX_BLOB: u64 = 1 << 30;
const MAX_UNPACKED: usize = 2 << 30;

fn mount_base() -> Result<()> {
    for (dir, mode) in [("/proc", 0o555), ("/dev", 0o755), ("/ct", 0o700)] {
        match mkdirat(AT_FDCWD, dir, mode) {
            Ok(()) | Err(EEXIST) => {}
            Err(e) => return Err(e),
        }
    }
    mount("proc", "/proc", "proc", MS_NOSUID | MS_NODEV | MS_NOEXEC, "")?;
    mount("devtmpfs", "/dev", "devtmpfs", MS_NOSUID, "")?;
    mount("tmpfs", "/ct", "tmpfs", MS_NOSUID | MS_NODEV, "mode=700,size=90%")?;
    // The kernel found no /dev/console in the initramfs, so init has no
    // standard streams yet.
    let console = openat(AT_FDCWD, "/dev/console", O_RDWR | O_NOCTTY, 0)?;
    for fd in 0..3 {
        dup2(console, fd)?;
    }
    if console > 2 {
        close(console);
    }
    mkdirat(AT_FDCWD, run::ROOT, 0o755)
}

fn read_at(fd: i32, at: u64, len: u64) -> Result<Vec<u8>> {
    let mut out = vec![0u8; len as usize];
    let mut done = 0;
    while done < out.len() {
        match pread(fd, &mut out[done..], at + done as u64) {
            Ok(0) => return Err(5), // EIO: shorter than the header said
            Ok(n) => done += n,
            Err(EINTR) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

struct Job {
    spec: Spec,
    layers: usize,
    volumes: Vec<volume::Volume>,
}

/// Records how the job ended on the disk, then stops the guest.
fn finish(disk: Option<i32>, outcome: Outcome) -> ! {
    finish_with(disk, outcome, &[])
}

fn finish_with(disk: Option<i32>, outcome: Outcome, output: &[u8]) -> ! {
    if let Some(fd) = disk {
        let log = foddi_ctjob::encode_log(output);
        let at = seek_end(fd).map(foddi_ctjob::log_offset);
        if at.is_err() || at.is_ok_and(|at| pwrite(fd, &log, at) != Ok(log.len())) {
            println!("ct-agent: cannot write the output to the job disk");
        }
        let sector = outcome.encode();
        let at = seek_end(fd).map(foddi_ctjob::result_offset);
        if at.is_err()
            || at.is_ok_and(|at| pwrite(fd, &sector, at) != Ok(sector.len()))
            || fsync(fd).is_err()
        {
            println!("ct-agent: cannot write the result to the job disk");
        }
    }
    power_off()
}

fn unpack(fd: i32) -> core::result::Result<Job, &'static str> {
    let size = seek_end(fd).map_err(|_| "cannot read the job disk")?;
    let head =
        read_at(fd, 0, foddi_ctjob::HEADER as u64).map_err(|_| "cannot read the job disk")?;
    let n = Header::size(&head).map_err(|_| "the disk is not a job disk")?;
    let head = read_at(fd, 0, n as u64).map_err(|_| "cannot read the job disk")?;
    let header = Header::parse(&head, size).map_err(|_| "the job disk is malformed")?;
    let spec = read_at(fd, header.spec_offset, header.spec_length)
        .map_err(|_| "cannot read the job disk")?;
    let spec = Spec::parse(&spec).map_err(|_| "the run spec is malformed")?;

    // The records after the image's layers are the volumes' archives.
    let paths = volume::paths(&spec)?;
    let Some(n_layers) = header.layers.len().checked_sub(paths.len()) else {
        return Err("the job disk is malformed");
    };
    let mut volumes = Vec::new();
    for (i, (path, l)) in paths.into_iter().zip(&header.layers[n_layers..]).enumerate() {
        if l.length > MAX_BLOB || l.compression != Compression::None {
            return Err("a volume is too large");
        }
        let archive = read_at(fd, l.offset, l.length).map_err(|_| "cannot read a volume")?;
        let new = volume::unpack(i, &archive)?;
        volumes.push(volume::Volume { path, new });
    }
    if !volumes.is_empty() {
        println!("ct-agent: {} volumes ready", volumes.len());
    }

    let mut root = tree::Tree::open(run::ROOT).map_err(|_| "cannot open the root folder")?;
    let limits = Limits { max_entries: 500_000, max_bytes: MAX_UNPACKED as u64 };
    for (i, l) in header.layers[..n_layers].iter().enumerate() {
        if l.length > MAX_BLOB {
            return Err("a layer is too large");
        }
        let blob = read_at(fd, l.offset, l.length).map_err(|_| "cannot read a layer")?;
        let compression = match l.compression {
            Compression::None => manifest::Compression::None,
            Compression::Gzip => manifest::Compression::Gzip,
        };
        let tar = layer::decompress(&blob, compression, MAX_UNPACKED)
            .map_err(|_| "a layer does not decompress")?;
        drop(blob);
        let stats = layer::apply(&tar, &mut root, limits).map_err(|e| match e {
            foddi_oci::Error::BadPath
            | foddi_oci::Error::PathThroughLink
            | foddi_oci::Error::BadLink => "a layer would write outside its tree",
            foddi_oci::Error::Write => {
                "the container's files could not be written (out of memory?)"
            }
            foddi_oci::Error::TooLarge => "a layer is too large",
            _ => "a layer is not a valid tar archive",
        })?;
        println!(
            "ct-agent: layer {}: {} entries, {} bytes, {} whiteouts",
            i + 1,
            stats.entries,
            stats.bytes,
            stats.whiteouts
        );
    }
    if root.devices_skipped > 0 {
        println!("ct-agent: {} device nodes in the image were left out", root.devices_skipped);
    }
    Ok(Job { spec, layers: n_layers, volumes })
}

/// Writes the volumes' archives to the job disk's volume region (every
/// process of the container has ended).
fn save_volumes(disk: i32, job: &Job) {
    if job.volumes.is_empty() {
        return;
    }
    let out = job.spec.volume_out;
    let Ok(at) = seek_end(disk).map(|size| foddi_ctjob::volume_offset(size, out)) else { return };
    let room = (out as usize).saturating_sub(foddi_ctjob::VOLUME_HEAD);
    let each = foddi_ctjob::MAX_VOLUME_ARCHIVE as usize;
    let head = match volume::pack_all(&job.volumes, each, room) {
        Ok(archives) => {
            let mut pos = at + foddi_ctjob::VOLUME_HEAD as u64;
            let mut sums = Vec::new();
            for a in &archives {
                if pwrite_all(disk, a, pos).is_err() {
                    println!("ct-agent: cannot write the volumes to the job disk");
                    return;
                }
                pos += a.len() as u64;
                let d = Digest::of(Algorithm::Sha256, a);
                let mut sum = [0u8; 32];
                sum.copy_from_slice(d.bytes());
                sums.push((a.len() as u64, sum));
            }
            // The archives are on the disk before the header that names
            // them.
            if fsync(disk).is_err() {
                println!("ct-agent: cannot write the volumes to the job disk");
                return;
            }
            println!("ct-agent: {} volumes saved ({} bytes)", archives.len(), pos - at);
            foddi_ctjob::volume_head(&sums, false)
        }
        Err(volume::NotPacked::TooLarge) => {
            println!("ct-agent: the volumes grew too large and were not saved");
            foddi_ctjob::volume_head(&[], true)
        }
        Err(volume::NotPacked::Unreadable(n)) => {
            println!(
                "ct-agent: {n} entries in the volumes could not be read; the volumes were not saved"
            );
            foddi_ctjob::volume_head(&[], true)
        }
    };
    if pwrite_all(disk, &head, at).is_err() || fsync(disk).is_err() {
        println!("ct-agent: cannot write the volumes to the job disk");
    }
}

fn pwrite_all(fd: i32, mut data: &[u8], mut at: u64) -> Result<()> {
    while !data.is_empty() {
        match pwrite(fd, data, at) {
            Ok(0) => return Err(5),
            Ok(n) => {
                data = &data[n..];
                at += n as u64;
            }
            Err(EINTR) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// The exit code a shell would report for a wait status.
fn exit_code(status: i32) -> i32 {
    match status & 0x7f {
        0 => (status >> 8) & 0xff,
        sig => 128 + sig,
    }
}

fn main(_start: Start) -> i32 {
    if let Err(e) = mount_base() {
        // No console to say it on: the kernel's panic for init's exit
        // shows the code.
        return 100 + e.min(27);
    }
    umask(0o022);
    println!("ct-agent: the container host is up");
    let Ok(disk) = openat(AT_FDCWD, DISK, O_RDWR, 0) else {
        println!("ct-agent: cannot prepare the container: no job disk");
        finish(None, Outcome::NotPrepared);
    };
    let job = match unpack(disk) {
        Ok(j) => j,
        Err(why) => {
            println!("ct-agent: cannot prepare the container: {why}");
            finish(Some(disk), Outcome::NotPrepared);
        }
    };
    println!("ct-agent: the image is ready ({} layers)", job.layers);
    run::network();
    // The child reports a failed start through this pipe; a successful
    // execve closes it.
    let (Ok((report_r, report_w)), Ok((out_r, out_w))) = (pipe_cloexec(), pipe_cloexec()) else {
        println!("ct-agent: cannot create a pipe");
        finish(Some(disk), Outcome::NotPrepared);
    };
    let child = match fork_with(CLONE_NEWPID | CLONE_NEWNS | CLONE_NEWUTS | CLONE_NEWIPC) {
        Ok(0) => {
            close(report_r);
            close(out_r);
            close(disk);
            // The container's output goes to the agent, which passes it on.
            if dup2(out_w, 1).is_err() || dup2(out_w, 2).is_err() {
                exit(127);
            }
            close(out_w);
            let run::Failed(what, e) = run::start(&job.spec, &job.volumes);
            println!("ct-agent: cannot {what} (error {e})");
            let _ = write(report_w, &e.to_le_bytes());
            exit(127);
        }
        Ok(pid) => pid,
        Err(e) => {
            println!("ct-agent: cannot create the container's namespaces (error {e})");
            finish(Some(disk), Outcome::NotStarted(e));
        }
    };
    close(report_w);
    close(out_w);
    let mut report = [0u8; 4];
    let start_error = loop {
        match read(report_r, &mut report) {
            Ok(4) => break Some(i32::from_le_bytes(report)),
            Err(EINTR) => {}
            _ => break None,
        }
    };
    close(report_r);
    if start_error.is_none() {
        println!("ct-agent: the container is running");
    }
    // Until every process of the container has closed its output (they
    // all end when its first process does: it is the PID namespace's
    // init).
    let mut output = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    // While it fits, each piece also goes to the log region at once, so
    // that containersd can show it while the container runs; past
    // LOG_MAX only the end is kept, written when the container ends.
    let log_at = seek_end(disk).map(foddi_ctjob::log_offset).ok();
    let mut live = 0usize;
    loop {
        match read(out_r, &mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let _ = linux_rt::write_all(1, &buf[..n]);
                if let Some(at) = log_at
                    && live + n <= foddi_ctjob::LOG_MAX
                {
                    let data = at + foddi_ctjob::LOG_DATA + live as u64;
                    if pwrite(disk, &buf[..n], data) == Ok(n) {
                        live += n;
                        let _ = pwrite(disk, &foddi_ctjob::log_head(live, false), at);
                        let _ = fsync(disk);
                    }
                }
                output.extend_from_slice(&buf[..n]);
                if output.len() > 2 * foddi_ctjob::LOG_MAX {
                    output.drain(..output.len() - foddi_ctjob::LOG_MAX);
                }
            }
            Err(EINTR) => {}
            Err(_) => break,
        }
    }
    close(out_r);
    let mut code = 255;
    loop {
        match wait_any() {
            Ok((pid, status)) if pid == child => {
                code = exit_code(status);
                break;
            }
            Ok(_) | Err(EINTR) => {}
            Err(_) => break,
        }
    }
    save_volumes(disk, &job);
    match start_error {
        Some(e) => finish_with(Some(disk), Outcome::NotStarted(e), &output),
        None => {
            println!("ct-agent: the container exited with code {code}");
            finish_with(Some(disk), Outcome::Exited(code), &output)
        }
    }
}
