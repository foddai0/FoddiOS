//! The SMB store against a fake server built from `foddi-smb`'s server
//! half (NTLMv2 checks, SPNEGO, key derivation): sign-in, signing,
//! encryption and the file operations the store uses.

use crate::smb::{Address, Link, Smb, split_url};
use crate::store::Store;
use crate::{Error, Rng};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use foddi_crypto::aes::{self, Cmac};
use foddi_crypto::hash::{Hash, Sha512};
use foddi_smb::{le, ntlm, smb3, spnego, util};

struct Rand(u32);
impl Rng for Rand {
    fn fill(&mut self, out: &mut [u8]) {
        out.iter_mut().for_each(|b| *b = 0);
        foddi_crypto::chacha::chacha20_xor(&[9u8; 32], self.0, &[0u8; 12], out);
        self.0 = self.0.wrapping_add(1 + out.len() as u32 / 64);
    }
}

fn chain(prev: &[u8; 64], m: &[u8]) -> [u8; 64] {
    let mut h = Sha512::new();
    h.update(prev);
    h.update(m);
    let mut o = [0u8; 64];
    h.finish(&mut o);
    o
}

fn cmac(key: &[u8; 16], m: &[u8]) -> [u8; 16] {
    let mut c = Cmac::new(key);
    c.update(&m[..48]);
    c.update(&[0; 16]);
    c.update(&m[64..]);
    c.finish()
}

struct Open {
    path: String,
    dir: bool,
    delete: bool,
}

pub struct FakeSmb {
    user: String,
    nt: [u8; 16],
    /// Offer AES-GCM in the negotiate response.
    gcm: bool,
    /// Only SMB 2.1: the client must refuse.
    old: bool,
    pub files: BTreeMap<String, Vec<u8>>,
    pub dirs: BTreeSet<String>,
    opens: BTreeMap<u64, Open>,
    next: u64,
    out: Vec<u8>,
    inbuf: Vec<u8>,
    preauth: [u8; 64],
    challenge: [u8; 8],
    sign: Option<[u8; 16]>,
    keys: Option<([u8; 16], [u8; 16])>,
    pub requests: usize,
    pub encrypted: usize,
}

impl FakeSmb {
    fn new(user: &str, password: &str, gcm: bool) -> FakeSmb {
        let mut dirs = BTreeSet::new();
        dirs.insert(String::new());
        FakeSmb {
            user: String::from(user),
            nt: ntlm::nt_hash(password),
            gcm,
            old: false,
            files: BTreeMap::new(),
            dirs,
            opens: BTreeMap::new(),
            next: 1,
            out: Vec::new(),
            inbuf: Vec::new(),
            preauth: [0; 64],
            challenge: [0x5a; 8],
            sign: None,
            keys: None,
            requests: 0,
            encrypted: 0,
        }
    }

    fn handle(&mut self, mut m: Vec<u8>) {
        let mut sealed = false;
        if m.starts_with(b"\xfdSMB") {
            let (c2s, _) = self.keys.expect("encrypted before sign-in");
            let mut n = [0u8; 12];
            n.copy_from_slice(&m[20..32]);
            let (head, data) = m.split_at_mut(52);
            assert!(aes::open(&c2s, &n, &head[20..52], data, &head[4..20]), "bad seal");
            m = data.to_vec();
            sealed = true;
            self.encrypted += 1;
        }
        self.requests += 1;
        let cmd = le::u16(&m, 12);
        if let Some(k) = self.sign
            && !sealed
        {
            assert!(le::u32(&m, 16) & 8 != 0, "unsigned request");
            assert_eq!(cmac(&k, &m), m[48..64], "bad signature");
        }
        let body = m[64..].to_vec();
        let (status, rbody) = match cmd {
            0 => self.negotiate(&m, &body),
            1 => self.setup(&m, &body),
            3 => (0, {
                let mut b = vec![0u8; 16];
                le::put16(&mut b, 0, 16);
                b[2] = 1;
                b
            }),
            5 => self.create(&body),
            6 => {
                let id = le::u64(&body, 8);
                let o = self.opens.remove(&id).expect("close of an unknown id");
                if o.delete {
                    self.files.remove(&o.path);
                    self.dirs.remove(&o.path);
                }
                (0, {
                    let mut b = vec![0u8; 60];
                    le::put16(&mut b, 0, 60);
                    b
                })
            }
            8 => {
                let id = le::u64(&body, 16);
                let (len, off) = (le::u32(&body, 4) as usize, le::u64(&body, 8) as usize);
                let data = &self.files[&self.opens[&id].path];
                let part = data[off.min(data.len())..(off + len).min(data.len())].to_vec();
                let mut b = vec![0u8; 16];
                le::put16(&mut b, 0, 17);
                b[2] = 80;
                le::put32(&mut b, 4, part.len() as u32);
                b.extend_from_slice(&part);
                (0, b)
            }
            9 => {
                let id = le::u64(&body, 16);
                let (len, off) = (le::u32(&body, 4) as usize, le::u64(&body, 8) as usize);
                let data = body[48..48 + len].to_vec();
                let f = self.files.get_mut(&self.opens[&id].path).unwrap();
                if f.len() < off + len {
                    f.resize(off + len, 0);
                }
                f[off..off + len].copy_from_slice(&data);
                let mut b = vec![0u8; 16];
                le::put16(&mut b, 0, 17);
                le::put32(&mut b, 4, len as u32);
                (0, b)
            }
            14 => self.list(&body),
            17 => self.set_info(&body),
            _ => panic!("command {cmd}"),
        };
        let mut r = vec![0u8; 64];
        r[..64].copy_from_slice(&m[..64]);
        le::put32(&mut r, 8, status);
        le::put32(&mut r, 16, 1);
        le::put16(&mut r, 14, 64);
        if cmd == 1 && status == 0xC000_0016 {
            le::put64(&mut r, 40, 0x77);
        }
        if cmd == 3 {
            le::put32(&mut r, 36, 9);
        }
        r[48..64].fill(0);
        r.extend_from_slice(&rbody);
        if cmd == 0 || (cmd == 1 && status == 0xC000_0016) {
            self.preauth = chain(&self.preauth, &r);
        }
        let encrypt = self.keys.is_some() && cmd != 1;
        if let (Some(k), false) = (self.sign, encrypt) {
            le::put32(&mut r, 16, 1 | 8);
            let s = cmac(&k, &r);
            r[48..64].copy_from_slice(&s);
        }
        if encrypt {
            let (_, s2c) = self.keys.unwrap();
            let mut t = vec![0u8; 52];
            t[..4].copy_from_slice(b"\xfdSMB");
            t[20..32].copy_from_slice(&[3; 12]);
            le::put32(&mut t, 36, r.len() as u32);
            le::put16(&mut t, 42, 1);
            le::put64(&mut t, 44, 0x77);
            let mut n = [0u8; 12];
            n.copy_from_slice(&t[20..32]);
            let tag = aes::seal(&s2c, &n, &t[20..52], &mut r);
            t[4..20].copy_from_slice(&tag);
            t.extend_from_slice(&r);
            r = t;
        }
        let n = r.len();
        self.out.extend_from_slice(&[0, (n >> 16) as u8, (n >> 8) as u8, n as u8]);
        self.out.extend_from_slice(&r);
    }

    fn negotiate(&mut self, m: &[u8], body: &[u8]) -> (u32, Vec<u8>) {
        self.preauth = chain(&[0; 64], m);
        let dialects: Vec<u16> =
            (0..le::u16(body, 2) as usize).map(|i| le::u16(body, 36 + i * 2)).collect();
        let d = if self.old { 0x0210 } else { 0x0311 };
        assert!(self.old || dialects.contains(&0x0311));
        let mut b = vec![0u8; 64];
        le::put16(&mut b, 0, 65);
        le::put16(&mut b, 4, d);
        le::put32(&mut b, 32, 65536);
        le::put32(&mut b, 36, 65536);
        let mut hint = [0u8; 64];
        let h = spnego::init_hint(&mut hint).unwrap();
        le::put16(&mut b, 56, 128);
        le::put16(&mut b, 58, h as u16);
        b.extend_from_slice(&hint[..h]);
        if d == 0x0311 {
            while !(64 + b.len()).is_multiple_of(8) {
                b.push(0);
            }
            let at = (64 + b.len()) as u32;
            le::put32(&mut b, 60, at);
            let ctx = |b: &mut Vec<u8>, kind: u16, data: &[u8]| {
                while !(64 + b.len()).is_multiple_of(8) {
                    b.push(0);
                }
                let mut h = [0u8; 8];
                le::put16(&mut h, 0, kind);
                le::put16(&mut h, 2, data.len() as u16);
                b.extend_from_slice(&h);
                b.extend_from_slice(data);
            };
            let mut pre = vec![1, 0, 32, 0, 1, 0];
            pre.extend_from_slice(&[4; 32]);
            ctx(&mut b, 1, &pre);
            ctx(&mut b, 8, &[1, 0, 1, 0]);
            let mut count = 2;
            if self.gcm {
                ctx(&mut b, 2, &[1, 0, 2, 0]);
                count += 1;
            }
            le::put16(&mut b, 6, count);
        }
        (0, b)
    }

    fn setup(&mut self, m: &[u8], body: &[u8]) -> (u32, Vec<u8>) {
        let off = le::u16(body, 12) as usize - 64;
        let blob = &body[off..off + le::u16(body, 14) as usize];
        let reply = |st: u32, token: &[u8]| {
            let mut b = vec![0u8; 8];
            le::put16(&mut b, 0, 9);
            le::put16(&mut b, 4, 72);
            le::put16(&mut b, 6, token.len() as u16);
            b.extend_from_slice(token);
            (st, b)
        };
        self.preauth = chain(&self.preauth, m);
        if let Some(init) = spnego::parse_init(blob) {
            let flags = ntlm::server_flags(ntlm::negotiate_flags(init.token).unwrap());
            let mut msg = [0u8; 512];
            let n =
                ntlm::challenge(&mut msg, flags, &self.challenge, "FAKE", 0x01d9_0000_0000_0000)
                    .unwrap();
            let mut w = [0u8; 600];
            let wn = spnego::resp(&mut w, spnego::ACCEPT_INCOMPLETE, true, &msg[..n], &[]).unwrap();
            return reply(0xC000_0016, &w[..wn]);
        }
        let (token, mic) = spnego::parse_resp(blob).unwrap();
        let auth = ntlm::Authenticate::parse(token).unwrap();
        let mut ub = [0u8; 128];
        let user = util::utf16_decode(auth.user, &mut ub).unwrap();
        let ok = user.eq_ignore_ascii_case(&self.user);
        let base = ok
            .then(|| ntlm::verify_v2(&self.nt, user, "", &self.challenge, auth.nt_response))
            .flatten();
        let Some(base) = base else { return (0xC000_006D, Vec::new()) };
        let key = ntlm::exported_key(&base, auth.flags, auth.encrypted_session_key);
        assert_eq!(mic, ntlm::client_signature(&key, auth.flags, 0, spnego::CLIENT_MECH_LIST));
        self.sign = Some(smb3::kdf(&key, smb3::SIGN_LABEL_311, &self.preauth));
        if self.gcm {
            self.keys = Some((
                smb3::kdf(&key, smb3::CIPHER_IN_LABEL_311, &self.preauth),
                smb3::kdf(&key, smb3::CIPHER_OUT_LABEL_311, &self.preauth),
            ));
        }
        let mut w = [0u8; 64];
        let wn = spnego::resp(&mut w, spnego::ACCEPT_COMPLETED, false, &[], &[]).unwrap();
        reply(0, &w[..wn])
    }

    fn create(&mut self, body: &[u8]) -> (u32, Vec<u8>) {
        let (access, disp, opts) = (le::u32(body, 24), le::u32(body, 36), le::u32(body, 40));
        let off = le::u16(body, 44) as usize - 64;
        let mut nb = [0u8; 1024];
        let raw = &body[off..off + le::u16(body, 46) as usize];
        let path = String::from(util::utf16_decode(raw, &mut nb).unwrap());
        assert!(!path.contains('/'), "{path}");
        let parent = path.rsplit_once('\\').map_or("", |(p, _)| p);
        let want_dir = opts & 1 != 0;
        let exists_file = self.files.contains_key(&path);
        let exists_dir = self.dirs.contains(&path);
        if !self.dirs.contains(parent) {
            return (0xC000_003A, Vec::new());
        }
        match (exists_file || exists_dir, disp) {
            (false, 1) => return (0xC000_0034, Vec::new()),
            (false, _) => {
                if want_dir {
                    self.dirs.insert(path.clone());
                } else {
                    self.files.insert(path.clone(), Vec::new());
                }
            }
            (true, 5) => {
                self.files.insert(path.clone(), Vec::new());
            }
            _ => {}
        }
        if opts & 0x1000 != 0 {
            assert!(access & 0x0001_0000 != 0);
        }
        let id = self.next;
        self.next += 1;
        let dir = self.dirs.contains(&path);
        let size = self.files.get(&path).map_or(0, |f| f.len()) as u64;
        self.opens.insert(id, Open { path, dir, delete: opts & 0x1000 != 0 });
        let mut b = vec![0u8; 88];
        le::put16(&mut b, 0, 89);
        le::put64(&mut b, 48, size);
        le::put64(&mut b, 64, id);
        le::put64(&mut b, 72, id);
        (0, b)
    }

    fn list(&mut self, body: &[u8]) -> (u32, Vec<u8>) {
        let id = le::u64(body, 8);
        let restart = body[3] & 1 != 0;
        let dir = self.opens[&id].path.clone();
        if !restart {
            return (0x8000_0006, Vec::new());
        }
        let prefix = if dir.is_empty() { String::new() } else { alloc::format!("{dir}\\") };
        let mut names: Vec<(String, bool)> = Vec::new();
        for f in self.files.keys().chain(self.dirs.iter()) {
            if let Some(rest) = f.strip_prefix(prefix.as_str())
                && !rest.is_empty()
                && !rest.contains('\\')
            {
                names.push((String::from(rest), self.dirs.contains(f)));
            }
        }
        names.push((String::from("."), true));
        let mut data = Vec::new();
        let count = names.len();
        for (i, (n, is_dir)) in names.into_iter().enumerate() {
            let mut name = vec![0u8; n.len() * 2];
            util::utf16_encode(&n, &mut name).unwrap();
            let mut e = vec![0u8; 64];
            le::put32(&mut e, 56, if is_dir { 0x10 } else { 0x80 });
            le::put32(&mut e, 60, name.len() as u32);
            e.extend_from_slice(&name);
            while !e.len().is_multiple_of(8) {
                e.push(0);
            }
            if i + 1 < count {
                let el = e.len() as u32;
                le::put32(&mut e, 0, el);
            }
            data.extend_from_slice(&e);
        }
        let mut b = vec![0u8; 8];
        le::put16(&mut b, 0, 9);
        le::put16(&mut b, 2, 72);
        le::put32(&mut b, 4, data.len() as u32);
        b.extend_from_slice(&data);
        (0, b)
    }

    fn set_info(&mut self, body: &[u8]) -> (u32, Vec<u8>) {
        let id = le::u64(body, 16);
        let class = body[3];
        let off = le::u16(body, 8) as usize - 64;
        let data = &body[off..off + le::u32(body, 4) as usize];
        let ok = (0, vec![2, 0]);
        match class {
            13 => {
                self.opens.get_mut(&id).unwrap().delete = data[0] & 1 != 0;
                ok
            }
            10 => {
                let nl = le::u32(data, 16) as usize;
                let mut nb = [0u8; 1024];
                let to = String::from(util::utf16_decode(&data[20..20 + nl], &mut nb).unwrap());
                let o = self.opens.get_mut(&id).unwrap();
                assert!(!o.dir);
                if self.files.contains_key(&to) && data[0] == 0 {
                    return (0xC000_0035, Vec::new());
                }
                let content = self.files.remove(&o.path).unwrap();
                self.files.insert(to.clone(), content);
                o.path = to;
                ok
            }
            _ => panic!("set_info class {class}"),
        }
    }
}

impl Link for FakeSmb {
    fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        self.inbuf.extend_from_slice(data);
        while self.inbuf.len() >= 4 {
            let n = (self.inbuf[1] as usize) << 16
                | (self.inbuf[2] as usize) << 8
                | self.inbuf[3] as usize;
            if self.inbuf.len() < 4 + n {
                break;
            }
            let m = self.inbuf[4..4 + n].to_vec();
            self.inbuf.drain(..4 + n);
            self.handle(m);
        }
        Ok(())
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        if self.out.is_empty() {
            return Err(Error::Io(String::from("fake: nothing to read")));
        }
        // Small pieces, as TCP may deliver them.
        let n = buf.len().min(self.out.len()).min(1000);
        buf[..n].copy_from_slice(&self.out[..n]);
        self.out.drain(..n);
        Ok(n)
    }
}

fn password(rng: &mut Rand) -> String {
    let mut raw = [0u8; 8];
    rng.fill(&mut raw);
    raw.iter().map(|b| alloc::format!("{b:02x}")).collect()
}

#[test]
fn smb_addresses() {
    assert_eq!(
        split_url("smb://nas.local/Backups/FoddiOS/pc").unwrap(),
        Address { host: "nas.local", port: 445, share: "Backups", folder: "FoddiOS/pc" }
    );
    assert_eq!(split_url("smb://10.0.2.2:18445/Disk/").unwrap().port, 18445);
    assert_eq!(split_url("smb://10.0.2.2:18445/Disk").unwrap().folder, "");
    assert!(split_url("smb://nas.local").is_err());
    assert!(split_url("smb://u:p@nas/Share").is_err());
    assert!(split_url("https://nas/Share").is_err());
}

#[test]
fn smb_store_round_trips() {
    for gcm in [false, true] {
        let mut rng = Rand(gcm as u32 * 100);
        let pass = password(&mut rng);
        let server = FakeSmb::new("anna", &pass, gcm);
        let addr = split_url("smb://nas/Backups/FoddiOS/pc").unwrap();
        let mut smb = Smb::connect(server, Rand(5), &addr, "Anna", "", &pass).unwrap();
        let big: Vec<u8> = (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect();
        smb.put("config", b"hello").unwrap();
        smb.put("data/3f/abc", &big).unwrap();
        smb.put("data/3f/abc", &big[..1000]).unwrap(); // replaces
        smb.put("data/40/def", b"x").unwrap();
        assert_eq!(smb.get("config").unwrap(), b"hello");
        assert_eq!(smb.get("data/3f/abc").unwrap(), &big[..1000]);
        assert_eq!(smb.get_range("data/3f/abc", 10, 20).unwrap(), &big[10..30]);
        assert!(smb.get_range("data/3f/abc", 990, 20).is_err());
        assert!(matches!(smb.get("nope"), Err(Error::NotFound(_))));
        assert!(matches!(smb.get("data/99/x"), Err(Error::NotFound(_))));
        let mut all = smb.list("").unwrap();
        all.sort();
        assert_eq!(all, ["config", "data/3f/abc", "data/40/def"]);
        assert_eq!(smb.list("data/3").unwrap(), ["data/3f/abc"]);
        assert!(smb.list("index/").unwrap().is_empty());
        smb.delete("data/40/def").unwrap();
        smb.delete("data/40/def").unwrap();
        assert_eq!(smb.list("data/").unwrap(), ["data/3f/abc"]);
        assert!(smb.put("../escape", b"x").is_err());
        let s = smb.link();
        assert!(s.files.keys().all(|k| !k.contains(".tmp-")), "{:?}", s.files.keys());
        assert!(s.files.contains_key("FoddiOS\\pc\\config"));
        assert_eq!(s.encrypted > 0, gcm);
        if gcm {
            // After sign-in, everything was encrypted.
            assert_eq!(s.encrypted + 3, s.requests);
        }
    }
}

#[test]
fn smb_refuses_bad_servers() {
    let mut rng = Rand(1);
    let pass = password(&mut rng);
    let addr = split_url("smb://nas/Backups").unwrap();
    // A wrong password.
    let server = FakeSmb::new("anna", &pass, false);
    let e = Smb::connect(server, Rand(2), &addr, "anna", "", "not it").err().unwrap();
    assert!(matches!(e, Error::Io(ref t) if t.contains("wrong user name or password")), "{e:?}");
    // A server without SMB 3.
    let mut server = FakeSmb::new("anna", &pass, false);
    server.old = true;
    assert!(matches!(
        Smb::connect(server, Rand(3), &addr, "anna", "", &pass),
        Err(Error::Unsupported(_))
    ));
}
