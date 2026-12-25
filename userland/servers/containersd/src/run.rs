//! Running a container in the container host (ADR-0056, step 3).
//!
//! The container host is a small Linux virtual machine whose only
//! program is our agent, `ct-agent` (userland/ct-host). Its kernel and
//! initramfs are in `FoddiOS/containers/host` (`bzImage`, `initramfs.gz`,
//! `cmdline`, made by tools/mkct-host.sh); FoddiOS does not ship them yet,
//! so without them containers cannot run and containersd says so.
//!
//! To run an image, containersd writes the *job disk* (`foddi-ctjob`)
//! there as `disk.img`: the image's layer blobs, copied from the store
//! and checked against their digests again, and the run spec built from
//! the image configuration. Then it starts one `vmm` for the host, as
//! machine 30 on netd's NAT switch, waits for it to end and reads the
//! result the agent wrote in the disk's last sector. One container runs
//! at a time in this step; the disk is removed afterwards.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use foddi_ctjob::{Compression, Outcome, Spec};
use foddi_oci::digest::{Algorithm, Digest, Verifier};
use foddi_oci::manifest::{self, Compression as Layer};
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall::{EINVAL, EIO, ENOENT};

use crate::pull::{self, Failed};
use crate::store;

pub const HOST: &str = "FoddiOS/containers/host";
const HYPERVISOR: Handle = 3;
/// netd's switch port for the host (badge 0x100 + VM_NUMBER, from init).
const VM_PORT: Handle = 4;
const VM_NUMBER: u64 = 30;
/// The container host's MAC address (vmm's for machine 30).
const HOST_MAC: [u8; 6] = [0x02, 0xfd, 0, 0, 0, 0x1e];
/// Memory of the host; the container's files live in it (tmpfs).
const MEMORY_MIB: u64 = 512;
const MODE_LINUX: u64 = 1;
const SWITCH_NAT: u64 = 2;
const FOLDER_PAGE: u64 = 0x5800_0000;

fn fail(code: i64, why: impl Into<String>) -> Failed {
    Failed { code, why: why.into() }
}

/// How a run ended.
pub struct Ran {
    pub outcome: Option<Outcome>,
    /// The monitor's own exit code (0 when the guest stopped normally).
    pub monitor: i64,
    /// The last of what the container printed.
    pub output: Vec<u8>,
    /// With volumes: whether the agent saved them (`None` without).
    pub volumes_saved: Option<bool>,
}

/// The running container host's monitor, for [`stop`] (0: none).
static MONITOR: AtomicU64 = AtomicU64::new(0);
/// The size of the job disk while a container runs, else 0: the thread
/// that answers requests reads the output from it as it grows.
static LIVE: AtomicU64 = AtomicU64::new(0);
/// Whether this run's output was already read while it ran (logged once).
static LIVE_READ: AtomicBool = AtomicBool::new(false);

/// Ends the running container host, if there is one. Called from the
/// thread that answers requests while the worker waits in [`run`].
pub fn stop() -> bool {
    match MONITOR.load(Ordering::Acquire) {
        0 => false,
        p => process::terminate(p as Handle, 1).is_ok(),
    }
}

fn host_installed(disk: &mut Mount) -> bool {
    ["bzImage", "initramfs.gz"].iter().all(|f| match disk.open(&format!("{HOST}/{f}")) {
        Ok(file) => {
            disk.close(file);
            true
        }
        Err(_) => false,
    })
}

/// The run spec of `image` with the user's `args` (none: the image's
/// default command).
fn spec(image: &pull::Image, args: &[String]) -> Spec {
    let run = &image.config.run;
    let mut command = run.entrypoint.clone();
    if args.is_empty() {
        command.extend(run.cmd.iter().cloned());
    } else {
        command.extend(args.iter().cloned());
    }
    let hex = image.manifest_digest.hex();
    Spec {
        hostname: String::from(&hex[..12]),
        user: run.user.clone(),
        workdir: run.working_dir.clone(),
        args: command,
        env: run.env.clone(),
        volumes: Vec::new(),
        volume_out: 0,
    }
}

/// Writes the job disk; returns its size.
fn write_job(
    disk: &mut Mount,
    image: &pull::Image,
    spec: &Spec,
    archives: &[Vec<u8>],
) -> Result<u64, Failed> {
    let mut layers = Vec::new();
    for l in &image.manifest.layers {
        let c = match manifest::layer_compression(&l.media_type) {
            Some(Layer::None) => Compression::None,
            Some(Layer::Gzip) => Compression::Gzip,
            Some(Layer::Zstd) => {
                return Err(fail(EINVAL, "a layer uses zstd compression, not supported yet"));
            }
            None => return Err(fail(EINVAL, "a layer has an unknown media type")),
        };
        layers.push((l.size, c));
    }
    // The volumes' archives follow the layers.
    for a in archives {
        layers.push((a.len() as u64, Compression::None));
    }
    let head = foddi_ctjob::layout(spec, &layers)
        .map_err(|_| fail(EINVAL, "the image's command or settings cannot be passed on"))?;
    let path = format!("{HOST}/disk.img");
    let _ = disk.remove(&path);
    let mut file = disk.create(&path, false).map_err(|e| fail(e, "cannot create the job disk"))?;
    let result = (|| {
        disk.write_all(&mut file, 0, &head).map_err(|e| fail(e, "cannot write the job disk"))?;
        let mut at = head.len() as u64;
        let buf = store::chunk();
        for l in &image.manifest.layers {
            let blob = disk
                .open(&store::blob_path(&l.digest))
                .map_err(|_| fail(ENOENT, "a layer is missing from the store"))?;
            let mut v = Verifier::new(l.digest.algorithm());
            let mut done = 0u64;
            let r = loop {
                if done == l.size {
                    break Ok(());
                }
                let want = (l.size - done).min(buf.len() as u64) as usize;
                let n = match disk.read(&blob, done, &mut buf[..want]) {
                    Ok(0) => break Err(fail(EIO, "a layer in the store is shorter than its size")),
                    Ok(n) => n,
                    Err(e) => break Err(fail(e, "cannot read a layer")),
                };
                v.update(&buf[..n]);
                if let Err(e) = disk.write_all(&mut file, at + done, &buf[..n]) {
                    break Err(fail(e, "cannot write the job disk"));
                }
                done += n as u64;
            };
            disk.close(blob);
            r?;
            if v.finish() != l.digest {
                // The next pull fetches it again.
                let _ = disk.remove(&store::blob_path(&l.digest));
                return Err(fail(
                    EIO,
                    "a layer in the store was damaged (deleted, pull the image again)",
                ));
            }
            at += l.size;
        }
        for a in archives {
            disk.write_all(&mut file, at, a).map_err(|e| fail(e, "cannot write the job disk"))?;
            at += a.len() as u64;
        }
        // Padding, the volume region, the log region and the result
        // sector, zeroed.
        // In large pieces: the region is rewritten for every run.
        buf.fill(0);
        let zeros = &buf[..];
        let pad = foddi_ctjob::padding_with_volumes(at, spec.volume_out) as u64;
        let mut z = 0;
        while z < pad {
            let n = (pad - z).min(zeros.len() as u64) as usize;
            disk.write_all(&mut file, at + z, &zeros[..n])
                .map_err(|e| fail(e, "cannot write the job disk"))?;
            z += n as u64;
        }
        Ok(at + pad)
    })();
    disk.close(file);
    if result.is_err() {
        let _ = disk.remove(&path);
    }
    result
}

/// Starts the monitor and waits for it.
fn run_host() -> Result<i64, Failed> {
    let folder = ipc::mem_create(4096).map_err(|e| fail(e, "out of memory"))?;
    ipc::mem_map(folder, FOLDER_PAGE).map_err(|e| fail(e, "out of memory"))?;
    // SAFETY: the page was just mapped writable at FOLDER_PAGE and is
    // zeroed; the path is shorter than a page, so it stays NUL-terminated.
    unsafe { core::ptr::copy_nonoverlapping(HOST.as_ptr(), FOLDER_PAGE as *mut u8, HOST.len()) };
    let _ = ipc::mem_unmap(FOLDER_PAGE);
    let grants = [
        Grant::all(HYPERVISOR),
        Grant::only(crate::VFS, rights::SEND),
        Grant::only(VM_PORT, rights::SEND),
        Grant::all(folder),
    ];
    let r =
        process::spawn("vmm", &grants, [VM_NUMBER, MODE_LINUX | MEMORY_MIB << 8, SWITCH_NAT, 0]);
    let _ = ipc::cap_close(folder);
    let p = r.map_err(|e| fail(e, "cannot start the container host"))?;
    MONITOR.store(p as u64, Ordering::Release);
    let done = ipc::notify_create().map_err(|e| fail(e, "out of notifications"))?;
    let _ = process::watch(p, done, 1);
    let code = loop {
        if let Some(code) = process::exit_code(p) {
            break code;
        }
        let _ = ipc::notify_wait(done);
    };
    MONITOR.store(0, Ordering::Release);
    let _ = ipc::cap_close(done);
    let _ = ipc::cap_close(p);
    Ok(code)
}

/// While a container runs: what it has printed so far, from byte `from`
/// into `buf`. Returns the bytes copied and the total, or `None` when no
/// container runs (then the last job's output holds it all).
pub fn live_log(disk: &mut Mount, from: usize, buf: &mut [u8]) -> Option<(usize, usize)> {
    let size = LIVE.load(Ordering::Acquire);
    if size == 0 {
        return None;
    }
    let file = disk.open(&format!("{HOST}/disk.img")).ok()?;
    let at = foddi_ctjob::log_offset(size);
    let mut head = [0u8; foddi_ctjob::LOG_DATA as usize];
    let n = disk.read(&file, at, &mut head).unwrap_or(0);
    let total = foddi_ctjob::log_header(&head[..n]).map_or(0, |(len, _)| len);
    let want = total.saturating_sub(from).min(buf.len());
    let mut done = 0;
    while done < want {
        let off = at + foddi_ctjob::LOG_DATA + (from + done) as u64;
        match disk.read(&file, off, &mut buf[done..want]) {
            Ok(0) | Err(_) => break,
            Ok(k) => done += k,
        }
    }
    disk.close(file);
    if done > 0 && !LIVE_READ.swap(true, Ordering::Relaxed) {
        println!("containersd: a program reads the output of the running container");
    }
    Some((done, total))
}

/// Takes back the volumes the agent saved; returns whether it saved them.
fn save_volumes(disk: &mut Mount, size: u64, out: u64, names: &[&str]) -> bool {
    let Ok(file) = disk.open(&format!("{HOST}/disk.img")) else { return false };
    let at = foddi_ctjob::volume_offset(size, out);
    let mut head = [0u8; foddi_ctjob::VOLUME_HEAD];
    let n = disk.read(&file, at, &mut head).unwrap_or(0);
    let archives = match foddi_ctjob::volume_header(&head[..n], out) {
        Ok(l) if l.len() == names.len() => l,
        Ok(_) | Err(false) => {
            disk.close(file);
            println!(
                "containersd: the container host did not save the volumes; they are unchanged"
            );
            return false;
        }
        Err(true) => {
            disk.close(file);
            println!("containersd: the volumes grew too large to be saved; they are unchanged");
            return false;
        }
    };
    // Each archive must be whole, match its digest and read as tar;
    // checked for all before any is kept, one at a time to bound memory.
    let read = |disk: &mut Mount, pos: u64, len: u64| -> Option<Vec<u8>> {
        let mut a = alloc::vec![0u8; len as usize];
        let mut done = 0;
        while done < a.len() {
            match disk.read(&file, pos + done as u64, &mut a[done..]) {
                Ok(0) | Err(_) => return None,
                Ok(k) => done += k,
            }
        }
        Some(a)
    };
    let start = at + foddi_ctjob::VOLUME_HEAD as u64;
    let mut pos = start;
    for (&name, &(len, sum)) in names.iter().zip(&archives) {
        let good = len <= crate::volumes::MAX_VOLUME
            && read(disk, pos, len).is_some_and(|a| {
                Digest::of(Algorithm::Sha256, &a).bytes() == sum
                    && foddi_oci::tar::Archive::new(&a).all(|e| e.is_ok())
            });
        if !good {
            disk.close(file);
            println!("containersd: volume {name} came back damaged; the volumes are unchanged");
            return false;
        }
        pos += len;
    }
    let mut ok = true;
    pos = start;
    for (&name, &(len, _)) in names.iter().zip(&archives) {
        let r = read(disk, pos, len).ok_or(EIO).and_then(|a| {
            crate::volumes::write(disk, name, &a)?;
            Ok(a.len())
        });
        match r {
            Ok(len) => println!("containersd: volume {name} saved ({len} bytes)"),
            Err(e) => {
                println!("containersd: cannot save volume {name} ({e})");
                ok = false;
            }
        }
        pos += len;
    }
    disk.close(file);
    ok
}

fn read_outcome(disk: &mut Mount, size: u64) -> (Option<Outcome>, Vec<u8>) {
    let Ok(file) = disk.open(&format!("{HOST}/disk.img")) else { return (None, Vec::new()) };
    let mut sector = [0u8; foddi_ctjob::SECTOR];
    let n = disk.read(&file, foddi_ctjob::result_offset(size), &mut sector).unwrap_or(0);
    let outcome = Outcome::parse(&sector[..n]);
    let at = foddi_ctjob::log_offset(size);
    let mut head = [0u8; foddi_ctjob::LOG_DATA as usize];
    let n = disk.read(&file, at, &mut head).unwrap_or(0);
    let mut output = Vec::new();
    if let Some((len, _)) = foddi_ctjob::log_header(&head[..n]) {
        output.resize(len, 0);
        let mut done = 0;
        while done < len {
            match disk.read(&file, at + foddi_ctjob::LOG_DATA + done as u64, &mut output[done..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => done += k,
            }
        }
        output.truncate(done);
    }
    disk.close(file);
    (outcome, output)
}

/// Runs the pulled image `name` with `args` and waits until it ends.
pub fn run(
    disk: &mut Mount,
    name: &str,
    args: &[String],
    ports: &[(u16, u16)],
    volumes: &[(String, String)],
) -> Result<Ran, Failed> {
    if !host_installed(disk) {
        return Err(fail(
            ENOENT,
            format!("the container host is not installed (no {HOST}/bzImage)"),
        ));
    }
    let image = pull::image(disk, name).map_err(|e| match e {
        ENOENT => fail(e, "the image has not been pulled"),
        _ => fail(e, "the image in the store cannot be read"),
    })?;
    let mut spec = spec(&image, args);
    if spec.args.is_empty() {
        return Err(fail(EINVAL, "the image has no command and none was given"));
    }
    let mut archives = Vec::new();
    for (name, at) in volumes {
        let a = crate::volumes::read(disk, name)
            .map_err(|e| fail(e, format!("volume {name} cannot be read")))?;
        spec.volumes.push(at.clone());
        archives.push(a);
    }
    if !volumes.is_empty() {
        let sizes: Vec<u64> = archives.iter().map(|a| a.len() as u64).collect();
        spec.volume_out = crate::volumes::region(&sizes);
    }
    let size = write_job(disk, &image, &spec, &archives)?;
    drop(archives);
    println!(
        "containersd: running {name} in the container host ({} layers, {} bytes, vm{VM_NUMBER})",
        image.manifest.layers.len(),
        size
    );
    // Every container host has the same MAC: a port left from an earlier
    // run must never reach this one.
    crate::http::unpublish_all();
    for &(outer, inner) in ports {
        if let Err(e) = crate::http::publish(outer, inner, HOST_MAC) {
            crate::http::unpublish_all();
            let _ = disk.remove(&format!("{HOST}/disk.img"));
            return Err(fail(
                e,
                format!("port {outer} cannot be published (in use or not allowed)"),
            ));
        }
    }
    LIVE_READ.store(false, Ordering::Relaxed);
    LIVE.store(size, Ordering::Release);
    let monitor = run_host();
    LIVE.store(0, Ordering::Release);
    crate::http::unpublish_all();
    let (outcome, output) = read_outcome(disk, size);
    // The agent saves the volumes before it writes the result: without a
    // result they were not saved.
    let volumes_saved = (!volumes.is_empty()).then(|| {
        let names: Vec<&str> = volumes.iter().map(|(n, _)| n.as_str()).collect();
        outcome.is_some() && save_volumes(disk, size, spec.volume_out, &names)
    });
    let _ = disk.remove(&format!("{HOST}/disk.img"));
    // The monitor saves the guest's screen; the host has none.
    let _ = disk.remove(&format!("{HOST}/screen.ppm"));
    Ok(Ran { outcome, monitor: monitor?, output, volumes_saved })
}
