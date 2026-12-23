//! The protocol of `healthd`, the health monitor (A2). init gives it an
//! endpoint to receive on; `claude-d` (badge [`BADGE_CLAUDE`]) and Settings
//! (through the shell, badge [`BADGE_SETTINGS`]) call it. A reply's label
//! is 0 or a negative error code.

use crate::ipc::{self, Handle, Message};

pub const BADGE_CLAUDE: u64 = 1;
pub const BADGE_SETTINGS: u64 = 2;
/// securityd, which logs its fixes in the history (ADR-0061).
pub const BADGE_SECURITY: u64 = 3;

/// Gives healthd a memory object (`cap`, at least [`REPORT_SIZE`] bytes)
/// to write reports into, one per badge.
pub const HEALTH_ATTACH: u64 = 1;
/// Writes the current report (English text, for Claude and the journal)
/// into the attached buffer. Reply: `data[0]` its length.
pub const HEALTH_REPORT: u64 = 2;
/// The numbers of the moment. Reply: see [`Status`].
pub const HEALTH_STATUS: u64 = 3;

/// Signals `data[0]` bits on the notification `cap` whenever the
/// proposals change or FoddiOS fixed something by itself (one watcher: the
/// desktop).
pub const HEALTH_WATCH: u64 = 4;
/// The first repair waiting for the user's answer. Reply: see
/// [`Proposal`]; `data[0]` = 0 when none waits.
pub const HEALTH_PROPOSAL: u64 = 5;
/// Answers proposal `data[0]`: `data[1]` = 1 to repair, 0 to leave it.
pub const HEALTH_DECIDE: u64 = 6;
/// The repair rules: `data[0]` holds 2 bits per family of
/// `foddi_health::FAMILIES` (family `i` in bits `2i..2i+2`: 0 off, 1 ask,
/// 2 auto), `data[1]` = 1 when Claude explains incidents. [`rules`] and
/// [`set_rules`] unpack and pack them.
pub const HEALTH_RULES: u64 = 7;
/// Sets the rules (same layout) and saves them (Settings' badge only).
pub const HEALTH_SET_RULES: u64 = 8;
/// Signals `data[0]` bits on the notification `cap` whenever an incident
/// waits for Claude's diagnosis (claude-d's badge only, ADR-0034).
pub const HEALTH_WATCH_DIAGNOSIS: u64 = 9;
/// Takes the oldest incident waiting for a diagnosis: its description
/// goes into the attached buffer. Reply: `data[0]` its length, 0 when
/// none waits; `data[1]` the family (index into `FAMILIES`).
pub const HEALTH_NEXT_DIAGNOSIS: u64 = 10;
/// The shell says whether desktop program `data[0]` (a pid) has a window
/// on the screen: `data[1]` = 1 shown, 0 none or all minimized (Settings'
/// badge, which the shell holds). healthd times how long each program
/// stays out of sight for the `idle-memory` family (ADR-0061).
pub const HEALTH_APP_WINDOW: u64 = 11;
/// Adds a line to the history of what FoddiOS did (securityd's badge
/// only): one whole line in the `foddi_health::history` format, with its
/// line break, is in the attached buffer, `data[0]` its length.
pub const HEALTH_LOG: u64 = 12;
/// The newest fix FoddiOS made by itself (ADR-0061 step 2), for the
/// desktop's notice; healthd signals the [`HEALTH_WATCH`] bits when there is
/// a new one. Reply: see [`Fix`]; `data[0]` = 0 when there has been none
/// since healthd started.
pub const HEALTH_LAST_FIX: u64 = 13;
/// The next automatic fix that waits for an explanation (ADR-0061 step 5b,
/// claude-d's badge only, while the diagnosis switch is on). Reply: see
/// [`Fix`]; the name is empty for security fixes, whose file names stay on
/// the computer. `data[0]` = 0 when none waits.
pub const HEALTH_NEXT_EXPLANATION: u64 = 14;
/// The explanation of fix `data[1]`, `data[0]` bytes of UTF-8 in the attached
/// buffer (claude-d's badge only). healthd adds it to the history.
pub const HEALTH_EXPLAINED: u64 = 15;

/// The family number of a known malicious file in a [`Fix`] (it has no
/// rule, so it comes after the families of `foddi_health::FAMILIES`).
pub const FAMILY_MALICIOUS: u64 = 7;

/// What a [`Fix`] did.
pub const FIX_END: u64 = 0;
pub const FIX_QUARANTINE: u64 = 1;
pub const FIX_CLOSE: u64 = 2;
pub const FIX_OTHER: u64 = 3;

/// How many families [`rules`] has room for, and the index of its
/// diagnosis switch.
pub const RULE_WORDS: usize = 8;
pub const DIAGNOSE: usize = RULE_WORDS - 1;

/// A fix FoddiOS made by itself: number `seq` (counted from 1 since healthd
/// started), family `family` (an index into `foddi_health::FAMILIES`, or
/// [`FAMILY_MALICIOUS`]), what it did (`FIX_*`) and to what (`name`: a
/// program, a file's name without its folder, a service).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fix {
    pub seq: u64,
    pub family: u64,
    pub action: u64,
    name: [u8; 24],
}

impl Fix {
    pub fn new(seq: u64, family: u64, action: u64, name: &str) -> Fix {
        let mut n = [0u8; 24];
        // Whole characters only, so the name stays UTF-8.
        let mut len = 0;
        for c in name.chars() {
            if len + c.len_utf8() > n.len() {
                break;
            }
            c.encode_utf8(&mut n[len..]);
            len += c.len_utf8();
        }
        Fix { seq, family, action, name: n }
    }

    pub fn name(&self) -> &str {
        let n = self.name.iter().position(|&c| c == 0).unwrap_or(24);
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }

    pub fn encode(&self, msg: &mut Message) {
        msg.data[0] = self.seq;
        msg.data[1] = self.family;
        msg.data[2] = self.action;
        for (i, w) in msg.data[3..6].iter_mut().enumerate() {
            *w = u64::from_le_bytes(self.name[i * 8..i * 8 + 8].try_into().unwrap());
        }
    }

    fn decode(msg: &Message) -> Fix {
        let mut name = [0u8; 24];
        for i in 0..3 {
            name[i * 8..i * 8 + 8].copy_from_slice(&msg.data[3 + i].to_le_bytes());
        }
        Fix { seq: msg.data[0], family: msg.data[1], action: msg.data[2], name }
    }
}

/// The newest fix FoddiOS made by itself, if any.
pub fn last_fix(healthd: Handle) -> Result<Option<Fix>, i64> {
    let mut msg = Message::new(HEALTH_LAST_FIX);
    ipc::call(healthd, &mut msg)?;
    check(&msg)?;
    Ok((msg.data[0] != 0).then(|| Fix::decode(&msg)))
}

/// Takes the next fix to explain, if any.
pub fn next_explanation(healthd: Handle) -> Result<Option<Fix>, i64> {
    let mut msg = Message::new(HEALTH_NEXT_EXPLANATION);
    ipc::call(healthd, &mut msg)?;
    check(&msg)?;
    Ok((msg.data[0] != 0).then(|| Fix::decode(&msg)))
}

/// Hands the explanation of fix `seq` over, through the attached buffer.
pub fn explained(healthd: Handle, buf: &mut [u8], seq: u64, text: &str) -> Result<(), i64> {
    let n = text.len().min(buf.len());
    buf[..n].copy_from_slice(&text.as_bytes()[..n]);
    let mut msg = Message::new(HEALTH_EXPLAINED);
    msg.data[0] = n as u64;
    msg.data[1] = seq;
    ipc::call(healthd, &mut msg)?;
    check(&msg)
}

/// A repair that waits for the user: end process `pid` (named `name`)
/// after an incident of family `family` (an index into
/// `foddi_health::FAMILIES`).
#[derive(Clone, Copy, Debug)]
pub struct Proposal {
    pub id: u64,
    pub pid: u64,
    pub family: u64,
    name: [u8; 24],
}

impl Proposal {
    pub fn new(id: u64, pid: u64, family: u64, name: &str) -> Proposal {
        let mut n = [0u8; 24];
        let len = name.len().min(24);
        n[..len].copy_from_slice(&name.as_bytes()[..len]);
        Proposal { id, pid, family, name: n }
    }

    pub fn name(&self) -> &str {
        let n = self.name.iter().position(|&c| c == 0).unwrap_or(24);
        core::str::from_utf8(&self.name[..n]).unwrap_or("?")
    }

    pub fn encode(&self, msg: &mut Message) {
        msg.data[0] = self.id;
        msg.data[1] = self.pid;
        msg.data[2] = self.family;
        for (i, w) in msg.data[3..6].iter_mut().enumerate() {
            *w = u64::from_le_bytes(self.name[i * 8..i * 8 + 8].try_into().unwrap());
        }
    }

    fn decode(msg: &Message) -> Proposal {
        let mut name = [0u8; 24];
        for i in 0..3 {
            name[i * 8..i * 8 + 8].copy_from_slice(&msg.data[3 + i].to_le_bytes());
        }
        Proposal { id: msg.data[0], pid: msg.data[1], family: msg.data[2], name }
    }
}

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

/// Signals `bits` on `notification` when the proposals change.
pub fn watch(healthd: Handle, notification: Handle, bits: u64) -> Result<(), i64> {
    let send = ipc::cap_dup(notification, ipc::rights::SEND | ipc::rights::GRANT)?;
    let mut msg = Message::new(HEALTH_WATCH);
    msg.cap = send as u64;
    msg.data[0] = bits;
    let r = ipc::call(healthd, &mut msg).and_then(|_| check(&msg));
    let _ = ipc::cap_close(send);
    r
}

/// The first proposal waiting, if any.
pub fn proposal(healthd: Handle) -> Result<Option<Proposal>, i64> {
    let mut msg = Message::new(HEALTH_PROPOSAL);
    ipc::call(healthd, &mut msg)?;
    check(&msg)?;
    Ok((msg.data[0] != 0).then(|| Proposal::decode(&msg)))
}

/// Answers a proposal: `repair` true ends the program.
pub fn decide(healthd: Handle, id: u64, repair: bool) -> Result<(), i64> {
    let mut msg = Message::new(HEALTH_DECIDE);
    msg.data[0] = id;
    msg.data[1] = u64::from(repair);
    ipc::call(healthd, &mut msg)?;
    check(&msg)
}

/// The repair rules: 0 off, 1 ask, 2 auto, per family, and the diagnosis
/// switch at [`DIAGNOSE`].
pub fn rules(healthd: Handle) -> Result<[u64; RULE_WORDS], i64> {
    let mut msg = Message::new(HEALTH_RULES);
    ipc::call(healthd, &mut msg)?;
    check(&msg)?;
    let mut out = [0u64; RULE_WORDS];
    for (i, w) in out[..DIAGNOSE].iter_mut().enumerate() {
        *w = msg.data[0] >> (2 * i) & 3;
    }
    out[DIAGNOSE] = msg.data[1] & 1;
    Ok(out)
}

/// Packs rules as [`rules`] returns them into the message words.
pub fn pack_rules(modes: &[u64; RULE_WORDS], data: &mut [u64; 6]) {
    data[0] = modes[..DIAGNOSE].iter().enumerate().fold(0, |w, (i, m)| w | (m & 3) << (2 * i));
    data[1] = modes[DIAGNOSE] & 1;
}

/// Logs `line` (see [`HEALTH_LOG`]) through the attached buffer `buf`.
pub fn log(healthd: Handle, buf: &mut [u8], line: &[u8]) -> Result<(), i64> {
    let n = line.len().min(buf.len());
    buf[..n].copy_from_slice(&line[..n]);
    let mut msg = Message::new(HEALTH_LOG);
    msg.data[0] = n as u64;
    ipc::call(healthd, &mut msg)?;
    check(&msg)
}

/// Signals `bits` on `notification` when an incident waits for a diagnosis.
pub fn watch_diagnosis(healthd: Handle, notification: Handle, bits: u64) -> Result<(), i64> {
    let send = ipc::cap_dup(notification, ipc::rights::SEND | ipc::rights::GRANT)?;
    let mut msg = Message::new(HEALTH_WATCH_DIAGNOSIS);
    msg.cap = send as u64;
    msg.data[0] = bits;
    let r = ipc::call(healthd, &mut msg).and_then(|_| check(&msg));
    let _ = ipc::cap_close(send);
    r
}

/// Takes the next incident to diagnose into the attached buffer: its
/// length (0 when none waits) and its family.
pub fn next_diagnosis(healthd: Handle) -> Result<(usize, u64), i64> {
    let mut msg = Message::new(HEALTH_NEXT_DIAGNOSIS);
    ipc::call(healthd, &mut msg)?;
    check(&msg)?;
    Ok(((msg.data[0] as usize).min(REPORT_SIZE), msg.data[1]))
}

/// Tells healthd whether desktop program `pid` has a window shown.
pub fn app_window(healthd: Handle, pid: u64, shown: bool) -> Result<(), i64> {
    let mut msg = Message::new(HEALTH_APP_WINDOW);
    msg.data[0] = pid;
    msg.data[1] = u64::from(shown);
    ipc::call(healthd, &mut msg)?;
    check(&msg)
}

pub fn set_rules(healthd: Handle, modes: [u64; RULE_WORDS]) -> Result<(), i64> {
    let mut msg = Message::new(HEALTH_SET_RULES);
    pack_rules(&modes, &mut msg.data);
    ipc::call(healthd, &mut msg)?;
    check(&msg)
}
