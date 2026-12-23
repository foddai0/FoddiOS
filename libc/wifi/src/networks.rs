//! The networks around, the networks the user saved, and which of them to
//! join. No I/O: the Wi-Fi service feeds it.

use crate::Buf;
use crate::ie::{Bss, Security};
use foddi_crypto::wipe;

/// Access points remembered at once; the weakest gives way to a stronger.
pub const MAX_SEEN: usize = 48;
/// An access point not heard for this long is gone.
pub const FORGET_MS: u64 = 60_000;
/// Saved networks (the secret store takes 8 KiB in one entry).
pub const MAX_SAVED: usize = 32;
/// The longest password: 63 characters, or a key of 64 hex digits.
pub const MAX_PASSWORD: usize = 64;

pub type Ssid = Buf<32>;

/// The access points heard lately.
pub struct Seen {
    list: [Option<(Bss, u64)>; MAX_SEEN],
}

/// One line of the list the user sees: a network, however many access
/// points it has, with the signal of the strongest.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry {
    pub ssid: [u8; 32],
    pub ssid_len: u8,
    pub signal: i8,
    pub channel: u8,
    pub security: Security,
}

impl Entry {
    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..self.ssid_len as usize]
    }
}

impl Default for Seen {
    fn default() -> Self {
        Seen::new()
    }
}

impl Seen {
    pub const fn new() -> Seen {
        Seen { list: [const { None }; MAX_SEEN] }
    }

    pub fn clear(&mut self) {
        self.list = [const { None }; MAX_SEEN];
    }

    /// Notes a beacon or a probe response.
    pub fn put(&mut self, bss: Bss, now: u64) {
        let same = self.list.iter().position(|s| {
            s.as_ref().is_some_and(|(b, _)| b.bssid == bss.bssid && *b.ssid == *bss.ssid)
        });
        let slot = same.or_else(|| self.list.iter().position(|s| s.is_none())).or_else(|| {
            let weakest = (0..MAX_SEEN).min_by_key(|&i| self.signal(i))?;
            (self.signal(weakest) < bss.signal).then_some(weakest)
        });
        if let Some(i) = slot {
            self.list[i] = Some((bss, now));
        }
    }

    fn signal(&self, i: usize) -> i8 {
        self.list[i].as_ref().map_or(i8::MIN, |(b, _)| b.signal)
    }

    /// Drops what was not heard for a while.
    pub fn expire(&mut self, now: u64) {
        for s in &mut self.list {
            if s.as_ref().is_some_and(|(_, at)| now.saturating_sub(*at) > FORGET_MS) {
                *s = None;
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Bss> {
        self.list.iter().flatten().map(|(b, _)| b)
    }

    /// The strongest access point of the network `ssid` that `wanted`
    /// accepts.
    pub fn strongest(&self, ssid: &[u8], wanted: impl Fn(&Bss) -> bool) -> Option<&Bss> {
        self.iter().filter(|b| *b.ssid == *ssid && wanted(b)).max_by_key(|b| b.signal)
    }

    /// The networks for the user, the strongest first. Access points with
    /// one name but another protection are another line: they may not
    /// belong to the same people.
    pub fn entries(&self, out: &mut [Option<Entry>]) -> usize {
        out.fill(None);
        let mut n = 0;
        for b in self.iter() {
            let known = out[..n]
                .iter_mut()
                .flatten()
                .find(|e| e.ssid() == &*b.ssid && e.security == b.security);
            if let Some(e) = known {
                if b.signal > e.signal {
                    e.signal = b.signal;
                    e.channel = b.channel;
                }
                continue;
            }
            let mut e = Entry {
                ssid: [0; 32],
                ssid_len: b.ssid.len() as u8,
                signal: b.signal,
                channel: b.channel,
                security: b.security,
            };
            e.ssid[..b.ssid.len()].copy_from_slice(&b.ssid);
            if n < out.len() {
                out[n] = Some(e);
                n += 1;
            } else if let Some(w) =
                out.iter_mut().flatten().min_by_key(|e| e.signal).filter(|w| w.signal < e.signal)
            {
                *w = e;
            }
        }
        // By signal, then by name, so that equal ones do not change places.
        out[..n].sort_unstable_by(|a, b| {
            let key = |e: &Option<Entry>| e.map(|e| (-(e.signal as i16), e.ssid, e.security as u8));
            key(a).cmp(&key(b))
        });
        n
    }
}

/// A network the user joined and wants to join again.
#[derive(Clone)]
pub struct Known {
    pub ssid: Ssid,
    /// Empty: an open network.
    pub password: Buf<MAX_PASSWORD>,
    /// Join it by itself when it is near.
    pub auto: bool,
    /// Never with less than WPA3.
    pub wpa3_only: bool,
}

impl Drop for Known {
    fn drop(&mut self) {
        wipe(&mut self.password);
    }
}

impl Known {
    /// Whether the password can be used on this access point. An open
    /// access point with the name of a protected network is not it.
    pub fn fits(&self, b: &Bss) -> bool {
        b.security.supported()
            && b.security.needs_password() != self.password.is_empty()
            && (!self.wpa3_only || matches!(b.security, Security::Wpa3 | Security::Wpa2Wpa3))
    }
}

/// The saved networks, the one used last first.
pub struct Saved {
    list: [Option<Known>; MAX_SAVED],
}

const VERSION: u8 = 1;
/// The most room [`Saved::encode`] needs.
pub const SAVED_BYTES: usize = 1 + MAX_SAVED * (3 + 32 + MAX_PASSWORD);

impl Default for Saved {
    fn default() -> Self {
        Saved::new()
    }
}

impl Saved {
    pub const fn new() -> Saved {
        Saved { list: [const { None }; MAX_SAVED] }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Known> {
        self.list.iter().flatten()
    }

    pub fn find(&self, ssid: &[u8]) -> Option<&Known> {
        self.iter().find(|k| *k.ssid == *ssid)
    }

    /// Saves a network, or moves it to the front with its new password.
    /// When the list is full, the one not used for longest goes.
    pub fn put(&mut self, k: Known) {
        self.remove(&k.ssid);
        self.list.rotate_right(1);
        self.list[0] = Some(k);
    }

    pub fn remove(&mut self, ssid: &[u8]) -> bool {
        let at = self.list.iter().position(|k| k.as_ref().is_some_and(|k| *k.ssid == *ssid));
        let Some(i) = at else { return false };
        self.list[i] = None;
        self.list[i..].rotate_left(1);
        true
    }

    /// The saved network to join now: the strongest one near that may be
    /// joined by itself and that `allowed` lets through.
    pub fn choose<'a>(
        &'a self,
        seen: &'a Seen,
        allowed: impl Fn(&Known) -> bool,
    ) -> Option<(&'a Known, &'a Bss)> {
        self.iter()
            .filter(|k| k.auto && allowed(k))
            .filter_map(|k| Some((k, seen.strongest(&k.ssid, |b| k.fits(b))?)))
            .max_by_key(|(_, b)| b.signal)
    }

    /// As bytes, for the encrypted store. Returns the length.
    pub fn encode(&self, out: &mut [u8; SAVED_BYTES]) -> usize {
        out[0] = VERSION;
        let mut n = 1;
        for k in self.iter() {
            let flags = u8::from(k.auto) | u8::from(k.wpa3_only) << 1;
            for part in
                [&[flags, k.ssid.len() as u8, k.password.len() as u8], &*k.ssid, &*k.password]
            {
                out[n..n + part.len()].copy_from_slice(part);
                n += part.len();
            }
        }
        n
    }

    /// Reads what [`Saved::encode`] wrote; `None` when it is damaged.
    pub fn decode(b: &[u8]) -> Option<Saved> {
        let mut s = Saved::new();
        let (&version, mut rest) = b.split_first()?;
        if version != VERSION {
            return None;
        }
        let mut n = 0;
        while let Some((&[flags, name, password], r)) = rest.split_first_chunk::<3>() {
            let (name, r) = r.split_at_checked(name as usize)?;
            let (password, r) = r.split_at_checked(password as usize)?;
            if name.is_empty() || name.len() > 32 || password.len() > MAX_PASSWORD {
                return None;
            }
            *s.list.get_mut(n)? = Some(Known {
                ssid: Buf::from(name),
                password: Buf::from(password),
                auto: flags & 1 != 0,
                wpa3_only: flags & 2 != 0,
            });
            n += 1;
            rest = r;
        }
        rest.is_empty().then_some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::password;

    fn bss(name: &[u8], id: u8, signal: i8, security: Security) -> Bss {
        Bss {
            bssid: [2, 0, 0, 0, 0, id],
            ssid: Buf::from(name),
            channel: id,
            signal,
            beacon_interval: 100,
            capabilities: 1,
            rates: Buf::new(),
            security,
            rsn: None,
            rsn_element: Buf::new(),
            rsnx_element: Buf::new(),
        }
    }

    fn known(name: &[u8], password: &[u8]) -> Known {
        Known { ssid: Buf::from(name), password: Buf::from(password), auto: true, wpa3_only: false }
    }

    #[test]
    fn one_line_for_each_network() {
        let mut s = Seen::new();
        s.put(bss(b"home", 1, -70, Security::Wpa2), 0);
        s.put(bss(b"home", 2, -40, Security::Wpa2), 0);
        s.put(bss(b"home", 3, -30, Security::Open), 0);
        s.put(bss(b"cafe", 4, -60, Security::Open), 50_000);
        let mut out = [None; 8];
        assert_eq!(s.entries(&mut out), 3);
        let e: [Entry; 3] = core::array::from_fn(|i| out[i].unwrap());
        assert_eq!((e[0].ssid(), e[0].security), (&b"home"[..], Security::Open));
        assert_eq!((e[1].signal, e[1].channel), (-40, 2));
        assert_eq!(e[2].ssid(), b"cafe");
        // With less room than networks, the strongest stay.
        let mut two = [None; 2];
        assert_eq!(s.entries(&mut two), 2);
        assert_eq!([two[0].unwrap().signal, two[1].unwrap().signal], [-30, -40]);
        s.expire(FORGET_MS + 1);
        assert_eq!(s.entries(&mut out), 1);
    }

    #[test]
    fn a_full_list_keeps_the_strongest() {
        let mut s = Seen::new();
        for i in 0..MAX_SEEN as u8 {
            s.put(bss(b"x", i, -80 + i as i8, Security::Open), 0);
        }
        s.put(bss(b"weak", 200, -90, Security::Open), 0);
        assert!(s.strongest(b"weak", |_| true).is_none());
        s.put(bss(b"strong", 201, -20, Security::Open), 0);
        assert!(s.strongest(b"strong", |_| true).is_some());
        assert!(!s.iter().any(|b| b.signal == -80));
    }

    #[test]
    fn chooses_the_strongest_saved_network_that_fits() {
        let mut seen = Seen::new();
        seen.put(bss(b"home", 1, -50, Security::Wpa2), 0);
        seen.put(bss(b"home", 2, -20, Security::Open), 0);
        seen.put(bss(b"cafe", 3, -40, Security::Open), 0);
        seen.put(bss(b"old", 4, -10, Security::Outdated), 0);
        let mut s = Saved::new();
        assert!(s.choose(&seen, |_| true).is_none());
        s.put(known(b"home", &password()));
        s.put(known(b"old", &password()));
        // Not the open copy, although it is stronger.
        assert_eq!(s.choose(&seen, |_| true).unwrap().1.bssid[5], 1);
        s.put(known(b"cafe", b""));
        assert_eq!(s.choose(&seen, |_| true).unwrap().1.bssid[5], 3);
        assert_eq!(s.choose(&seen, |k| *k.ssid != *b"cafe").unwrap().1.bssid[5], 1);
        // Joined with WPA3 before: a WPA2 copy is not trusted.
        let mut k = known(b"home", &password());
        k.wpa3_only = true;
        s.put(k);
        s.remove(b"cafe");
        assert!(s.choose(&seen, |_| true).is_none());
        // Not by itself.
        let mut k = known(b"home", &password());
        k.auto = false;
        s.put(k);
        assert!(s.choose(&seen, |_| true).is_none());
    }

    #[test]
    fn saved_networks_survive_encoding() {
        let mut s = Saved::new();
        for i in 0..MAX_SAVED as u8 + 1 {
            let mut k = known(&[b'a', i], &[b'p'; MAX_PASSWORD]);
            k.wpa3_only = i % 2 == 0;
            s.put(k);
        }
        // The oldest gave way.
        assert!(s.find(&[b'a', 0]).is_none());
        assert!(s.remove(&[b'a', 5]) && !s.remove(&[b'a', 5]));
        let mut out = [0; SAVED_BYTES];
        let n = s.encode(&mut out);
        let back = Saved::decode(&out[..n]).unwrap();
        assert_eq!(back.iter().count(), MAX_SAVED - 1);
        assert!(back.find(&[b'a', 4]).is_some_and(|k| k.wpa3_only && k.auto));
        assert!(s.iter().zip(back.iter()).all(|(a, b)| *a.ssid == *b.ssid));
        for cut in 2..n {
            // A cut never crashes, and is noticed unless it falls between
            // two networks.
            if let Some(d) = Saved::decode(&out[..cut]) {
                assert!(d.iter().count() < MAX_SAVED - 1);
            }
        }
        assert!(Saved::decode(&[]).is_none() && Saved::decode(&[9]).is_none());
    }
}
