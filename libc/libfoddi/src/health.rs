//! The protocol of `healthd`, the health monitor (A2). init gives it an
//! endpoint to receive on; `claude-d` (badge [`BADGE_CLAUDE`]) and Settings
//! (through the shell, badge [`BADGE_SETTINGS`]) call it. A reply's label
//! is 0 or a negative error code.

use crate::ipc::{self, Handle, Message};

pub const BADGE_CLAUDE: u64 = 1;
pub const BADGE_SETTINGS: u64 = 2;

/// Gives healthd a memory object (`cap`, at least [`REPORT_SIZE`] bytes)
/// to write reports into, one per badge.
pub const HEALTH_ATTACH: u64 = 1;
/// Writes the current report (English text, for Claude and the journal)
/// into the attached buffer. Reply: `data[0]` its length.
pub const HEALTH_REPORT: u64 = 2;
/// The numbers of the moment. Reply: see [`Status`].
pub const HEALTH_STATUS: u64 = 3;

/// Size of a report buffer.
pub const REPORT_SIZE: usize = 8 * 1024;

/// The system at a glance.
#[derive(Clone, Copy, Debug, Default)]
pub struct Status {
    /// Processor use over the last sample, in thousandths.
    pub cpu_permille: u64,
    pub free_ram: u64,
    pub total_ram: u64,
    /// Disk space (0 and 0 without a disk).
    pub disk_free: u64,
    pub disk_total: u64,
    /// Incidents going on now.
    pub incidents: u64,
}

impl Status {
    pub fn encode(&self, msg: &mut Message) {
        msg.data = [
            self.cpu_permille,
            self.free_ram,
            self.total_ram,
            self.disk_free,
            self.disk_total,
            self.incidents,
        ];
    }

    pub fn decode(msg: &Message) -> Status {
        let d = msg.data;
        Status {
            cpu_permille: d[0],
            free_ram: d[1],
            total_ram: d[2],
            disk_free: d[3],
            disk_total: d[4],
            incidents: d[5],
        }
    }
}

fn check(msg: &Message) -> Result<(), i64> {
    if (msg.label as i64) < 0 { Err(msg.label as i64) } else { Ok(()) }
}

/// Attaches a report buffer: creates [`REPORT_SIZE`] bytes, maps them at
/// `addr` (page aligned) and hands them to healthd.
pub fn attach(healthd: Handle, addr: u64) -> Result<&'static mut [u8], i64> {
    let mem = ipc::mem_create(REPORT_SIZE as u64)?;
    ipc::mem_map(mem, addr)?;
    let mut msg = Message::new(HEALTH_ATTACH);
    msg.cap = mem as u64;
    ipc::call(healthd, &mut msg)?;
    check(&msg)?;
    // SAFETY: the object was just mapped there, writable, REPORT_SIZE bytes,
    // and nothing else in this process uses that range.
    Ok(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, REPORT_SIZE) })
}

/// Asks for a report in the attached buffer; returns its length.
pub fn report(healthd: Handle) -> Result<usize, i64> {
    let mut msg = Message::new(HEALTH_REPORT);
    ipc::call(healthd, &mut msg)?;
    check(&msg)?;
    Ok((msg.data[0] as usize).min(REPORT_SIZE))
}

pub fn status(healthd: Handle) -> Result<Status, i64> {
    let mut msg = Message::new(HEALTH_STATUS);
    ipc::call(healthd, &mut msg)?;
    check(&msg)?;
    Ok(Status::decode(&msg))
}
