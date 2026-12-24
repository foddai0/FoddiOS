//! The protocol of `containersd`, the container service (ADR-0056).
//!
//! A client first attaches a shared buffer ([`CT_ATTACH`]); names, lists,
//! messages and output then travel through it. Pulling an image and
//! running a container take long, so they are *jobs*: [`CT_PULL`] or
//! [`CT_RUN`] starts one (one at a time for the whole system) and the
//! client asks for its state with [`CT_JOB`] until it is done, then reads
//! a run's output with [`CT_LOG`]. Every reply's label is 0 or a negative
//! error code.

use crate::ipc::{self, Handle, Message};

/// `cap`: a memory object of at least [`BUF_SIZE`] bytes.
pub const CT_ATTACH: u64 = 1;
/// The pulled images as lines `name<TAB>manifest digest<LF>`. Reply:
/// `data[0]` count, `data[1]` bytes written.
pub const CT_IMAGES: u64 = 2;
/// Starts pulling the image named in the buffer (`data[0]` = length).
/// `data[1]` = 1: the user has just accepted the registry notice. Before
/// the first pull from a registry the reply is [`NEEDS_NOTICE`] with the
/// registry's host in the buffer (`data[0]` = its length). `EBUSY`: a
/// job is running; `EINVAL`: not an image name.
pub const CT_PULL: u64 = 3;
/// Starts running a pulled image: the buffer holds `data[1]` published
/// ports (`outer:inner`, at most 8), `data[2]` volumes (`name:/path`, at
/// most 4), the name, then each argument, separated by NUL bytes
/// (`data[0]` = length; no arguments: the image's own command). `ENOENT`:
/// not pulled; `EBUSY`: a job runs; `EINVAL`: a bad port or volume.
pub const CT_RUN: u64 = 4;
/// The state of the last job. Reply: `data[0]` the state (`JOB_*`),
/// `data[1]` its kind (`KIND_*`), `data[2]` for a finished run the exit
/// code, for a failure the error code, `data[3]` how a run ended
/// (`RAN_*`), `data[4]` the bytes of output kept, `data[5]` the length of
/// the job's message in the buffer (what was pulled, or why it failed).
pub const CT_JOB: u64 = 5;
/// The last run's output from offset `data[0]` into the buffer. Reply:
/// `data[0]` bytes written, `data[1]` the whole length.
pub const CT_LOG: u64 = 6;
/// Removes the image named in the buffer (`data[0]` = length) and the
/// stored blobs no other image uses. Reply: `data[0]` blobs deleted.
/// `ENOENT`: no such image; `EBUSY`: a job is running.
pub const CT_REMOVE: u64 = 7;
/// Stops the running container (its virtual machine is ended).
pub const CT_STOP: u64 = 8;
/// The named volumes as lines `name<TAB>bytes<LF>`. Reply: `data[0]`
/// count, `data[1]` bytes written.
pub const CT_VOLUMES: u64 = 9;
/// Deletes the volume named in the buffer (`data[0]` = length) and its
/// files. `ENOENT`: no such volume; `EBUSY`: a job is running.
pub const CT_VOLUME_REMOVE: u64 = 10;

/// The reply to a pull that needs the registry notice first (not an
/// error code of the system).
pub const NEEDS_NOTICE: i64 = -1000;

pub const JOB_NONE: u64 = 0;
pub const JOB_RUNNING: u64 = 1;
pub const JOB_DONE: u64 = 2;
pub const JOB_FAILED: u64 = 3;

pub const KIND_PULL: u64 = 1;
pub const KIND_RUN: u64 = 2;

/// The command ran; `data[2]` is its exit code.
pub const RAN_EXITED: u64 = 0;
/// The container's files could not be prepared.
pub const RAN_NOT_PREPARED: u64 = 1;
/// The command could not be started; `data[2]` is the error number.
pub const RAN_NOT_STARTED: u64 = 2;
/// The container was stopped, or its host ended without a result.
pub const RAN_STOPPED: u64 = 3;
/// Set with the others when the run had volumes and they were not saved
/// (the files are as before the run).
pub const RAN_VOLUMES_UNSAVED: u64 = 1 << 8;
/// The `RAN_*` value without [`RAN_VOLUMES_UNSAVED`].
pub const RAN_MASK: u64 = 0xff;

/// Size of the shared buffer.
pub const BUF_SIZE: usize = 64 * 1024;

/// A job's state, from a [`CT_JOB`] reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub state: u64,
    pub kind: u64,
    pub code: i64,
    pub ran: u64,
    pub log_len: usize,
    pub message_len: usize,
}

/// A client of `containersd`, with its shared buffer mapped at `buf_addr`.
pub struct Containers {
    ep: Handle,
    buf: &'static mut [u8],
}

impl Containers {
    pub fn connect(ep: Handle, buf_addr: u64) -> Result<Containers, i64> {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, buf_addr)?;
        let mut msg = Message::new(CT_ATTACH);
        msg.cap = mem as u64;
        let r = Self::call_on(ep, &mut msg);
        let _ = ipc::cap_close(mem);
        r?;
        // SAFETY: the buffer object of BUF_SIZE bytes stays mapped at
        // `buf_addr` for the life of the client, and only it uses the range.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_addr as *mut u8, BUF_SIZE) };
        Ok(Containers { ep, buf })
    }

    fn call_on(ep: Handle, msg: &mut Message) -> Result<(), i64> {
        ipc::call(ep, msg)?;
        if (msg.label as i64) < 0 {
            return Err(msg.label as i64);
        }
        Ok(())
    }

    fn call(&self, msg: &mut Message) -> Result<(), i64> {
        Self::call_on(self.ep, msg)
    }

    fn text(&self, n: u64) -> &str {
        core::str::from_utf8(&self.buf[..(n as usize).min(BUF_SIZE)]).unwrap_or("")
    }

    fn put(&mut self, parts: &[&str]) -> Result<u64, i64> {
        let mut at = 0;
        for (i, p) in parts.iter().enumerate() {
            let sep = usize::from(i > 0);
            if at + sep + p.len() > BUF_SIZE {
                return Err(crate::syscall::EINVAL);
            }
            if sep == 1 {
                self.buf[at] = 0;
            }
            self.buf[at + sep..at + sep + p.len()].copy_from_slice(p.as_bytes());
            at += sep + p.len();
        }
        Ok(at as u64)
    }

    /// The pulled images as `name<TAB>digest` lines, and their count.
    pub fn images(&mut self) -> Result<(usize, &str), i64> {
        let mut msg = Message::new(CT_IMAGES);
        self.call(&mut msg)?;
        Ok((msg.data[0] as usize, self.text(msg.data[1])))
    }

    /// Starts a pull: `Ok(None)`. `Ok(Some(host))`: nothing started; show
    /// the notice for registry `host` first, then call again with
    /// `accepted`. `accepted` may be set only after the user answered the
    /// notice in this program's own UI; agent tools (ADR-0012) never set
    /// it and show the notice to the user instead.
    pub fn pull(&mut self, name: &str, accepted: bool) -> Result<Option<&str>, i64> {
        let mut msg = Message::new(CT_PULL);
        msg.data[0] = self.put(&[name])?;
        msg.data[1] = accepted as u64;
        match self.call(&mut msg) {
            Ok(()) => Ok(None),
            Err(NEEDS_NOTICE) => Ok(Some(self.text(msg.data[0]))),
            Err(e) => Err(e),
        }
    }

    /// Starts a run of `name` with `args`.
    pub fn run(&mut self, name: &str, args: &[&str]) -> Result<(), i64> {
        self.run_published(name, args, &[])
    }

    /// Runs `name` with `args`, publishing each `outer:inner` port pair
    /// (TCP, to the local network while the container runs).
    pub fn run_published(&mut self, name: &str, args: &[&str], ports: &[&str]) -> Result<(), i64> {
        self.run_with(name, args, ports, &[])
    }

    /// Runs `name` with `args`, publishing `ports` and mounting each
    /// volume `name:/path` (created empty when it does not exist).
    pub fn run_with(
        &mut self,
        name: &str,
        args: &[&str],
        ports: &[&str],
        volumes: &[&str],
    ) -> Result<(), i64> {
        let mut parts = [""; 45];
        if args.len() > 32 || ports.len() > 8 || volumes.len() > 4 {
            return Err(crate::syscall::EINVAL);
        }
        let (p, v) = (ports.len(), volumes.len());
        parts[..p].copy_from_slice(ports);
        parts[p..p + v].copy_from_slice(volumes);
        let n = p + v;
        parts[n] = name;
        parts[n + 1..=n + args.len()].copy_from_slice(args);
        let mut msg = Message::new(CT_RUN);
        msg.data[0] = self.put(&parts[..=n + args.len()])?;
        msg.data[1] = p as u64;
        msg.data[2] = v as u64;
        self.call(&mut msg)
    }

    /// The named volumes as `name<TAB>bytes` lines, and their count.
    pub fn volumes(&mut self) -> Result<(usize, &str), i64> {
        let mut msg = Message::new(CT_VOLUMES);
        self.call(&mut msg)?;
        Ok((msg.data[0] as usize, self.text(msg.data[1])))
    }

    /// Deletes a volume and its files.
    pub fn remove_volume(&mut self, name: &str) -> Result<(), i64> {
        let mut msg = Message::new(CT_VOLUME_REMOVE);
        msg.data[0] = self.put(&[name])?;
        self.call(&mut msg)
    }

    /// The last job's state; its message is then [`Containers::message`].
    pub fn job(&mut self) -> Result<Job, i64> {
        let mut msg = Message::new(CT_JOB);
        self.call(&mut msg)?;
        let d = msg.data;
        Ok(Job {
            state: d[0],
            kind: d[1],
            code: d[2] as i64,
            ran: d[3],
            log_len: d[4] as usize,
            message_len: (d[5] as usize).min(BUF_SIZE),
        })
    }

    /// The message of the [`Job`] just read.
    pub fn message(&self, job: &Job) -> &str {
        self.text(job.message_len as u64)
    }

    /// Part of the last run's output, from `offset`.
    pub fn log(&mut self, offset: usize) -> Result<&[u8], i64> {
        let mut msg = Message::new(CT_LOG);
        msg.data[0] = offset as u64;
        self.call(&mut msg)?;
        let n = (msg.data[0] as usize).min(BUF_SIZE);
        Ok(&self.buf[..n])
    }

    /// Removes an image; returns how many stored blobs were deleted.
    pub fn remove(&mut self, name: &str) -> Result<u64, i64> {
        let mut msg = Message::new(CT_REMOVE);
        msg.data[0] = self.put(&[name])?;
        self.call(&mut msg)?;
        Ok(msg.data[0])
    }

    pub fn stop(&mut self) -> Result<(), i64> {
        let mut msg = Message::new(CT_STOP);
        self.call(&mut msg)
    }
}
