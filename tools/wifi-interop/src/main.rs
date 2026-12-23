//! Joins an access point run by hostapd with FoddiOS's own Wi-Fi client
//! (`libc/wifi`), over the frames of a Linux monitor interface. Runs in
//! the virtual machine of `run.sh`, where the radios are simulated by
//! `mac80211_hwsim`: nothing goes on the air.
//!
//! Usage: wifi-interop <monitor interface> <own MAC> <password> <expected>
//! where <expected> is `ok`, `rekey` (stay for the group key renewal) or
//! `wrong-password`.

use foddi_wifi::frame::Frame;
use foddi_wifi::ie::{Bss, Security};
use foddi_wifi::soft::SoftCard;
use foddi_wifi::station::{Credentials, State, Station};
use std::ffi::CString;
use std::fs::File;
use std::io::Read;
use std::time::Instant;

const SSID: &[u8] = b"FoddiOS interop";
/// The access point's address on its own network.
const AP_IP: [u8; 4] = [192, 168, 77, 1];
const OWN_IP: [u8; 4] = [192, 168, 77, 2];

unsafe extern "C" {
    fn socket(domain: i32, kind: i32, protocol: i32) -> i32;
    fn bind(fd: i32, addr: *const u8, len: u32) -> i32;
    fn if_nametoindex(name: *const i8) -> u32;
    fn recv(fd: i32, buf: *mut u8, len: usize, flags: i32) -> isize;
    fn send(fd: i32, buf: *const u8, len: usize, flags: i32) -> isize;
}

fn random(out: &mut [u8]) {
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(out)).unwrap();
}

struct Monitor {
    fd: i32,
}

impl Monitor {
    fn open(name: &str) -> Monitor {
        const AF_PACKET: i32 = 17;
        const SOCK_RAW: i32 = 3;
        const SOCK_NONBLOCK: i32 = 0o4000;
        const ETH_P_ALL: u16 = 3;
        let c = CString::new(name).unwrap();
        // SAFETY: plain system calls with valid, live arguments; the
        // address is a sockaddr_ll (20 bytes).
        unsafe {
            let fd = socket(AF_PACKET, SOCK_RAW | SOCK_NONBLOCK, ETH_P_ALL.to_be() as i32);
            let mut addr = [0u8; 20];
            addr[..2].copy_from_slice(&(AF_PACKET as u16).to_ne_bytes());
            addr[2..4].copy_from_slice(&ETH_P_ALL.to_be_bytes());
            addr[4..8].copy_from_slice(&if_nametoindex(c.as_ptr().cast()).to_ne_bytes());
            assert!(fd >= 0 && bind(fd, addr.as_ptr(), 20) == 0, "cannot open {name}");
            Monitor { fd }
        }
    }

    fn receive(&self) -> Option<Vec<u8>> {
        let mut b = [0u8; 4096];
        // SAFETY: the buffer is valid for its length.
        let n = unsafe { recv(self.fd, b.as_mut_ptr(), b.len(), 0) };
        let n = usize::try_from(n).ok()?;
        // The radiotap header says how long it is.
        let head = u16::from_le_bytes([b[2], b[3]]) as usize;
        Some(b[head.min(n)..n].to_vec())
    }

    fn send(&self, f: &[u8]) {
        let mut b = vec![0, 0, 8, 0, 0, 0, 0, 0];
        b.extend_from_slice(f);
        // SAFETY: the buffer is valid for its length.
        let n = unsafe { send(self.fd, b.as_ptr(), b.len(), 0) };
        assert_eq!(n, b.len() as isize, "cannot send");
    }
}

fn arp_request(own: &[u8; 6]) -> Frame {
    let mut e = Frame::from(&[0xff; 6]);
    e.put(own);
    e.put(&[8, 6, 0, 1, 8, 0, 6, 4, 0, 1]);
    e.put(own);
    e.put(&OWN_IP);
    e.put(&[0; 6]);
    e.put(&AP_IP);
    e
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let [_, interface, mac, password, expected] = &a[..] else { panic!("see the source") };
    let mut own = [0u8; 6];
    for (o, p) in own.iter_mut().zip(mac.split(':')) {
        *o = u8::from_str_radix(p, 16).unwrap();
    }
    let air = Monitor::open(interface);
    let start = Instant::now();
    let now = || start.elapsed().as_millis() as u64 + 1000;
    let mut station = Station::new(own);
    let mut card = SoftCard::new(own, random);
    let bss = loop {
        assert!(now() < 10_000, "no beacon");
        let Some(f) = air.receive() else { continue };
        if let Some(b) = Bss::parse(&f, 1, -40)
            && *b.ssid == *SSID
        {
            break b;
        }
    };
    println!("network: {:?}, h2e {}", bss.security, bss.h2e());
    let password = if bss.security == Security::Open { "" } else { password };
    card.tune(&bss.bssid);
    let cred = Credentials { password: password.as_bytes(), wpa3_only: false };
    station.join(&bss, &cred, now(), &mut card);
    let began = now();
    let mut next_arp = 0;
    let mut answers = 0;
    let result = loop {
        while let Some(f) = card.next_frame() {
            air.send(&f);
        }
        if let Some(f) = air.receive()
            && f.len() >= 24
            && f[10..16] == bss.bssid
            && f[0] != 0x80
        {
            card.receive(&f, &mut station, now(), &mut |e| {
                answers +=
                    u32::from(e[12..14] == [8, 6] && e[20..22] == [0, 2] && e[28..32] == AP_IP);
            });
        }
        station.tick(now(), &mut card);
        if let State::Failed(why) = station.state() {
            break Err(why);
        }
        if station.state() == State::Connected && now() >= next_arp {
            card.send_ethernet(&arp_request(&own));
            next_arp = now() + 200;
        }
        let enough = if expected == "rekey" { card.installed[1] >= 3 } else { answers >= 1 };
        if enough && answers >= 1 {
            // Data must flow after the last key change too.
            if expected != "rekey" || answers > 10 {
                break Ok(());
            }
        }
        if now() - began > 20_000 {
            println!("installed {:?}, answers {answers}, {:?}", card.installed, station.state());
            println!("RESULT failed: time is up");
            std::process::exit(1);
        }
    };
    println!(
        "{result:?}: sign-in {:?}, protected management {}, keys installed {:?}, ARP answers {answers}, code {}",
        station.sign_in(),
        station.has_protected_management(),
        card.installed,
        station.code
    );
    station.leave(&mut card);
    while let Some(f) = card.next_frame() {
        air.send(&f);
    }
    let good = match result {
        Ok(()) => expected != "wrong-password",
        Err(foddi_wifi::station::Failure::WrongPassword) => expected == "wrong-password",
        Err(_) => false,
    };
    println!("RESULT {}", if good { "passed" } else { "failed" });
    std::process::exit(i32::from(!good));
}
