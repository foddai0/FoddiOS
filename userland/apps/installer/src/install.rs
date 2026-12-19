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

use foddi_part::{ENTRY_SECTORS, ENTRY_SIZE, Entry, Gpt, Guid, MAX_ENTRIES, SECTOR};
use foddi_slots::{Buf, Slot, State, Version};
use libfoddi::fs::{self, BUF_SIZE, Mount};
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall::{self, EINVAL, EIO, ENOSPC};

/// The BIOS boot partition must sit where Limine's stage 1 looks for its
/// second stage (`tools/mkbootcode.sh`).
const BIOS_BOOT_LBA: u64 = 2048;
const BIOS_BOOT_SECTORS: u64 = 2048;
const BOOT_SECTORS: u64 = 512 * 2048;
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

    fn zero(&mut self, mut lba: u64, mut count: u64) -> Result<(), i64> {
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

fn random_guid() -> Guid {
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
    stage2: [u8; 64 * 1024],
    array: [u8; MAX_ENTRIES * ENTRY_SIZE],
    gpt: Option<Gpt>,
}

static mut SCRATCH: Scratch =
    Scratch { stage2: [0; 64 * 1024], array: [0; MAX_ENTRIES * ENTRY_SIZE], gpt: None };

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

/// Starts a fat server for one partition of the disk and connects to it.
fn start_fat(block: Handle, which: u64, disk: usize, badge: u64, buf: u64) -> Result<Mount, i64> {
    let ep = ipc::endpoint_create()?;
    let blk = ipc::cap_mint(block, rights::SEND | rights::GRANT, badge)?;
    let grants = [Grant::only(ep, rights::RECV), Grant::only(blk, rights::SEND)];
    // The server looks only at the disk being installed.
    let p = process::spawn("fat", &grants, [which, disk as u64 + 1, 0, 0])?;
    let _ = ipc::cap_close(p);
    let _ = ipc::cap_close(blk);
    let client = ipc::cap_mint(ep, fs::CLIENT_RIGHTS, 1)?;
    let mut m = Mount::attach(client, buf)?;
    // Fails with "no device" if the server found no volume.
    let root = m.open("")?;
    m.close(root);
    Ok(m)
}

fn mkdirs(m: &mut Mount, dirs: &[&str]) -> Result<(), i64> {
    for d in dirs {
        let f = m.create(d, true)?;
        m.close(f);
    }
    Ok(())
}

/// Installs FoddiOS on the disk. `block` is the block endpoint (with the
/// grant right), `vfs` the vfs endpoint (for `/boot`).
pub fn install(
    disk: &mut Disk,
    block: Handle,
    vfs: Handle,
    progress: &mut Progress,
) -> Result<(), i64> {
    if disk.sectors < MIN_SECTORS {
        return Err(ENOSPC);
    }
    let mut boot = Mount::connect(vfs, "boot", BOOT_FS_BUF)?;
    // SAFETY: single-threaded; install() is the only user and does not
    // run twice at once.
    let scratch = unsafe { &mut *core::ptr::addr_of_mut!(SCRATCH) };
    let stage2 = &mut scratch.stage2;
    let mut mbr_code = [0u8; 440];
    let mut version = [0u8; 128];
    if read_small(&mut boot, "limine-mbr.bin", &mut mbr_code)? != 440 {
        return Err(EIO);
    }
    let stage2_len = read_small(&mut boot, "limine-stage2.bin", stage2)?;
    let version_len = read_small(&mut boot, "version", &mut version)?;
    let version = core::str::from_utf8(&version[..version_len])
        .ok()
        .and_then(|s| Version::parse(s.trim()))
        .ok_or(EIO)?;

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
    disk.write(BIOS_BOOT_LBA, &stage2[..stage2_len.div_ceil(SECTOR) * SECTOR])?;
    let array = &mut scratch.array;
    gpt.entries_bytes(array);
    disk.write(2, array)?;
    disk.write(gpt.backup_entries_lba(), array)?;
    disk.write(1, &gpt.header(false))?;
    disk.write(gpt.backup_header_lba(), &gpt.header(true))?;
    let mut mbr = [0u8; SECTOR];
    mbr[..440].copy_from_slice(&mbr_code);
    gpt.protective_mbr(&mut mbr);
    disk.write(0, &mbr)?;
    progress(Step::Partition, 50);

    // 2. File systems.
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

    // 3. The system into slot A, through fat servers of our own.
    let mut esp_fs = start_fat(block, 1, disk.index, BADGE_FAT_BOOT, ESP_BUF)?;
    let mut data_fs = start_fat(block, 0, disk.index, BADGE_FAT_DATA, DATA_BUF)?;
    mkdirs(
        &mut esp_fs,
        &["/EFI", "/EFI/BOOT", "/boot", "/boot/limine", "/foddios", "/foddios/a", "/foddios/b"],
    )?;
    mkdirs(&mut data_fs, &["/FoddiOS"])?;
    let initrd_size = boot.open(".initrd.tar").map(|f| {
        let s = f.size;
        boot.close(f);
        s
    })?;
    let slot = Slot::A.dir();
    let mut path = Buf::<64>::default();
    let files: [(&str, &str); 3] =
        [("foddios-kernel", "kernel"), (".initrd.tar", "initrd.tar"), ("version", "version")];
    let mut base = 0u64;
    for (from, to) in files {
        path.len = 0;
        let _ = core::fmt::Write::write_fmt(&mut path, format_args!("{slot}/{to}"));
        let big = from == ".initrd.tar";
        let copied = copy(&mut boot, from, &mut esp_fs, path.as_str(), |n| {
            if big {
                progress(Step::Copy, 400 + (n * 500 / initrd_size.max(1)) as u32);
            }
        })?;
        base += copied;
        println!("installer: copied {from} to {} ({copied} bytes)", path.as_str());
    }
    let _ = base;

    // 4. Bootloader files and configuration.
    progress(Step::Bootloader, 920);
    copy(&mut boot, "BOOTX64.EFI", &mut esp_fs, "/EFI/BOOT/BOOTX64.EFI", |_| {})?;
    copy(&mut boot, "limine-bios.sys", &mut esp_fs, "/boot/limine/limine-bios.sys", |_| {})?;
    let state = State::installed(version);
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
