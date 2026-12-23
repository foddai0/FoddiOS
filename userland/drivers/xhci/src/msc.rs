//! USB mass storage (USB sticks, card readers, external disks) with the
//! Bulk-Only Transport (USB Mass Storage Class Bulk-Only Transport 1.0)
//! and the SCSI block commands (SPC and SBC): INQUIRY, TEST UNIT READY,
//! REQUEST SENSE, READ CAPACITY, READ and WRITE (10 and 16).
//!
//! One disk is served at a time, as the block device behind `/usb`. It
//! keeps working through unplugging: requests then fail with "no device"
//! until a disk is plugged in again.

use crate::usb::{CBW_OFF, CSW_OFF, EpKind, Usb};
use libfoddi::fs::SECTOR;
use libfoddi::println;
use libfoddi::syscall::{self, EINVAL, EIO, ENODEV, EPIPE};

const CBW_SIGNATURE: u32 = 0x4342_5355;
const CSW_SIGNATURE: u32 = 0x5342_5355;
/// Largest transfer: the bulk buffer (64 KiB, 128 sectors).
pub const BULK_SIZE: usize = 64 * 1024;

pub struct Storage {
    pub slot: usize,
    pub interface: u8,
    /// Indices of the bulk endpoints in the device's endpoint table.
    bulk_in: usize,
    bulk_out: usize,
    pub sectors: u64,
    tag: u32,
}

/// Result of a command: passed, failed (ask REQUEST SENSE why).
#[derive(PartialEq, Eq, Debug)]
enum Status {
    Passed,
    Failed,
}

impl Usb {
    /// Sets up a mass storage interface and makes it the USB disk.
    pub fn storage_start(&mut self, slot: usize, interface: u8) {
        let eps = &self.dev[slot].eps;
        let (Some(bulk_in), Some(bulk_out)) = (
            eps.iter().position(|e| e.kind == EpKind::BulkIn && e.interface == interface),
            eps.iter().position(|e| e.kind == EpKind::BulkOut && e.interface == interface),
        ) else {
            return;
        };
        let mut s = Storage { slot, interface, bulk_in, bulk_out, sectors: 0, tag: 1 };
        match self.storage_init(&mut s) {
            Ok(()) => {
                println!(
                    "usb-storage: ready, {} sectors ({} MiB)",
                    s.sectors,
                    s.sectors * SECTOR as u64 / (1024 * 1024)
                );
                self.storage = Some(s);
                self.disks_seen += 1;
            }
            Err(e) => println!("usb-storage: cannot use the disk: error {e}"),
        }
    }

    fn storage_init(&mut self, s: &mut Storage) -> Result<(), i64> {
        // INQUIRY: who is it, and is it a disk (peripheral type 0)?
        let mut cb = [0u8; 6];
        cb[0] = 0x12;
        cb[4] = 36;
        self.scsi(s, &cb, 36, false)?;
        let d = self.bulk_data();
        let mut name = [0u8; 24];
        name.copy_from_slice(&d[8..32]);
        if d[0] & 0x1f != 0 {
            println!("usb-storage: not a disk (peripheral type {})", d[0] & 0x1f);
            return Err(ENODEV);
        }
        let name = core::str::from_utf8(&name).unwrap_or("?");
        println!("usb-storage: {}", name.trim_end());

        // Wait for the medium (card readers, slow sticks): TEST UNIT READY
        // until it passes, asking REQUEST SENSE after each failure.
        let mut ready = false;
        for _ in 0..20 {
            if self.scsi(s, &[0; 6], 0, false)? == Status::Passed {
                ready = true;
                break;
            }
            let _ = self.request_sense(s);
            syscall::sleep_ms(100);
        }
        if !ready {
            println!("usb-storage: no medium");
            return Err(ENODEV);
        }

        // READ CAPACITY (10): last block and block size; (16) for disks
        // larger than 2 TiB.
        let mut cb = [0u8; 10];
        cb[0] = 0x25;
        if self.scsi(s, &cb, 8, false)? != Status::Passed {
            let _ = self.request_sense(s);
            return Err(EIO);
        }
        let d = self.bulk_data();
        let mut last = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) as u64;
        let mut block = u32::from_be_bytes([d[4], d[5], d[6], d[7]]);
        if last == 0xffff_ffff {
            let mut cb = [0u8; 16];
            cb[0] = 0x9e;
            cb[1] = 0x10;
            cb[13] = 32;
            if self.scsi(s, &cb, 32, false)? != Status::Passed {
                return Err(EIO);
            }
            let d = self.bulk_data();
            last = u64::from_be_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]);
            block = u32::from_be_bytes([d[8], d[9], d[10], d[11]]);
        }
        if block as usize != SECTOR {
            println!("usb-storage: blocks of {block} bytes are not supported yet");
            return Err(EINVAL);
        }
        s.sectors = last + 1;
        Ok(())
    }

    fn request_sense(&mut self, s: &mut Storage) -> Result<(u8, u8), i64> {
        let mut cb = [0u8; 6];
        cb[0] = 0x03;
        cb[4] = 18;
        self.scsi(s, &cb, 18, false)?;
        let d = self.bulk_data();
        Ok((d[2] & 0xf, d[12]))
    }

    pub fn bulk_data(&self) -> &'static mut [u8] {
        // SAFETY: the bulk buffer is BULK_SIZE bytes of DMA memory, used by
        // one transfer at a time.
        unsafe { core::slice::from_raw_parts_mut(self.bulk.0, BULK_SIZE) }
    }

    /// Clears a stalled bulk endpoint: on the controller, then on the
    /// device (CLEAR_FEATURE ENDPOINT_HALT).
    fn clear_halt(&mut self, slot: usize, i: usize) {
        self.recover(slot, i);
        let address = self.dev[slot].eps[i].address;
        let _ = self.control(slot, 0x02, 1, 0, address as u16, 0, None);
    }

    /// Bulk-Only Mass Storage Reset, then both endpoints cleared.
    fn reset_recovery(&mut self, s: &Storage) {
        let _ = self.control(s.slot, 0x21, 0xff, 0, s.interface as u16, 0, None);
        self.clear_halt(s.slot, s.bulk_in);
        self.clear_halt(s.slot, s.bulk_out);
    }

    /// Runs one SCSI command: command block wrapper, data (in the bulk
    /// buffer, `len` bytes, `write` for host to device) and status.
    fn scsi(&mut self, s: &mut Storage, cb: &[u8], len: usize, write: bool) -> Result<Status, i64> {
        if !self.dev[s.slot].used {
            return Err(ENODEV);
        }
        s.tag = s.tag.wrapping_add(1);
        let (cbw, cbw_phys) = self.at(CBW_OFF);
        let mut w = [0u8; 31];
        w[0..4].copy_from_slice(&CBW_SIGNATURE.to_le_bytes());
        w[4..8].copy_from_slice(&s.tag.to_le_bytes());
        w[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        w[12] = if write || len == 0 { 0 } else { 0x80 };
        w[14] = cb.len() as u8;
        w[15..15 + cb.len()].copy_from_slice(cb);
        // SAFETY: 31 bytes at the CBW slot of the DMA region.
        unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), cbw, 31) };
        if let Err(e) = self.bulk(s.slot, s.bulk_out, cbw_phys, 31) {
            if e != ENODEV {
                self.reset_recovery(s);
            }
            return Err(e);
        }
        if len > 0 {
            let ep = if write { s.bulk_out } else { s.bulk_in };
            match self.bulk(s.slot, ep, self.bulk.1, len) {
                Ok(_) => {}
                // A stalled data stage still ends with a status.
                Err(EPIPE) => self.clear_halt(s.slot, ep),
                Err(ENODEV) => return Err(ENODEV),
                Err(e) => {
                    self.reset_recovery(s);
                    return Err(e);
                }
            }
        }
        let (csw, csw_phys) = self.at(CSW_OFF);
        let mut got = self.bulk(s.slot, s.bulk_in, csw_phys, 13);
        if got == Err(EPIPE) {
            self.clear_halt(s.slot, s.bulk_in);
            got = self.bulk(s.slot, s.bulk_in, csw_phys, 13);
        }
        let mut r = [0u8; 13];
        // SAFETY: 13 bytes at the CSW slot of the DMA region.
        unsafe { core::ptr::copy_nonoverlapping(csw, r.as_mut_ptr(), 13) };
        let valid = got == Ok(13)
            && u32::from_le_bytes([r[0], r[1], r[2], r[3]]) == CSW_SIGNATURE
            && u32::from_le_bytes([r[4], r[5], r[6], r[7]]) == s.tag;
        if got == Err(ENODEV) {
            return Err(ENODEV);
        }
        if !valid || r[12] >= 2 {
            // Phase error or a broken status: start over.
            self.reset_recovery(s);
            return Err(got.err().unwrap_or(EIO));
        }
        Ok(if r[12] == 0 { Status::Passed } else { Status::Failed })
    }

    /// SYNCHRONIZE CACHE (10): the whole write cache to the medium. A disk
    /// that does not know the command has no cache to write.
    pub fn storage_flush(&mut self) -> Result<(), i64> {
        const ILLEGAL_REQUEST: u8 = 5;
        let Some(mut s) = self.storage.take() else { return Err(ENODEV) };
        let mut cb = [0u8; 10];
        cb[0] = 0x35;
        let mut r = Err(EIO);
        // One retry, as for reads and writes.
        for _ in 0..2 {
            r = match self.scsi(&mut s, &cb, 0, false) {
                Ok(Status::Passed) => Ok(()),
                Ok(Status::Failed) => match self.request_sense(&mut s) {
                    Ok((ILLEGAL_REQUEST, _)) => Ok(()),
                    _ => Err(EIO),
                },
                Err(e) => Err(e),
            };
            if r != Err(EIO) {
                break;
            }
        }
        if self.dev[s.slot].used {
            self.storage = Some(s);
        }
        r
    }

    /// Reads or writes `count` sectors at `sector` through the bulk
    /// buffer (`count` * 512 <= 64 KiB).
    pub fn storage_rw(&mut self, sector: u64, count: usize, write: bool) -> Result<(), i64> {
        let Some(mut s) = self.storage.take() else { return Err(ENODEV) };
        let r = self.storage_rw_on(&mut s, sector, count, write);
        // A disk unplugged meanwhile is gone for good.
        if self.dev[s.slot].used {
            self.storage = Some(s);
        }
        r
    }

    fn storage_rw_on(
        &mut self,
        s: &mut Storage,
        sector: u64,
        count: usize,
        write: bool,
    ) -> Result<(), i64> {
        if count == 0 || count * SECTOR > BULK_SIZE || sector + count as u64 > s.sectors {
            return Err(EINVAL);
        }
        let mut cb = [0u8; 16];
        let cb: &[u8] = if sector + count as u64 <= 1 << 32 {
            cb[0] = if write { 0x2a } else { 0x28 };
            cb[2..6].copy_from_slice(&(sector as u32).to_be_bytes());
            cb[7..9].copy_from_slice(&(count as u16).to_be_bytes());
            &cb[..10]
        } else {
            cb[0] = if write { 0x8a } else { 0x88 };
            cb[2..10].copy_from_slice(&sector.to_be_bytes());
            cb[10..14].copy_from_slice(&(count as u32).to_be_bytes());
            &cb[..16]
        };
        // One retry: a stick may report a unit attention once.
        for attempt in 0..2 {
            if self.scsi(s, cb, count * SECTOR, write)? == Status::Passed {
                return Ok(());
            }
            let (key, asc) = self.request_sense(s).unwrap_or((0, 0));
            if attempt == 1 {
                println!(
                    "usb-storage: {} at {sector} failed (sense key {key:#x}, code {asc:#x})",
                    if write { "write" } else { "read" }
                );
            }
        }
        Err(EIO)
    }
}
