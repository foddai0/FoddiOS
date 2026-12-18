//! remote-check: checks the display server's remote screens (ADR-0063)
//! the way the remote desktop server will use them. It only runs when
//! the file `FoddiOS/remote-check` is on the disk (the boot test puts it
//! there): it asks for three screens of 800 x 600 side by side, waits
//! for their pictures through the ring of changed rectangles, moves the
//! pointer onto the third one, checks that a layout with overlapping
//! screens is refused, and gives the desktop back.

#![no_std]
#![no_main]

use libfoddi::display::remote::Damage;
use libfoddi::display::{
    INPUT_POINTER, REMOTE_BEGIN, REMOTE_COMMIT, REMOTE_END, REMOTE_OUTPUT, pack,
};
use libfoddi::fs::Mount;
use libfoddi::ipc::{self, Handle, Message, rights};
use libfoddi::println;
use libfoddi::syscall::{EINVAL, sleep_ms, uptime_ms};

libfoddi::entry!(main);

const VFS: Handle = 0;
const DISPLAY: Handle = 1;
const FS_BUF: u64 = 0x2000_0000;
const RING_ADDR: u64 = 0x3000_0000;
const SCREEN_ADDR: u64 = 0x1_0000_0000;
const SCREEN_STEP: u64 = 0x1000_0000;
const W: i32 = 800;
const H: i32 = 600;
/// The primary screen in the middle, as a PC with three monitors has it.
const SCREENS: [(i32, bool); 3] = [(800, true), (0, false), (1600, false)];

fn call(label: u64, data: &[u64], cap: Option<Handle>) -> Result<(), i64> {
    let mut msg = Message::new(label);
    msg.data[..data.len()].copy_from_slice(data);
    if let Some(c) = cap {
        msg.cap = c as u64;
    }
    ipc::call(DISPLAY, &mut msg)?;
    match msg.label as i64 {
        0 => Ok(()),
        e => Err(e),
    }
}

/// Makes `size` bytes of memory, maps them at `addr` and hands a copy of
/// the capability to the display server with `label`.
fn share(size: u64, addr: Option<u64>, label: u64, data: &[u64]) -> Result<(), i64> {
    let mem = ipc::mem_create(size)?;
    let result = (|| {
        if let Some(addr) = addr {
            ipc::mem_map(mem, addr)?;
        }
        let dup = ipc::cap_dup(mem, rights::READ | rights::WRITE | rights::GRANT)?;
        let r = call(label, data, Some(dup));
        let _ = ipc::cap_close(dup);
        r
    })();
    let _ = ipc::cap_close(mem);
    result
}

fn ring() -> &'static mut Damage {
    // SAFETY: 4 KiB of shared memory are mapped at RING_ADDR before this
    // is called; `Damage` fits them and is valid for any bit pattern;
    // this single-threaded program is the only consumer.
    unsafe { &mut *(RING_ADDR as *mut Damage) }
}

fn pixels(i: usize) -> &'static [u32] {
    // SAFETY: screen `i`'s memory of W x H pixels is mapped there for the
    // rest of the program; the display server writes it meanwhile, which
    // at worst shows pixels of two frames.
    unsafe {
        core::slice::from_raw_parts(
            (SCREEN_ADDR + i as u64 * SCREEN_STEP) as *const u32,
            (W * H) as usize,
        )
    }
}

/// How many different colours a sample of screen `i` holds (up to 64).
fn colours(i: usize) -> usize {
    let mut seen = [0u32; 64];
    let mut n = 0;
    for p in pixels(i).iter().step_by(97) {
        if n < seen.len() && !seen[..n].contains(p) {
            seen[n] = *p;
            n += 1;
        }
    }
    n
}

fn main() -> i32 {
    let Ok(mut disk) = Mount::connect(VFS, "disk", FS_BUF) else { return 0 };
    let Ok(f) = disk.open("FoddiOS/remote-check") else { return 0 };
    disk.close(f);
    // Let the desktop start, so there is something to show.
    sleep_ms(6000);

    if let Err(e) = share(4096, Some(RING_ADDR), REMOTE_BEGIN, &[]) {
        println!("remote-check: FAILED: no damage ring ({e})");
        return 1;
    }
    for (i, &(x, primary)) in SCREENS.iter().enumerate() {
        let made = share(
            (W * H * 4) as u64,
            Some(SCREEN_ADDR + i as u64 * SCREEN_STEP),
            REMOTE_OUTPUT,
            &[pack(x, 0), pack(W, H), primary as u64],
        );
        if let Err(e) = made {
            println!("remote-check: FAILED: screen {i} refused ({e})");
            return 1;
        }
    }
    if let Err(e) = call(REMOTE_COMMIT, &[], None) {
        println!("remote-check: FAILED: layout refused ({e})");
        return 1;
    }
    println!("remote-check: the desktop is on three remote screens");

    // Every screen is drawn whole at first; rectangles are counted per
    // screen until all three were drawn and the primary shows a picture.
    let mut area = [0u64; 3];
    let end = uptime_ms() + 30_000;
    let mut shown = false;
    while uptime_ms() < end && !shown {
        sleep_ms(200);
        if ring().take_lost() {
            area = [(W * H) as u64; 3];
        }
        while let Some(d) = ring().pop() {
            if d.from().is_some() {
                continue;
            }
            if let Some(a) = area.get_mut(d.output() as usize) {
                *a += d.w as u64 * d.h as u64;
            }
        }
        // Before the user finished the welcome screen only the primary
        // screen has a picture; the others are filled with one colour.
        shown = area.iter().all(|&a| a >= (W * H) as u64) && colours(0) >= 20;
    }
    for (i, a) in area.iter().enumerate() {
        println!("remote-check: screen {i}: {a} pixels changed, {} colours", colours(i));
    }
    if !shown {
        println!("remote-check: FAILED: a screen shows no picture");
        return 1;
    }

    // The pointer moved to the middle of the third screen changes it there.
    sleep_ms(1000);
    while ring().pop().is_some() {}
    let at = (1600 + 400, 300);
    let _ = call(INPUT_POINTER, &[pack(at.0, at.1), 0, 0, 0, uptime_ms()], None);
    sleep_ms(300);
    let mut hit = false;
    while let Some(d) = ring().pop() {
        let (x, y) = (d.x as i32, d.y as i32);
        hit |= d.output() == 2
            && (x..x + d.w as i32 + 1).contains(&400)
            && (y..y + d.h as i32 + 1).contains(&300);
    }
    if !hit {
        println!("remote-check: FAILED: the pointer did not show on the third screen");
        return 1;
    }
    println!("remote-check: pointer shown on the third screen");

    // Two screens on top of each other are refused and change nothing.
    let refused = share(4096, None, REMOTE_BEGIN, &[])
        .and_then(|_| share((W * H * 4) as u64, None, REMOTE_OUTPUT, &[pack(0, 0), pack(W, H), 1]))
        .and_then(|_| {
            share((W * H * 4) as u64, None, REMOTE_OUTPUT, &[pack(100, 0), pack(W, H), 0])
        })
        .and_then(|_| call(REMOTE_COMMIT, &[], None));
    if refused != Err(EINVAL) {
        println!("remote-check: FAILED: overlapping screens gave {refused:?}");
        return 1;
    }
    println!("remote-check: overlapping screens refused");

    let _ = call(REMOTE_END, &[], None);
    println!("remote-check: done");
    0
}
