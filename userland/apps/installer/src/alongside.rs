//! Installing in the free space of a disk that already holds another
//! system (ADR-0098). The rules:
//!
//! - no partition that exists is moved, resized or written; the disk must
//!   have a sound GUID partition table with a free area large enough;
//! - the partition table only gains entries ([`foddi_part::existing`]),
//!   and goes back to what it was if the installation fails;
//! - what starts the computer changes last, when FoddiOS is complete:
//!   under UEFI a new entry in the firmware's boot menu, under BIOS the
//!   boot code in the first sector, whose old content is kept and stays in
//!   the start-up menu.
//!
//! The BIOS boot partition holds the disk's old first sector, then
//! Limine's second stage from [`STAGE2_AT`].

use foddi_efiboot as efiboot;
use foddi_part::existing::{self, ARRAY, Refusal, Table};
use foddi_part::{Entry, Guid, SECTOR};
use foddi_slots::{Label, MAX_OTHERS, Other, Start};
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::syscall::{EINVAL, EIO, ENODEV, ENOENT, ENOSPC};
use libfoddi::system::{self, FIRMWARE_BOOT_ORDER, FirmwareValue};

use crate::install::{
    BADGE_FAT_LOOK, BIOS_BOOT_SECTORS, BOOT_NAME, BOOT_SECTORS, DATA_NAME, Disk, Fat, Payload,
    Progress, Step, populate, random_guid,
};

/// Partitions start at multiples of 1 MiB.
const ALIGN: u64 = 2048;
/// The smallest free area we install in: 1 GiB.
pub const MIN_FREE: u64 = 2 * 1024 * 1024;
/// Sectors into the BIOS boot partition where Limine's second stage is.
const STAGE2_AT: u64 = 8;
/// Where Limine's first stage keeps the byte position of the second one
/// (`tools/mkbootcode.sh` checks it at build time).
const STAGE2_FIELD: usize = 0x1a4;
/// The boot code in the first sector; a disk signature and the table
/// follow.
const BOOT_CODE: usize = 440;
const LOOK_BUF: u64 = 0x6400_0000;

/// What the disk seems to hold, from its partition types.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum System {
    Windows,
    Linux,
    Unknown,
}

/// Why FoddiOS cannot be installed next to what is on the disk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Obstacle {
    /// No GUID partition table.
    OldTable,
    /// The table is damaged or unusual: better not to touch it.
    Table,
    /// The largest free area is too small (or no table entry is free).
    NoSpace,
    /// FoddiOS is already on this disk.
    Foddios,
    /// The disk has an EFI system partition, so its system starts in UEFI
    /// mode, but this computer started in BIOS mode: our start-up menu
    /// could not start it.
    StartsUefi,
}

#[derive(Clone, Copy, Debug)]
pub struct Survey {
    /// `None`: the disk is empty.
    pub system: Option<System>,
    /// The size in sectors of the free area we would use.
    pub free: Result<u64, Obstacle>,
    /// The computer started in BIOS mode: the disk's boot code would change.
    pub bios: bool,
}

impl Survey {
    pub const EMPTY: Survey = Survey { system: None, free: Err(Obstacle::NoSpace), bios: false };
}

/// Big working data, kept off the stack.
struct Scratch {
    /// The table as it is on the disk, and with our partitions.
    old: Table,
    new: Table,
    check: [u8; ARRAY],
    mbr: [u8; SECTOR],
    order: FirmwareValue,
    value: FirmwareValue,
}

static mut SCRATCH: Scratch = Scratch {
    old: Table::EMPTY,
    new: Table::EMPTY,
    check: [0; ARRAY],
    mbr: [0; SECTOR],
    order: FirmwareValue::EMPTY,
    value: FirmwareValue::EMPTY,
};

fn scratch() -> &'static mut Scratch {
    // SAFETY: the installer is single-threaded, and `survey` and `install`,
    // the only callers, do not run inside each other.
    unsafe { &mut *core::ptr::addr_of_mut!(SCRATCH) }
}

/// Reads the partition table into `s.old` and `s.mbr` and checks it.
fn load(disk: &mut Disk, s: &mut Scratch) -> Result<Result<(), Refusal>, i64> {
    disk.read(0, &mut s.mbr)?;
    disk.read(1, &mut s.old.primary)?;
    if !foddi_part::is_protective_mbr(&s.mbr) {
        return Ok(Err(Refusal::NotGpt));
    }
    disk.read(disk.sectors - 1, &mut s.old.backup)?;
    let places = existing::entries_lba(&s.old.primary).zip(existing::entries_lba(&s.old.backup));
    let Some((first, second)) = places else { return Ok(Err(Refusal::Damaged)) };
    let room = disk.sectors - foddi_part::ENTRY_SECTORS;
    if first > room || second > room {
        return Ok(Err(Refusal::Damaged));
    }
    disk.read(first, &mut s.old.entries)?;
    disk.read(second, &mut s.check)?;
    Ok(s.old.check(disk.sectors, &s.mbr, &s.check))
}

fn is_ours(e: &Entry) -> bool {
    e.name_is(BOOT_NAME) || e.name_is(DATA_NAME)
}

/// Looks at the chosen disk. Only reads. `power` is the system control
/// capability.
pub fn survey(disk: &mut Disk, power: Handle) -> Result<Survey, i64> {
    if disk.sectors < MIN_FREE {
        return Ok(Survey::EMPTY);
    }
    let s = scratch();
    let bios = firmware(power, &mut s.order) == Firmware::Bios;
    let table = load(disk, s)?;
    match table {
        Err(Refusal::NotGpt) => {
            // Without the signature the sector holds no table at all.
            let used = foddi_part::mbr_entries(&s.mbr).is_some();
            return Ok(Survey {
                system: used.then_some(System::Unknown),
                free: Err(Obstacle::OldTable),
                bios,
            });
        }
        Err(_) => {
            return Ok(Survey { system: Some(System::Unknown), free: Err(Obstacle::Table), bios });
        }
        Ok(()) => {}
    }
    if s.old.used().next().is_none() {
        return Ok(Survey::EMPTY);
    }
    let has = |kind: Guid| s.old.used().any(|(_, e)| e.kind == kind);
    let efi = has(Guid::EFI_SYSTEM);
    // Data disks prepared by Windows have a reserved partition too, but
    // nothing to start.
    let system = if has(Guid::MICROSOFT_RESERVED) && efi {
        System::Windows
    } else if has(Guid::LINUX) {
        System::Linux
    } else {
        System::Unknown
    };
    let (_, size) = s.old.largest_free(ALIGN);
    let free = if s.old.used().any(|(_, e)| is_ours(&e)) {
        Err(Obstacle::Foddios)
    } else if bios && efi {
        Err(Obstacle::StartsUefi)
    } else if size < MIN_FREE || s.old.used().count() + 3 > foddi_part::MAX_ENTRIES {
        Err(Obstacle::NoSpace)
    } else {
        Ok(size)
    };
    Ok(Survey { system: Some(system), free, bios })
}

/// How a failed installation left the disk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Failure {
    pub error: i64,
    /// The partition table and the boot code are as before.
    pub restored: bool,
}

/// What the user must know after a complete installation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Done {
    /// FoddiOS is in the computer's start-up; if not, it starts only from
    /// the firmware's own boot menu.
    pub starts: bool,
    /// The start-up menu lists another system.
    pub listed: bool,
}

/// Which firmware started the computer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Firmware {
    Bios,
    Uefi,
}

/// Asks the kernel, and leaves the firmware's boot order in `order`.
fn firmware(system: Handle, order: &mut FirmwareValue) -> Firmware {
    match system::firmware_get(system, FIRMWARE_BOOT_ORDER, order) {
        Err(ENODEV) => Firmware::Bios,
        _ => Firmware::Uefi,
    }
}

/// Installs FoddiOS in the largest free area of the disk. `system` is the
/// system control capability (for the firmware's boot entries), `name`
/// what to call the other system when nothing names it.
pub fn install(
    disk: &mut Disk,
    block: Handle,
    vfs: Handle,
    system: Handle,
    name: Label,
    progress: &mut Progress,
) -> Result<Done, Failure> {
    let untouched = |error| Failure { error, restored: true };
    let mut payload = Payload::load(vfs).map_err(untouched)?;
    let result = with_payload(disk, block, system, name, &mut payload, progress);
    payload.done();
    result
}

fn with_payload(
    disk: &mut Disk,
    block: Handle,
    system: Handle,
    name: Label,
    payload: &mut Payload,
    progress: &mut Progress,
) -> Result<Done, Failure> {
    let untouched = |error| Failure { error, restored: true };
    let s = scratch();
    progress(Step::Partition, 0);
    // The table again: what is on the disk now counts.
    match load(disk, s) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            println!("installer: partition table refused: {e:?}");
            return Err(untouched(EINVAL));
        }
        Err(e) => return Err(untouched(e)),
    }
    let (start, size) = s.old.largest_free(ALIGN);
    if size < MIN_FREE || s.old.used().any(|(_, e)| is_ours(&e)) {
        return Err(untouched(ENOSPC));
    }
    let firmware = firmware(system, &mut s.order);
    if firmware == Firmware::Bios && s.old.used().any(|(_, e)| e.kind == Guid::EFI_SYSTEM) {
        return Err(untouched(EINVAL));
    }

    // The new entries, only in memory so far.
    s.new.clone_from(&s.old);
    let mut at = start;
    let mut add = |kind, sectors: u64, name| {
        let e = Entry::new(kind, random_guid(), at, at + sectors - 1, name);
        at += sectors;
        s.new.add(&e).map(|index| (index, e)).map_err(|_| untouched(ENOSPC))
    };
    let bios = match firmware {
        Firmware::Bios => Some(add(Guid::BIOS_BOOT, BIOS_BOOT_SECTORS, "FoddiOS BIOS boot")?),
        Firmware::Uefi => None,
    };
    let (boot_index, boot) = add(Guid::EFI_SYSTEM, BOOT_SECTORS, BOOT_NAME)?;
    let used = boot.last_lba + 1 - start;
    let (_, data) = add(Guid::BASIC_DATA, size - used, DATA_NAME)?;
    println!(
        "installer: next to another system: boot {}..{}, data {}..{} of {} sectors",
        boot.first_lba, boot.last_lba, data.first_lba, data.last_lba, disk.sectors
    );

    let mut others = [None; MAX_OTHERS];
    if let Some((index, _)) = bios {
        if s.mbr[..BOOT_CODE].iter().any(|&b| b != 0) {
            let partition = index as u8 + 1;
            others[0] = Some(Other { name, start: Start::Sector { partition } });
        }
    } else {
        find_others(disk, block, system, name, s, &mut others);
    }
    for o in others.iter().flatten() {
        println!("installer: start-up menu: {} ({})", o.name.as_str(), kind_of(&o.start));
    }

    let written = (|| {
        if let Some((_, part)) = bios {
            // In free space: nothing refers to it yet.
            disk.zero(part.first_lba, BIOS_BOOT_SECTORS)?;
            disk.write(part.first_lba, &s.mbr)?;
            disk.write(part.first_lba + STAGE2_AT, payload.stage2())?;
        }
        write_table(disk, &s.new, &mut s.check)?;
        progress(Step::Partition, 50);
        populate(disk, block, payload, (boot, data), &others, progress)?;
        if let Some((_, part)) = bios {
            let mut sector = s.mbr;
            sector[..BOOT_CODE].copy_from_slice(&payload.mbr_code);
            let place = (part.first_lba + STAGE2_AT) * SECTOR as u64;
            sector[STAGE2_FIELD..STAGE2_FIELD + 8].copy_from_slice(&place.to_le_bytes());
            disk.write(0, &sector)?;
        }
        Ok(())
    })();
    if let Err(error) = written {
        let restored = restore(disk, s);
        println!(
            "installer: partition table {}",
            if restored { "put back as it was" } else { "could not be put back" }
        );
        return Err(Failure { error, restored });
    }
    let starts = match firmware {
        Firmware::Bios => true,
        Firmware::Uefi => {
            let partition = efiboot::Partition {
                number: boot_index as u32 + 1,
                first_lba: boot.first_lba,
                sectors: boot.sectors(),
                guid: boot.id.0,
            };
            match add_boot_entry(system, &partition, &mut s.order, &mut s.value) {
                Ok(id) => {
                    println!("installer: firmware boot entry Boot{id:04X} added, first in order");
                    true
                }
                Err(e) => {
                    println!("installer: the firmware took no boot entry: error {e}");
                    false
                }
            }
        }
    };
    println!("installer: done next to another system");
    Ok(Done { starts, listed: others.iter().any(Option::is_some) })
}

fn kind_of(start: &Start) -> &'static str {
    match start {
        Start::Entry => "firmware entry",
        Start::File { .. } => "EFI program",
        Start::Sector { .. } => "boot sector",
    }
}

/// Writes both copies of the table, the backup first, and reads them back.
/// A power cut in the middle leaves one sound copy.
fn write_table(disk: &mut Disk, t: &Table, check: &mut [u8; ARRAY]) -> Result<(), i64> {
    let last = disk.sectors - 1;
    for (header, lba) in [(&t.backup, last), (&t.primary, 1)] {
        let entries = existing::entries_lba(header).ok_or(EIO)?;
        disk.write(entries, &t.entries)?;
        disk.write(lba, header)?;
        disk.read(entries, check)?;
        let mut sector = [0; SECTOR];
        disk.read(lba, &mut sector)?;
        if *check != t.entries || sector != *header {
            return Err(EIO);
        }
    }
    Ok(())
}

/// Puts the old table and the old first sector back.
fn restore(disk: &mut Disk, s: &mut Scratch) -> bool {
    let sector = disk.write(0, &s.mbr);
    write_table(disk, &s.old, &mut s.check).is_ok() && sector.is_ok()
}

/// Finds how the systems on this disk start: from the firmware's boot
/// entries, then from EFI partitions without one that hold the standard
/// boot program.
fn find_others(
    disk: &Disk,
    block: Handle,
    system: Handle,
    name: Label,
    s: &mut Scratch,
    others: &mut [Option<Other>; MAX_OTHERS],
) {
    let mut count = 0;
    let mut known = [Guid::ZERO; MAX_OTHERS];
    for id in efiboot::order(s.order.as_bytes()) {
        if count == MAX_OTHERS {
            return;
        }
        if system::firmware_get(system, id as u64, &mut s.value).is_err() {
            continue;
        }
        let Some(entry) = efiboot::Entry::parse(s.value.as_bytes()) else { continue };
        let Some(part) = entry.partition.map(|p| Guid(p.guid)) else { continue };
        if !entry.active || entry.is_ours() || !s.old.used().any(|(_, e)| e.id == part) {
            continue;
        }
        let (mut text, mut path) = ([0; 128], [0; 128]);
        let title = entry.description(&mut text).unwrap_or("");
        let exact = Label::exact(title).filter(|l| !l.as_str().contains('/'));
        let file = entry.path(&mut path).and_then(Label::exact);
        let file = file.filter(|p| p.as_str().starts_with('/') && !p.as_str().contains(' '));
        let found = match exact {
            // Limine looks the entry up by its name, so it must be the
            // only one with it.
            Some(name) if is_unique(system, &s.order, title) => {
                Some(Other { name, start: Start::Entry })
            }
            _ => file.zip(Label::exact(core::str::from_utf8(&part.text()).unwrap_or(""))).map(
                |(path, partition)| Other {
                    name: Label::cleaned(title).unwrap_or(name),
                    start: Start::File { partition, path },
                },
            ),
        };
        if found.is_some() {
            others[count] = found;
            known[count] = part;
            count += 1;
        }
    }
    for (_, e) in s.old.used().filter(|(_, e)| e.kind == Guid::EFI_SYSTEM) {
        if count == MAX_OTHERS || known.contains(&e.id) || !has_loader(disk, block, &e) {
            continue;
        }
        let partition = Label::exact(core::str::from_utf8(&e.id.text()).unwrap_or(""));
        if let Some((partition, path)) = partition.zip(Label::exact("/EFI/BOOT/BOOTX64.EFI")) {
            others[count] = Some(Other { name, start: Start::File { partition, path } });
            count += 1;
        }
    }
}

/// Whether only one entry of the boot order is called `title` (the case of
/// letters does not count).
fn is_unique(system: Handle, order: &FirmwareValue, title: &str) -> bool {
    let mut value = FirmwareValue::EMPTY;
    let same = efiboot::order(order.as_bytes()).filter(|&id| {
        system::firmware_get(system, id as u64, &mut value).is_ok()
            && efiboot::Entry::parse(value.as_bytes()).is_some_and(|e| {
                e.description(&mut [0; 128]).is_some_and(|d| d.eq_ignore_ascii_case(title))
            })
    });
    same.count() == 1
}

/// Whether the EFI partition `e` holds the standard boot program. The fat
/// server only reads for this.
fn has_loader(disk: &Disk, block: Handle, e: &Entry) -> bool {
    let args = [3, disk.index as u64 + 1, e.first_lba, 0];
    let Ok(mut fat) = Fat::start(block, args, BADGE_FAT_LOOK, LOOK_BUF) else { return false };
    let found = match fat.mount.open("/EFI/BOOT/BOOTX64.EFI") {
        Ok(f) => {
            let program = !f.is_dir && f.size > 0;
            fat.mount.close(f);
            program
        }
        Err(_) => false,
    };
    fat.stop();
    found
}

/// Adds FoddiOS to the firmware's boot entries, in front of the others
/// (which stay, in their order). Returns the entry's number.
fn add_boot_entry(
    system: Handle,
    partition: &efiboot::Partition,
    order: &mut FirmwareValue,
    value: &mut FirmwareValue,
) -> Result<u16, i64> {
    match system::firmware_get(system, FIRMWARE_BOOT_ORDER, order) {
        Ok(()) | Err(ENOENT) => {}
        Err(e) => return Err(e),
    }
    // An entry of an earlier installation is used again.
    let mut id = None;
    for n in efiboot::order(order.as_bytes()) {
        if system::firmware_get(system, n as u64, value).is_ok()
            && efiboot::Entry::parse(value.as_bytes()).is_some_and(|e| e.is_ours())
        {
            id = Some(n);
            break;
        }
    }
    let id = match id {
        Some(id) => id,
        None => (0..0x100)
            .find(|&n| system::firmware_get(system, n as u64, value) == Err(ENOENT))
            .ok_or(ENOSPC)?,
    };
    let mut bytes = [0u8; 512];
    let n = efiboot::our_entry(partition, &mut bytes).ok_or(EIO)?;
    value.set(&bytes[..n]);
    system::firmware_set(system, id as u64, value)?;
    let result = (|| {
        system::firmware_get(system, id as u64, value)?;
        if value.as_bytes() != &bytes[..n] {
            return Err(EIO);
        }
        let n = efiboot::order_with_first(order.as_bytes(), id, &mut bytes).ok_or(ENOSPC)?;
        value.set(&bytes[..n]);
        system::firmware_set(system, FIRMWARE_BOOT_ORDER, value)
    })();
    if let Err(e) = result {
        // No entry is better than half of one.
        value.set(&[]);
        let _ = system::firmware_set(system, id as u64, value);
        return Err(e);
    }
    Ok(id)
}
