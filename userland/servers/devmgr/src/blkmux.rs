//! The disk multiplexer: when a computer has several disk controllers
//! (say SATA disks and an NVMe SSD), each gets its own driver, and a copy
//! of devmgr in this mode serves the block endpoint, showing their disks
//! as one list (in the order of the drivers). It speaks the BLK protocol
//! of `libfoddi::fs` on both sides: a client's buffer is passed on to
//! every driver, and each request goes to the driver of the client's
//! selected disk, under a badge that stands for that client.
//!
//! In the hardware test session (`readonlydisks`, ADR-0049) it also stands
//! in front of a single driver and refuses every write and TRIM with
//! `EROFS`, so nothing on the computer's disks can change.
//!
//! Capabilities: 0 = the block endpoint (RECV), 1.. = the drivers'
//! endpoints (SEND and GRANT, without badge). Start argument 1 = the
//! number of drivers, 2 = read only when not zero.

use libfoddi::fs::{self, BUF_SIZE, DiskInfo, MAX_CLIENTS};
use libfoddi::ipc::{self, Handle, Message, NO_CAP, rights};
use libfoddi::println;
use libfoddi::syscall::{EINVAL, ENODEV, EROFS};

const ENDPOINT: Handle = 0;
const MAX_DRIVERS: usize = 4;
const MAX_DISKS: usize = 16;
/// Where the multiplexer's own buffer (for its BLK_INFO calls) is mapped.
const OWN_BUF: u64 = 0x1000_0000;
/// Badge of the multiplexer's own capabilities; clients get slot + 2.
const OWN_BADGE: u64 = 1;

struct Client {
    badge: u64,
    /// Its capability on each driver.
    caps: [Option<Handle>; MAX_DRIVERS],
    /// The selected disk (index into the global list), and the disk each
    /// driver has selected for it.
    disk: usize,
    driver_disk: [usize; MAX_DRIVERS],
}

pub fn serve(drivers: usize, readonly: bool) -> i32 {
    let drivers = drivers.min(MAX_DRIVERS);
    // The disks: (driver, its index there) and each driver's own cap.
    let mut disks = [(0usize, 0usize); MAX_DISKS];
    let mut count = 0;
    let mut own = [None; MAX_DRIVERS];
    if let Ok(mem) = ipc::mem_create(BUF_SIZE as u64) {
        let _ = ipc::mem_map(mem, OWN_BUF);
        for (d, own_cap) in own.iter_mut().enumerate().take(drivers) {
            let Ok(cap) = ipc::cap_mint(1 + d as Handle, rights::SEND, OWN_BADGE) else { continue };
            *own_cap = Some(cap);
            let mut msg = Message::new(fs::BLK_ATTACH);
            msg.cap = mem as u64;
            let attached = ipc::call(cap, &mut msg).and_then(|_| fs::check(&msg));
            let n = match attached.and_then(|_| fs::disk_info(cap)) {
                Ok(info) => info.disks,
                Err(_) => 0,
            };
            for i in 0..n {
                if count < MAX_DISKS {
                    disks[count] = (d, i);
                    count += 1;
                }
            }
        }
    }
    println!(
        "devmgr: {count} disk(s) on {drivers} disk controllers{}",
        if readonly { ", read only" } else { "" }
    );
    let mut clients: [Option<Client>; MAX_CLIENTS] = [const { None }; MAX_CLIENTS];

    let mut msg = Message::new(0);
    let Ok((mut token, mut badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
    loop {
        let mut reply = Message::new(0);
        let result: Result<(), i64> = (|| {
            if count == 0 {
                return Err(ENODEV);
            }
            let slot = clients.iter().position(|c| c.as_ref().is_some_and(|c| c.badge == badge));
            match msg.label {
                fs::BLK_WRITE | fs::BLK_TRIM if readonly => Err(EROFS),
                fs::BLK_ATTACH if msg.cap != NO_CAP => {
                    if slot.is_some() {
                        return Err(EINVAL);
                    }
                    let free = clients.iter().position(|c| c.is_none()).ok_or(EINVAL)?;
                    let mut client = Client {
                        badge,
                        caps: [None; MAX_DRIVERS],
                        disk: 0,
                        driver_disk: [0; MAX_DRIVERS],
                    };
                    for d in 0..drivers {
                        let cap = ipc::cap_mint(1 + d as Handle, rights::SEND, free as u64 + 2)?;
                        // Sending copies the buffer's capability.
                        let mut m = Message::new(fs::BLK_ATTACH);
                        m.cap = msg.cap;
                        // A driver without disks refuses; it is never used.
                        let _ = ipc::call(cap, &mut m);
                        client.caps[d] = Some(cap);
                    }
                    clients[free] = Some(client);
                    Ok(())
                }
                fs::BLK_SELECT => {
                    let c = slot.and_then(|s| clients[s].as_mut()).ok_or(EINVAL)?;
                    let index = msg.data[0] as usize;
                    if index >= count {
                        return Err(ENODEV);
                    }
                    c.disk = index;
                    Ok(())
                }
                fs::BLK_INFO
                | fs::BLK_READ
                | fs::BLK_WRITE
                | fs::BLK_HEALTH
                | fs::BLK_IDENTIFY
                | fs::BLK_TRIM
                | fs::BLK_FLUSH
                | fs::BLK_STATS => {
                    // Clients that did not attach (BLK_INFO only) see the
                    // first disk through the multiplexer's own capability.
                    let cap = match slot.and_then(|s| clients[s].as_mut()) {
                        Some(c) => {
                            let (d, i) = disks[c.disk];
                            let cap = c.caps[d].ok_or(EINVAL)?;
                            if c.driver_disk[d] != i {
                                fs::disk_select(cap, i)?;
                                c.driver_disk[d] = i;
                            }
                            cap
                        }
                        None if msg.label == fs::BLK_INFO => {
                            let (d, i) = disks[0];
                            let cap = own[d].ok_or(EINVAL)?;
                            fs::disk_select(cap, i)?;
                            cap
                        }
                        None => return Err(EINVAL),
                    };
                    let label = msg.label;
                    let mut m = msg;
                    m.cap = NO_CAP;
                    ipc::call(cap, &mut m)?;
                    fs::check(&m)?;
                    reply = m;
                    if label == fs::BLK_INFO {
                        // The driver counts its own disks; report them all.
                        let mut info = DiskInfo::decode(&m);
                        info.disks = count;
                        info.encode(&mut reply);
                    }
                    Ok(())
                }
                _ => Err(EINVAL),
            }
        })();
        if let Err(e) = result {
            reply = Message::new(e as u64);
        }
        let _ = ipc::reply(token, &reply);
        match ipc::recv_badged(ENDPOINT, &mut msg) {
            Ok((t, b)) => (token, badge) = (t, b),
            Err(_) => return 1,
        }
    }
}
