//! IPC test server. Handle 0: an endpoint with RECV rights.
//!
//! Labels: 1 = echo (data[0] + 1), 2 = shared memory check, 3 = signal the
//! notification sent with the message, 99 = stop.

#![no_std]
#![no_main]

use libfoddi::ipc::{self, Message, NO_CAP};
use libfoddi::println;

libfoddi::entry!(main);

const ENDPOINT: ipc::Handle = 0;
const SHARED_AT: u64 = 0x6000_0000;

fn main() -> i32 {
    let mut msg = Message::new(0);
    loop {
        let token = match ipc::recv(ENDPOINT, &mut msg) {
            Ok(t) => t,
            Err(e) => {
                println!("ipc-server: recv failed {e}");
                return 1;
            }
        };
        let mut answer = Message::new(0);
        match msg.label {
            1 => answer.data[0] = msg.data[0] + 1,
            2 => {
                if msg.cap == NO_CAP || ipc::mem_map(msg.cap as ipc::Handle, SHARED_AT).is_err() {
                    answer.label = 1;
                } else {
                    // SAFETY: the memory object is mapped at SHARED_AT (4 KiB).
                    let page =
                        unsafe { core::slice::from_raw_parts_mut(SHARED_AT as *mut u8, 4096) };
                    let ok = &page[..14] == b"hello, server!";
                    page[100..114].copy_from_slice(b"hello, client!");
                    answer.label = if ok { 0 } else { 2 };
                }
            }
            3 => {
                answer.label = match msg.cap {
                    NO_CAP => 1,
                    n => ipc::notify_signal(n as ipc::Handle, 0b101).map_or(2, |_| 0),
                };
            }
            99 => {
                let _ = ipc::reply(token, &answer);
                println!("ipc-server: stopping");
                return 0;
            }
            other => answer.label = other | (1 << 63),
        }
        if ipc::reply(token, &answer).is_err() {
            println!("ipc-server: reply failed");
            return 1;
        }
    }
}
