//! The installation itself (ADR-0018): partition the disk (GPT), install
//! the Limine BIOS boot code, format the boot and data partitions (FAT32)
//! and copy the system into slot A of the boot partition.
//!
//! Disk layout:
//!
//! | Partition | Type | Size | Contents |
//! |-----------|------|------|----------|
//! | 1 "BIOS boot" | BIOS boot | 1 MiB at LBA 2048 | Limine's second stage (BIOS) |
//! | 2 "FoddiOS boot" | EFI system | 512 MiB | `EFI/BOOT/BOOTX64.EFI`, `boot/limine/`, `foddios/{a,b}/`, `foddios/state` |
//! | 3 "FoddiOS data" | basic data | the rest | user files (`/disk`) |
//!
//! This is the installation on a whole disk; `alongside` installs in the
//! free space of a disk that holds another system. Both fill the new
//! partitions with [`populate`].

use foddi_part::{ENTRY_SECTORS, ENTRY_SIZE, Entry, Gpt, Guid, MAX_ENTRIES, SECTOR};
use foddi_slots::{Buf, MAX_OTHERS, Other, Slot, State, Version};
use libfoddi::fs::{self, BUF_SIZE, Mount};
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall::{self, EINVAL, EIO, ENOSPC};

/// The BIOS boot partition must sit where Limine's stage 1 looks for its
/// second stage (`tools/mkbootcode.sh`).
const BIOS_BOOT_LBA: u64 = 2048;
pub const BIOS_BOOT_SECTORS: u64 = 2048;
pub const BOOT_SECTORS: u64 = 512 * 2048;
/// The smallest disk we install on: 1 GiB.
pub const MIN_SECTORS: u64 = 2 * 1024 * 1024;
pub const BOOT_NAME: &str = "FoddiOS boot";
pub const DATA_NAME: &str = "FoddiOS data";

const BLK_BUF: u64 = 0x6000_0000;
const BOOT_FS_BUF: u64 = 0x6100_0000;
const ESP_BUF: u64 = 0x6200_0000;
const DATA_BUF: u64 = 0x6300_0000;
/// Badges of our block and fat connections (the system's own fat
/// servers use 1 and 2).
const BADGE_SELF: u64 = 0x10;
const BADGE_FAT_BOOT: u64 = 0x11;
const BADGE_FAT_DATA: u64 = 0x12;
/// Fat servers that look at another system's partition (`alongside`).
pub const BADGE_FAT_LOOK: u64 = 0x13;

/// Steps, for the progress page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    Partition,
    Format,
    Copy,
    Bootloader,
}

impl Step {
    pub fn key(self) -> &'static str {
        match self {
            Step::Partition => "installer.step.partition",
            Step::Format => "installer.step.format",
            Step::Copy => "installer.step.copy",
            Step::Bootloader => "installer.step.bootloader",
        }
    }
}

/// Reports progress: the step and the overall fraction done (0-1000).
pub type Progress<'a> = dyn FnMut(Step, u32) + 'a;

pub struct Disk {
    block: Handle,
    buf: &'static mut [u8],
    pub sectors: u64,
    /// The chosen disk (from 0) and how many the driver has.
    pub index: usize,
    pub count: usize,
    pub info: fs::DiskInfo,
}

impl Disk {
    /// Connects to the block driver (`block` must carry the grant right
    /// so we can give ourselves and our fat servers badges).
    pub fn open(block: Handle) -> Result<Disk, i64> {
        let own = ipc::cap_mint(block, rights::SEND, BADGE_SELF)?;
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, BLK_BUF)?;
        let mut msg = Message::new(fs::BLK_ATTACH);
        msg.cap = mem as u64;
        ipc::call(own, &mut msg)?;
        fs::check(&msg)?;
        let info = fs::disk_info(own)?;
        // SAFETY: mapped just above, writable, BUF_SIZE bytes, used only here.
        let buf = unsafe { core::slice::from_raw_parts_mut(BLK_BUF as *mut u8, BUF_SIZE) };
        Ok(Disk { block: own, buf, sectors: info.sectors, index: 0, count: info.disks, info })
    }

    /// Chooses disk `index` (below `count`) as the one to install on.
    pub fn select(&mut self, index: usize) -> Result<(), i64> {
        fs::disk_select(self.block, index)?;
        self.info = fs::disk_info(self.block)?;
        self.sectors = self.info.sectors;
        self.index = index;
        Ok(())
    }

    /// Reads whole sectors into `out`.
    pub fn read(&mut self, lba: u64, out: &mut [u8]) -> Result<(), i64> {
        for (i, chunk) in out.chunks_mut(BUF_SIZE).enumerate() {
            if !chunk.len().is_multiple_of(SECTOR) {
                return Err(EINVAL);
            }
            let mut msg = Message::new(fs::BLK_READ);
            msg.data[0] = lba + (i * BUF_SIZE / SECTOR) as u64;
            msg.data[1] = (chunk.len() / SECTOR) as u64;
            ipc::call(self.block, &mut msg)?;
            fs::check(&msg)?;
            chunk.copy_from_slice(&self.buf[..chunk.len()]);
        }
        Ok(())
    }

    pub fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), i64> {
        for (i, chunk) in data.chunks(BUF_SIZE).enumerate() {
            if !chunk.len().is_multiple_of(SECTOR) {
                return Err(EINVAL);
            }
            self.buf[..chunk.len()].copy_from_slice(chunk);
            let mut msg = Message::new(fs::BLK_WRITE);
            msg.data[0] = lba + (i * BUF_SIZE / SECTOR) as u64;
            msg.data[1] = (chunk.len() / SECTOR) as u64;
            ipc::call(self.block, &mut msg)?;
            fs::check(&msg)?;
        }
        Ok(())
    }

    pub fn zero(&mut self, mut lba: u64, mut count: u64) -> Result<(), i64> {
        self.buf.fill(0);
        let per = (BUF_SIZE / SECTOR) as u64;
        while count > 0 {
            let n = count.min(per);
            let mut msg = Message::new(fs::BLK_WRITE);
            msg.data[0] = lba;
            msg.data[1] = n;
            ipc::call(self.block, &mut msg)?;
            fs::check(&msg)?;
            lba += n;
            count -= n;
        }
        Ok(())
    }
}

/// A partition seen as a FAT volume by the formatter, with progress.
struct Volume<'a, 'p> {
    disk: &'a mut Disk,
    start: u64,
    done: u64,
    total: u64,
    progress: &'a mut Progress<'p>,
    range: (u32, u32),
}

impl Volume<'_, '_> {
    fn advance(&mut self, sectors: u64) {
        self.done += sectors;
        let (from, to) = self.range;
        let part = (self.done.min(self.total) * (to - from) as u64 / self.total.max(1)) as u32;
        (self.progress)(Step::Format, from + part);
    }
}

impl foddi_fatfmt::Sectors for Volume<'_, '_> {
    type Error = i64;
    fn write(&mut self, lba: u64, data: &[u8]) -> Result<(), i64> {
        self.disk.write(self.start + lba, data)?;
        self.advance((data.len() / SECTOR) as u64);
        Ok(())
    }

    fn zero(&mut self, mut lba: u64, mut count: u64) -> Result<(), i64> {
        // A few MiB at a time, with progress in between.
        while count > 0 {
            let n = count.min(8192);
            self.disk.zero(self.start + lba, n)?;
            self.advance(n);
            lba += n;
            count -= n;
        }
        Ok(())
    }
}

pub fn random_guid() -> Guid {
    let mut b = [0u8; 16];
    syscall::random(&mut b);
    Guid::random(b)
}

/// Reads a whole small file from `/boot` into `out`; returns its length.
fn read_small(boot: &mut Mount, path: &str, out: &mut [u8]) -> Result<usize, i64> {
    let f = boot.open(path)?;
    if f.size as usize > out.len() {
        boot.close(f);
        return Err(ENOSPC);
    }
    let mut done = 0;
    while done < f.size as usize {
        let n = boot.read(&f, done as u64, &mut out[done..f.size as usize])?;
        if n == 0 {
            break;
        }
        done += n;
    }
    boot.close(f);
    Ok(done)
}

static mut COPY_BUF: [u8; BUF_SIZE] = [0; BUF_SIZE];

/// Big working data, kept off the 128 KiB stack.
struct Scratch {
    array: [u8; MAX_ENTRIES * ENTRY_SIZE],
    gpt: Option<Gpt>,
}

static mut SCRATCH: Scratch = Scratch { array: [0; MAX_ENTRIES * ENTRY_SIZE], gpt: None };
static mut STAGE2: [u8; 64 * 1024] = [0; 64 * 1024];

/// Copies `/boot/<from>` to `<to>` on `dst`, reporting bytes as they go.
fn copy(
    boot: &mut Mount,
    from: &str,
    dst: &mut Mount,
    to: &str,
    mut tick: impl FnMut(u64),
) -> Result<u64, i64> {
    // SAFETY: single-threaded; only this function uses the buffer.
    let buf = unsafe { &mut *core::ptr::addr_of_mut!(COPY_BUF) };
    let src = boot.open(from)?;
    let mut out = match dst.create(to, false) {
        Ok(f) => f,
        Err(e) => {
            boot.close(src);
            return Err(e);
        }
    };
    let mut offset = 0u64;
    let result = loop {
        let n = match boot.read(&src, offset, buf) {
            Ok(0) => break Ok(offset),
            Ok(n) => n,
            Err(e) => break Err(e),
        };
        if let Err(e) = dst.write_all(&mut out, offset, &buf[..n]) {
            break Err(e);
        }
        offset += n as u64;
        tick(offset);
    };
    boot.close(src);
    dst.close(out);
    if result.is_ok() && offset != src.size {
        return Err(EIO);
    }
    result
}

/// A fat server of our own on a partition, and our connection to it.
pub struct Fat {
    pub mount: Mount,
    process: Handle,
}

impl Fat {
    /// Starts one with the arguments `args` (see `fat`) and connects to it
    /// through the buffer at `buf`.
    pub fn start(block: Handle, args: [u64; 4], badge: u64, buf: u64) -> Result<Fat, i64> {
        let ep = ipc::endpoint_create()?;
        let blk = ipc::cap_mint(block, rights::SEND | rights::GRANT, badge)?;
        let grants = [Grant::only(ep, rights::RECV), Grant::only(blk, rights::SEND)];
        let spawned = process::spawn("fat", &grants, args);
        let _ = ipc::cap_close(blk);
        let process = spawned?;
        let connected = ipc::cap_mint(ep, fs::CLIENT_RIGHTS, 1)
            .and_then(|client| Mount::attach(client, buf))
            .map(|mount| Fat { mount, process });
        let mut fat = match connected {
            Ok(fat) => fat,
            Err(e) => {
                let _ = process::terminate(process, 0);
                return Err(e);
            }
        };
        // Fails with "no device" if the server found no volume.
        match fat.mount.open("") {
            Ok(root) => {
                fat.mount.close(root);
                Ok(fat)
            }
            Err(e) => {
                fat.stop();
                Err(e)
            }
        }
    }

    /// Ends the server: nothing writes to the partition afterwards.
    pub fn stop(self) {
        self.mount.detach();
        let _ = process::terminate(self.process, 0);
        let _ = ipc::cap_close(self.process);
    }
}

fn mkdirs(m: &mut Mount, dirs: &[&str]) -> Result<(), i64> {
    for d in dirs {
        let f = m.create(d, true)?;
        m.close(f);
    }
    Ok(())
}

/// The Limine files and the version of the running system, from `/boot`.
pub struct Payload {
    boot: Mount,
    pub mbr_code: [u8; 440],
    stage2: &'static mut [u8; 64 * 1024],
    stage2_len: usize,
    version: Version,
}

impl Payload {
    /// `vfs` is the vfs endpoint. One payload at a time.
    pub fn load(vfs: Handle) -> Result<Payload, i64> {
        let mut boot = Mount::connect(vfs, "boot", BOOT_FS_BUF)?;
        // SAFETY: single-threaded, and only one payload exists at a time.
        let stage2 = unsafe { &mut *core::ptr::addr_of_mut!(STAGE2) };
        let mut mbr_code = [0u8; 440];
        match Payload::read(&mut boot, &mut mbr_code, stage2) {
            Ok((stage2_len, version)) => {
                Ok(Payload { boot, mbr_code, stage2, stage2_len, version })
            }
            Err(e) => {
                boot.detach();
                Err(e)
            }
        }
    }

    fn read(
        boot: &mut Mount,
        mbr_code: &mut [u8; 440],
        stage2: &mut [u8],
    ) -> Result<(usize, Version), i64> {
        if read_small(boot, "limine-mbr.bin", mbr_code)? != 440 {
            return Err(EIO);
        }
        let stage2_len = read_small(boot, "limine-stage2.bin", stage2)?;
        let mut version = [0u8; 128];
        let len = read_small(boot, "version", &mut version)?;
        let version = core::str::from_utf8(&version[..len])
            .ok()
            .and_then(|s| Version::parse(s.trim()))
            .ok_or(EIO)?;
        Ok((stage2_len, version))
    }

    /// The BIOS second stage, in whole sectors.
    pub fn stage2(&self) -> &[u8] {
        &self.stage2[..self.stage2_len.div_ceil(SECTOR) * SECTOR]
    }

    pub fn done(self) {
        self.boot.detach();
    }
}

/// Installs FoddiOS on the whole disk. `block` is the block endpoint (with
/// the grant right), `vfs` the vfs endpoint (for `/boot`).
pub fn install(
    disk: &mut Disk,
    block: Handle,
    vfs: Handle,
    progress: &mut Progress,
) -> Result<(), i64> {
    if disk.sectors < MIN_SECTORS {
        return Err(ENOSPC);
    }
    let mut payload = Payload::load(vfs)?;
    let result = install_whole(disk, block, &mut payload, progress);
    payload.done();
    result
}

fn install_whole(
    disk: &mut Disk,
    block: Handle,
    payload: &mut Payload,
    progress: &mut Progress,
) -> Result<(), i64> {
    // SAFETY: single-threaded; this is the only user and does not run
    // twice at once.
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(SCRATCH) };

    // 1. Partition table and BIOS boot code.
    progress(Step::Partition, 0);
    let gpt = scratch.gpt.insert(Gpt::new(disk.sectors, random_guid()).map_err(|_| ENOSPC)?);
    let bios = Entry::new(
        Guid::BIOS_BOOT,
        random_guid(),
        BIOS_BOOT_LBA,
        BIOS_BOOT_LBA + BIOS_BOOT_SECTORS - 1,
        "BIOS boot",
    );
    gpt.add(bios).map_err(|_| EIO)?;
    let esp = gpt
        .add_in_free(Guid::EFI_SYSTEM, random_guid(), BOOT_NAME, BOOT_SECTORS, 2048)
        .map_err(|_| ENOSPC)?;
    let data =
        gpt.add_in_free(Guid::BASIC_DATA, random_guid(), DATA_NAME, 0, 2048).map_err(|_| ENOSPC)?;
    let (esp, data) = (gpt.entries[esp], gpt.entries[data]);
    println!(
        "installer: partitions: boot {}..{}, data {}..{} of {} sectors",
        esp.first_lba, esp.last_lba, data.first_lba, data.last_lba, disk.sectors
    );
    // Clear what an older system left at both ends (tables, boot code).
    disk.zero(0, BIOS_BOOT_LBA + BIOS_BOOT_SECTORS)?;
    disk.zero(gpt.backup_entries_lba(), ENTRY_SECTORS + 1)?;
    disk.write(BIOS_BOOT_LBA, payload.stage2())?;
    let array = &mut scratch.array;
    gpt.entries_bytes(array);
    disk.write(2, array)?;
    disk.write(gpt.backup_entries_lba(), array)?;
    disk.write(1, &gpt.header(false))?;
    disk.write(gpt.backup_header_lba(), &gpt.header(true))?;
    let mut mbr = [0u8; SECTOR];
    mbr[..440].copy_from_slice(&payload.mbr_code);
    gpt.protective_mbr(&mut mbr);
    disk.write(0, &mbr)?;
    progress(Step::Partition, 50);
    populate(disk, block, payload, (esp, data), &[None; MAX_OTHERS], progress)
}

/// Formats the new boot and data partitions and copies the system into
/// slot A. `others` go into the start-up menu.
pub fn populate(
    disk: &mut Disk,
    block: Handle,
    payload: &mut Payload,
    (esp, data): (Entry, Entry),
    others: &[Option<Other>; MAX_OTHERS],
    progress: &mut Progress,
) -> Result<(), i64> {
    // File systems.
    let mut serial = [0u8; 8];
    syscall::random(&mut serial);
    for (part, label, range) in
        [(esp, b"FODDIBOOT" as &[u8], (50, 150)), (data, b"FODDIDATA", (150, 400))]
    {
        let opts = foddi_fatfmt::Options {
            sectors: part.sectors(),
            hidden: part.first_lba.min(u32::MAX as u64) as u32,
            label,
            serial: u32::from_le_bytes(serial[..4].try_into().unwrap()) ^ part.first_lba as u32,
            cluster_sectors: 0,
        };
        let total = foddi_fatfmt::layout(part.sectors(), 0).map_or(1, |l| l.data_start as u64);
        let mut vol = Volume { disk, start: part.first_lba, done: 0, total, progress, range };
        foddi_fatfmt::format(&mut vol, &opts).map_err(|e| match e {
            foddi_fatfmt::Error::BadSize => ENOSPC,
            foddi_fatfmt::Error::Io(e) => e,
        })?;
    }
    progress(Step::Format, 400);

    // The system into slot A, through fat servers of our own that look only
    // at the disk being installed.
    let which = disk.index as u64 + 1;
    let mut esp_fs = Fat::start(block, [1, which, 0, 0], BADGE_FAT_BOOT, ESP_BUF)?;
    let mut data_fs = match Fat::start(block, [0, which, 0, 0], BADGE_FAT_DATA, DATA_BUF) {
        Ok(fat) => fat,
        Err(e) => {
            esp_fs.stop();
            return Err(e);
        }
    };
    let result = copy_system(payload, &mut esp_fs.mount, &mut data_fs.mount, others, progress);
    esp_fs.stop();
    data_fs.stop();
    result
}

fn copy_system(
    payload: &mut Payload,
    esp_fs: &mut Mount,
    data_fs: &mut Mount,
    others: &[Option<Other>; MAX_OTHERS],
    progress: &mut Progress,
) -> Result<(), i64> {
    let boot = &mut payload.boot;
    mkdirs(
        esp_fs,
        &["/EFI", "/EFI/BOOT", "/boot", "/boot/limine", "/foddios", "/foddios/a", "/foddios/b"],
    )?;
    mkdirs(data_fs, &["/FoddiOS"])?;
    let initrd_size = boot.open(".initrd.tar").map(|f| {
        let s = f.size;
        boot.close(f);
        s
    })?;
    let slot = Slot::A.dir();
    let mut path = Buf::<64>::default();
    let files: [(&str, &str); 3] =
        [("foddios-kernel", "kernel"), (".initrd.tar", "initrd.tar"), ("version", "version")];
    for (from, to) in files {
        path.len = 0;
        let _ = core::fmt::Write::write_fmt(&mut path, format_args!("{slot}/{to}"));
        let big = from == ".initrd.tar";
        let copied = copy(boot, from, esp_fs, path.as_str(), |n| {
            if big {
                progress(Step::Copy, 400 + (n * 500 / initrd_size.max(1)) as u32);
            }
        })?;
        println!("installer: copied {from} to {} ({copied} bytes)", path.as_str());
    }
    // Bootloader files and configuration.
    progress(Step::Bootloader, 920);
    copy(boot, "BOOTX64.EFI", esp_fs, "/EFI/BOOT/BOOTX64.EFI", |_| {})?;
    copy(boot, "limine-bios.sys", esp_fs, "/boot/limine/limine-bios.sys", |_| {})?;
    let state = State { others: *others, ..State::installed(payload.version) };
    let mut text = Buf::<1024>::default();
    state.write(&mut text).map_err(|_| EIO)?;
    esp_fs.save(foddi_slots::STATE_PATH, text.as_bytes())?;
    let mut conf = Buf::<2048>::default();
    state.write_limine_conf(Slot::A, &mut conf).map_err(|_| EIO)?;
    esp_fs.save(foddi_slots::LIMINE_CONF_PATH, conf.as_bytes())?;
    progress(Step::Bootloader, 1000);
    println!(
        "installer: done, FoddiOS {} installed in slot a",
        state.version(Slot::A).map_or("?", |v| v.name())
    );
    Ok(())
}
