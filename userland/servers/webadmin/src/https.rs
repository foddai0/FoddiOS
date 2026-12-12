//! HTTPS for the panel (ADR-0027): a P-256 key made at the first start
//! and a self-signed certificate for the server's address, kept in
//! `FoddiOS/tls` (magic, address, key, certificate). The certificate is
//! made again, with the same key, when the address changes.

use foddi_tls::cert::{self, Params};
use foddi_tls::server::Identity;
use libfoddi::fs::Mount;
use libfoddi::net::Ipv4;
use libfoddi::println;
use libfoddi::syscall;

pub const TLS_FILE: &str = "FoddiOS/tls";
const MAGIC: &[u8; 6] = b"FOTLS1";
const MAX_CERT: usize = 1024;
/// Certificates are valid for 10 years.
const DAYS: u64 = 3650;

pub struct Https {
    cert: [u8; MAX_CERT],
    cert_len: usize,
    key: [u8; 32],
}

impl Https {
    /// Loads the key and certificate, or makes them; `None` if no
    /// certificate can be made.
    pub fn load_or_make(disk: Option<&mut Mount>, address: Ipv4) -> Option<Https> {
        let mut h = Https { cert: [0; MAX_CERT], cert_len: 0, key: [0; 32] };
        let mut file = [0u8; 6 + 4 + 32 + 2 + MAX_CERT];
        let mut stored_ip = None;
        let mut disk = disk;
        if let Some(m) = disk.as_deref_mut()
            && let Ok(f) = m.open(TLS_FILE)
        {
            let n = m.read(&f, 0, &mut file).unwrap_or(0);
            m.close(f);
            if n >= 44 && &file[..6] == MAGIC {
                h.key.copy_from_slice(&file[10..42]);
                let len = u16::from_le_bytes([file[42], file[43]]) as usize;
                if foddi_crypto::p256::valid_secret(&h.key) && len <= MAX_CERT && 44 + len <= n {
                    h.cert[..len].copy_from_slice(&file[44..44 + len]);
                    h.cert_len = len;
                    stored_ip = Some([file[6], file[7], file[8], file[9]]);
                } else {
                    h.key = [0; 32];
                }
            }
        }
        if stored_ip == Some(address.octets()) && h.cert_len > 0 {
            return Some(h);
        }
        if !foddi_crypto::p256::valid_secret(&h.key) {
            loop {
                syscall::random(&mut h.key);
                if foddi_crypto::p256::valid_secret(&h.key) {
                    break;
                }
            }
        }
        let mut serial = [0u8; 16];
        syscall::random(&mut serial);
        // A day back, for clocks a little behind.
        let now = syscall::time_now_ms() / 1000;
        let params = Params {
            name: "FoddiOS server",
            ips: &[address.octets()],
            dns: &["foddios.local"],
            not_before: now.saturating_sub(86_400),
            days: DAYS,
            serial,
        };
        h.cert_len = cert::self_signed(&h.key, &params, &mut h.cert)?;
        println!("webadmin: new certificate for {address}");
        if let Some(m) = disk {
            file[..6].copy_from_slice(MAGIC);
            file[6..10].copy_from_slice(&address.octets());
            file[10..42].copy_from_slice(&h.key);
            file[42..44].copy_from_slice(&(h.cert_len as u16).to_le_bytes());
            file[44..44 + h.cert_len].copy_from_slice(&h.cert[..h.cert_len]);
            let _ = m.create("FoddiOS", true).map(|f| m.close(f));
            if m.save(TLS_FILE, &file[..44 + h.cert_len]).is_err() {
                println!("webadmin: cannot write {TLS_FILE}");
            }
            foddi_crypto::wipe(&mut file);
        }
        Some(h)
    }

    pub fn identity(&self) -> Identity<'_> {
        Identity { cert: &self.cert[..self.cert_len], key: self.key }
    }

    /// The certificate's SHA-256 fingerprint as browsers show it
    /// (colon-separated hex pairs).
    pub fn fingerprint(&self, out: &mut [u8; 95]) {
        let f = cert::fingerprint(&self.cert[..self.cert_len]);
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        for (i, b) in f.iter().enumerate() {
            out[3 * i] = HEX[(b >> 4) as usize];
            out[3 * i + 1] = HEX[(b & 15) as usize];
            if i < 31 {
                out[3 * i + 2] = b':';
            }
        }
    }
}
