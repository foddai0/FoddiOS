//! The Wi-Fi test (`wifitest` boot image, ADR-0097): joins the networks of
//! the stand-in card (`wifi-sim`) through `wifid`, as Settings does, and
//! opens a page over each. The frames are encrypted for real and the page
//! comes from the test machine through the wired card.
//!
//! Capabilities: 0 = wifid, 1 = netd, 2 = the stand-in card with the test
//! badge. It prints neither names nor passwords: the Makefile checks that
//! the log has none.

#![no_std]
#![no_main]

use foddi_wifi::ie::Security;
use foddi_wifi::station::Failure;
use libfoddi::ipc::{self, Handle, Message};
use libfoddi::net::{Ipv4, Net};
use libfoddi::println;
use libfoddi::syscall::{sleep_ms, uptime_ms};
use libfoddi::wifi::*;

libfoddi::entry!(main);

const WIFID: Handle = 0;
const NETD: Handle = 1;
const CARD: Handle = 2;
const HOST: Ipv4 = Ipv4::new(10, 0, 2, 2);

const WPA2: usize = 0;
const WPA3: usize = 1;
const OPEN: usize = 2;

type Outcome = Result<(), &'static str>;

struct Test {
    wifi: Wifi,
    net: Net,
}

fn card(label: u64, data: [u64; 2]) -> Message {
    let mut m = Message::new(label);
    m.data[..2].copy_from_slice(&data);
    let _ = ipc::call(CARD, &mut m);
    m
}

impl Test {
    /// Waits up to `ms` for the status to be as wanted.
    fn wait(&mut self, ms: u64, wanted: impl Fn(&Status) -> bool) -> bool {
        let start = uptime_ms();
        while uptime_ms() - start < ms {
            if self.wifi.status().is_ok_and(|s| wanted(&s)) {
                return true;
            }
            sleep_ms(50);
        }
        false
    }

    fn connected_to(&mut self, i: usize, ms: u64) -> bool {
        self.wait(ms, |s| s.state == State::Connected && s.network.ssid() == TEST_NETWORKS[i])
    }

    /// Opens the test page, waiting for an address first.
    fn page(&mut self, wifi: bool) -> Outcome {
        let start = uptime_ms();
        loop {
            let s = self.net.status().map_err(|_| "netd does not answer")?;
            if s.wifi == wifi && s.link_up && s.ipv4.is_some() {
                break;
            }
            if uptime_ms() - start > 20_000 {
                return Err("no address");
            }
            sleep_ms(50);
        }
        let sock = self.net.tcp_connect(HOST, 8080).map_err(|_| "no connection")?;
        let sent = self.net.tcp_send(sock, b"GET / HTTP/1.0\r\nHost: foddios.test\r\n\r\n");
        let mut page = [0; 64];
        let got = self.net.tcp_recv(sock, &mut page);
        self.net.tcp_close(sock);
        sent.map_err(|_| "cannot send")?;
        let n = got.map_err(|_| "no answer")?;
        if page[..n].starts_with(b"HTTP/1.") { Ok(()) } else { Err("not a page") }
    }

    fn run(&mut self) -> Outcome {
        let m = card(TEST_PASSWORD, [0; 2]);
        let mut password = [0u8; 24];
        for (b, w) in password.chunks_exact_mut(8).zip(m.data) {
            b.copy_from_slice(&w.to_le_bytes());
        }
        if !password.starts_with(TEST_PASSWORD_START) {
            return Err("no stand-in card");
        }

        // The list.
        if !self.wait(10_000, |s| s.card == CardState::Ready && !s.scanning) {
            return Err("the card is not ready");
        }
        self.wifi.scan().map_err(|_| "cannot scan")?;
        let mut list = [Network::default(); 8];
        let start = uptime_ms();
        while self.wifi.networks(&mut list) != Ok(3) {
            if uptime_ms() - start > 5_000 {
                return Err("the networks are not listed");
            }
            sleep_ms(50);
        }
        let expected = [Security::Wpa2, Security::Wpa3, Security::Open];
        for (i, n) in list[..3].iter().enumerate() {
            let same = n.ssid() == TEST_NETWORKS[i] && n.security == expected[i] as u8;
            if !same || n.saved || n.connected {
                return Err("a network is listed wrong");
            }
        }
        println!("wifi-check: 3 networks listed, the strongest first");

        // Not one that exists, not without the password, not with a wrong one.
        self.wifi.join(b"Sim-Net Nowhere", b"", false).map_err(|_| "cannot ask to join")?;
        if !self.wait(5_000, |s| s.state == State::Failed && s.failure == FAILURE_NOT_FOUND) {
            return Err("a network that is not there was not refused");
        }
        let wrong = Failure::WrongPassword as u8;
        for (i, p) in [(WPA2, &b""[..]), (WPA2, b"not this one"), (WPA3, b"not this one")] {
            self.wifi.join(TEST_NETWORKS[i], p, true).map_err(|_| "cannot ask to join")?;
            if !self.wait(15_000, |s| s.state == State::Failed && s.failure == wrong) {
                return Err("a wrong password was not noticed");
            }
        }
        if self.wifi.saved(&mut list) != Ok(0) {
            return Err("a wrong password was saved");
        }
        println!("wifi-check: wrong passwords refused, WPA2 and WPA3");

        // One after the other, with a page over each.
        let names = ["WPA2", "WPA3", "open"];
        for i in [OPEN, WPA2, WPA3] {
            let p: &[u8] = if i == OPEN { b"" } else { &password };
            self.wifi.join(TEST_NETWORKS[i], p, i != OPEN).map_err(|_| "cannot ask to join")?;
            if !self.connected_to(i, 15_000) {
                return Err("cannot join");
            }
            self.page(true)?;
            println!("wifi-check: joined with {}, page opened", names[i]);
        }
        if self.wifi.saved(&mut list) != Ok(2) || list[0].ssid() != TEST_NETWORKS[WPA3] {
            return Err("the saved networks are wrong");
        }

        // The access point ends the connection: back by itself.
        let joined = || card(TEST_JOINED, [WPA3 as u64, 0]).data[0];
        let before = joined();
        card(TEST_KICK, [WPA3 as u64, 0]);
        let back = |s: &Status| s.state == State::Connected && joined() > before;
        if !self.wait(10_000, back) {
            return Err("not back after a disconnection");
        }
        self.page(true)?;
        println!("wifi-check: back by itself after a disconnection");

        // It is gone for good: the other saved network.
        card(TEST_KICK, [WPA3 as u64, 0]);
        card(TEST_POWER, [WPA3 as u64, 0]);
        if !self.connected_to(WPA2, 120_000) {
            return Err("the other saved network was not joined");
        }
        self.page(true)?;
        println!("wifi-check: moved to the other saved network");

        // The cable wins while it is in.
        card(TEST_CABLE, [1, 0]);
        self.page(false)?;
        // The user allows the home network map (on the test's disk). What
        // it finds on the cable is not there any more on Wi-Fi.
        let start = uptime_ms();
        while !self.net.devices().is_ok_and(|(n, on, _)| on && n > 0) {
            if uptime_ms() - start > 20_000 {
                return Err("the home network map found nobody on the cable");
            }
            sleep_ms(100);
        }
        card(TEST_CABLE, [0, 0]);
        self.page(true)?;
        if !self.net.devices().is_ok_and(|(n, on, _)| on && n == 0) {
            return Err("the home network map lists devices on Wi-Fi");
        }
        println!("wifi-check: cable in and out, a page over each");

        // Left, forgotten, off and on.
        self.wifi.leave().map_err(|_| "cannot leave")?;
        if self.wait(8_000, |s| s.state != State::Idle) {
            return Err("it did not stay away after leaving");
        }
        self.wifi.set_on(false).map_err(|_| "cannot turn off")?;
        if !self.wait(1_000, |s| s.state == State::Off) || self.wifi.networks(&mut list) != Ok(0) {
            return Err("it is not off");
        }
        self.wifi.set_on(true).map_err(|_| "cannot turn on")?;
        if !self.connected_to(WPA2, 15_000) {
            return Err("not joined after turning it on");
        }
        self.wifi.forget(TEST_NETWORKS[WPA2]).map_err(|_| "cannot forget")?;
        if self.wait(1_000, |s| s.state == State::Connected) || self.wifi.saved(&mut list) != Ok(1)
        {
            return Err("a forgotten network is still used");
        }
        // All on again, for a look at Settings.
        card(TEST_POWER, [WPA3 as u64, 1]);
        println!("wifi-check: leave, off, on and forget ok");
        Ok(())
    }
}

fn main() -> i32 {
    let (wifi, net) = match (Wifi::connect(WIFID, 0x1000_0000), Net::connect(NETD, 0x1100_0000)) {
        (Ok(w), Ok(n)) => (w, n),
        _ => {
            println!("wifi-check: FAILED: cannot reach wifid or netd");
            return 1;
        }
    };
    match (Test { wifi, net }).run() {
        Ok(()) => println!("wifi-check: done"),
        Err(e) => println!("wifi-check: FAILED: {e}"),
    }
    0
}
