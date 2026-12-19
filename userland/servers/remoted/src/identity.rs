//! The server's key and certificate. They are made at the first start and
//! kept in `FoddiOS/remote-tls` (magic, key, certificate), so the
//! fingerprint clients remember stays the same. The private key is stored
//! unencrypted, like the web panel's. The certificate names no
//! address: clients trust it by its fingerprint, not by a name.

use foddi_tls::cert::{self, Params};
use foddi_tls::server::Identity;
use libfoddi::fs::Mount;
use libfoddi::println;
use libfoddi::syscall;

const FILE: &str = "FoddiOS/remote-tls";
const MAGIC: &[u8; 6] = b"FOFRD1";
const MAX_CERT: usize = 1024;
const HEAD: usize = 6 + 32 + 2;
/// The certificate's validity; clients do not go by it.
const DAYS: u64 = 3650;

pub struct Keys {
    cert: [u8; MAX_CERT],
    cert_len: usize,
    key: [u8; 32],
}

impl Keys {
    /// Loads the key and certificate, or makes and saves them; `None` if
    /// no certificate can be made.
    pub fn load_or_make(disk: &mut Mount) -> Option<Keys> {
        let mut k = Keys { cert: [0; MAX_CERT], cert_len: 0, key: [0; 32] };
        let mut file = [0u8; HEAD + MAX_CERT];
        if let Ok(f) = disk.open(FILE) {
            let n = disk.read(&f, 0, &mut file).unwrap_or(0);
            disk.close(f);
            if n > HEAD && &file[..6] == MAGIC {
                k.key.copy_from_slice(&file[6..38]);
                let len = u16::from_le_bytes([file[38], file[39]]) as usize;
                if foddi_crypto::p256::valid_secret(&k.key)
                    && (1..=MAX_CERT).contains(&len)
                    && HEAD + len <= n
                {
                    k.cert[..len].copy_from_slice(&file[HEAD..HEAD + len]);
                    k.cert_len = len;
                    foddi_crypto::wipe(&mut file);
                    return Some(k);
                }
            }
        }
        loop {
            syscall::random(&mut k.key);
            if foddi_crypto::p256::valid_secret(&k.key) {
                break;
            }
        }
        let mut serial = [0u8; 16];
        syscall::random(&mut serial);
        let params = Params {
            name: "FoddiOS Remote Desktop",
            ips: &[],
            dns: &["foddios.local"],
            // A day back, for clocks a little behind.
            not_before: (syscall::time_now_ms() / 1000).saturating_sub(86_400),
            days: DAYS,
            serial,
        };
        k.cert_len = cert::self_signed(&k.key, &params, &mut k.cert)?;
        file[..6].copy_from_slice(MAGIC);
        file[6..38].copy_from_slice(&k.key);
        file[38..40].copy_from_slice(&(k.cert_len as u16).to_le_bytes());
        file[HEAD..HEAD + k.cert_len].copy_from_slice(&k.cert[..k.cert_len]);
        let saved = disk.save(FILE, &file[..HEAD + k.cert_len]).is_ok();
        foddi_crypto::wipe(&mut file);
        println!("remoted: new key and certificate (saved: {saved})");
        Some(k)
    }

    pub fn identity(&self) -> Identity<'_> {
        Identity { cert: &self.cert[..self.cert_len], key: self.key }
    }

    /// The certificate's SHA-256 fingerprint in hex, as clients show it.
    pub fn fingerprint(&self) -> [u8; 64] {
        let mut hex = [0u8; 64];
        for (i, b) in cert::fingerprint(&self.cert[..self.cert_len]).iter().enumerate() {
            hex[i * 2] = b"0123456789abcdef"[(b >> 4) as usize];
            hex[i * 2 + 1] = b"0123456789abcdef"[(b & 15) as usize];
        }
        hex
    }
}
