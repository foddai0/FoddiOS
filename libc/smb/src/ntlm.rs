//! NTLMv2 authentication ([MS-NLMP]), both sides.
//!
//! The server sends a CHALLENGE message, the client answers with an
//! AUTHENTICATE message proving it knows the password; both then derive
//! the same session key, which SMB uses to sign messages. Only NTLMv2
//! responses with extended session security are accepted (NTLMv1 and LM
//! are refused) and sent (the client half, used by the SMB backup
//! destination).

use crate::le;
use crate::util::{utf16_encode, utf16_upper};
use foddi_crypto::hash::{Hash, Hmac};
use foddi_crypto::legacy::{Md4, Md5};

pub const SIGNATURE: &[u8; 8] = b"NTLMSSP\0";

pub const NEGOTIATE_UNICODE: u32 = 0x0000_0001;
pub const REQUEST_TARGET: u32 = 0x0000_0004;
pub const NEGOTIATE_SIGN: u32 = 0x0000_0010;
pub const NEGOTIATE_SEAL: u32 = 0x0000_0020;
pub const NEGOTIATE_NTLM: u32 = 0x0000_0200;
pub const NEGOTIATE_ALWAYS_SIGN: u32 = 0x0000_8000;
pub const TARGET_TYPE_SERVER: u32 = 0x0002_0000;
pub const NEGOTIATE_EXTENDED_SESSIONSECURITY: u32 = 0x0008_0000;
pub const NEGOTIATE_TARGET_INFO: u32 = 0x0080_0000;
pub const NEGOTIATE_VERSION: u32 = 0x0200_0000;
pub const NEGOTIATE_128: u32 = 0x2000_0000;
pub const NEGOTIATE_KEY_EXCH: u32 = 0x4000_0000;
pub const NEGOTIATE_56: u32 = 0x8000_0000;

/// The NT one-way function: MD4 of the UTF-16LE password.
pub fn nt_hash(password: &str) -> [u8; 16] {
    let mut utf16 = [0u8; 512];
    let n = utf16_encode(password, &mut utf16).unwrap_or(0);
    let mut out = [0u8; 16];
    Md4::digest(&utf16[..n], &mut out);
    foddi_crypto::wipe(&mut utf16);
    out
}

/// NTOWFv2: HMAC-MD5 under the NT hash of the upper-case user name and
/// the domain, both UTF-16LE.
pub fn ntowf_v2(nt_hash: &[u8; 16], user: &str, domain: &str) -> [u8; 16] {
    let mut buf = [0u8; 512];
    let n = utf16_upper(user, &mut buf).unwrap_or(0);
    let m = utf16_encode(domain, &mut buf[n..]).unwrap_or(0);
    let mut out = [0u8; 16];
    Hmac::<Md5>::mac(nt_hash, &buf[..n + m], &mut out);
    out
}

/// RC4, used only for NTLM's key exchange and signature sealing.
pub struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    pub fn new(key: &[u8]) -> Rc4 {
        let mut s = [0u8; 256];
        for (k, v) in s.iter_mut().enumerate() {
            *v = k as u8;
        }
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, j as usize);
        }
        Rc4 { s, i: 0, j: 0 }
    }

    pub fn apply(&mut self, data: &mut [u8]) {
        for b in data {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.s[self.i as usize]);
            self.s.swap(self.i as usize, self.j as usize);
            let k =
                self.s[(self.s[self.i as usize].wrapping_add(self.s[self.j as usize])) as usize];
            *b ^= k;
        }
    }
}

/// Writes an AV pair (MsvAv id, value).
fn av_pair(out: &mut [u8], at: &mut usize, id: u16, value: &[u8]) -> Option<()> {
    let end = *at + 4 + value.len();
    let dst = out.get_mut(*at..end)?;
    le::put16(dst, 0, id);
    le::put16(dst, 2, value.len() as u16);
    dst[4..].copy_from_slice(value);
    *at = end;
    Some(())
}

/// The flags the server answers a NEGOTIATE message's `client` flags with.
pub fn server_flags(client: u32) -> u32 {
    let mut flags = NEGOTIATE_UNICODE
        | REQUEST_TARGET
        | NEGOTIATE_NTLM
        | NEGOTIATE_ALWAYS_SIGN
        | TARGET_TYPE_SERVER
        | NEGOTIATE_EXTENDED_SESSIONSECURITY
        | NEGOTIATE_TARGET_INFO
        | NEGOTIATE_VERSION;
    for f in [NEGOTIATE_SIGN, NEGOTIATE_SEAL, NEGOTIATE_128, NEGOTIATE_56, NEGOTIATE_KEY_EXCH] {
        flags |= client & f;
    }
    flags
}

/// Builds a CHALLENGE message into `out`. `name` is the server's NetBIOS
/// name (also used as its domain), `time` the current FILETIME. Returns
/// the message length.
pub fn challenge(
    out: &mut [u8],
    flags: u32,
    server_challenge: &[u8; 8],
    name: &str,
    time: u64,
) -> Option<usize> {
    const HEADER: usize = 56;
    let mut name16 = [0u8; 64];
    let nl = utf16_encode(name, &mut name16)?;
    let name16 = &name16[..nl];
    let hdr = out.get_mut(..HEADER)?;
    hdr.fill(0);
    hdr[..8].copy_from_slice(SIGNATURE);
    le::put32(hdr, 8, 2);
    // Target name.
    le::put16(hdr, 12, nl as u16);
    le::put16(hdr, 14, nl as u16);
    le::put32(hdr, 16, HEADER as u32);
    le::put32(hdr, 20, flags);
    hdr[24..32].copy_from_slice(server_challenge);
    // Version: 10.0, build 0, NTLM revision 15.
    hdr[48..56].copy_from_slice(&[10, 0, 0, 0, 0, 0, 0, 15]);
    out.get_mut(HEADER..HEADER + nl)?.copy_from_slice(name16);
    let info_start = HEADER + nl;
    let mut at = info_start;
    av_pair(out, &mut at, 2, name16)?; // NetBIOS domain
    av_pair(out, &mut at, 1, name16)?; // NetBIOS computer
    av_pair(out, &mut at, 4, name16)?; // DNS domain
    av_pair(out, &mut at, 3, name16)?; // DNS computer
    av_pair(out, &mut at, 7, &time.to_le_bytes())?; // timestamp
    av_pair(out, &mut at, 0, &[])?; // end
    let info_len = at - info_start;
    le::put16(out, 40, info_len as u16);
    le::put16(out, 42, info_len as u16);
    le::put32(out, 44, info_start as u32);
    Some(at)
}

/// A field (length, offset) of an NTLM message.
fn field(msg: &[u8], at: usize) -> Option<&[u8]> {
    let len = le::u16(msg, at) as usize;
    let off = le::u32(msg, at + 4) as usize;
    msg.get(off..off.checked_add(len)?)
}

/// The parts of an AUTHENTICATE message.
pub struct Authenticate<'a> {
    pub flags: u32,
    pub nt_response: &'a [u8],
    pub domain: &'a [u8],
    pub user: &'a [u8],
    pub workstation: &'a [u8],
    pub encrypted_session_key: &'a [u8],
}

impl<'a> Authenticate<'a> {
    pub fn parse(msg: &'a [u8]) -> Option<Authenticate<'a>> {
        if msg.len() < 64 || &msg[..8] != SIGNATURE || le::u32(msg, 8) != 3 {
            return None;
        }
        Some(Authenticate {
            flags: le::u32(msg, 60),
            nt_response: field(msg, 20)?,
            domain: field(msg, 28)?,
            user: field(msg, 36)?,
            workstation: field(msg, 44)?,
            encrypted_session_key: field(msg, 52)?,
        })
    }
}

/// The flags of a NEGOTIATE message, if `msg` is one.
pub fn negotiate_flags(msg: &[u8]) -> Option<u32> {
    (msg.len() >= 16 && &msg[..8] == SIGNATURE && le::u32(msg, 8) == 1).then(|| le::u32(msg, 12))
}

/// Checks an NTLMv2 response. Returns the session base key when the
/// client proved it knows the password behind `nt_hash`.
pub fn verify_v2(
    nt_hash: &[u8; 16],
    user: &str,
    domain: &str,
    server_challenge: &[u8; 8],
    nt_response: &[u8],
) -> Option<[u8; 16]> {
    // NTProofStr (16 bytes), then the client's blob, which starts with
    // versions 1, 1 (NTLMv1 responses are 24 bytes and refused here).
    if nt_response.len() < 16 + 28 || nt_response[16] != 1 || nt_response[17] != 1 {
        return None;
    }
    let key = ntowf_v2(nt_hash, user, domain);
    let (proof, blob) = nt_response.split_at(16);
    let mut mac = Hmac::<Md5>::new(&key);
    mac.update(server_challenge);
    mac.update(blob);
    let mut expected = [0u8; 16];
    mac.finish(&mut expected);
    if !foddi_crypto::ct_eq(&expected, proof) {
        return None;
    }
    let mut base = [0u8; 16];
    Hmac::<Md5>::mac(&key, proof, &mut base);
    Some(base)
}

/// The exported session key: the key exchange key itself, or the
/// client's random key decrypted with it when key exchange was agreed.
pub fn exported_key(base: &[u8; 16], flags: u32, encrypted: &[u8]) -> [u8; 16] {
    let mut key = *base;
    if flags & NEGOTIATE_KEY_EXCH != 0 && encrypted.len() == 16 {
        key.copy_from_slice(encrypted);
        Rc4::new(base).apply(&mut key);
    }
    key
}

fn derive(key: &[u8; 16], magic: &[u8]) -> [u8; 16] {
    let mut h = Md5::new();
    h.update(key);
    h.update(magic);
    let mut out = [0u8; 16];
    h.finish(&mut out);
    out
}

const CLIENT_SIGN: &[u8] = b"session key to client-to-server signing key magic constant\0";
const CLIENT_SEAL: &[u8] = b"session key to client-to-server sealing key magic constant\0";
const SERVER_SIGN: &[u8] = b"session key to server-to-client signing key magic constant\0";
const SERVER_SEAL: &[u8] = b"session key to server-to-client sealing key magic constant\0";

/// The server's NTLM signature over `data` with sequence number `seq`
/// (used for SPNEGO's mechListMIC), with extended session security.
pub fn server_signature(exported: &[u8; 16], flags: u32, seq: u32, data: &[u8]) -> [u8; 16] {
    signature(exported, flags, seq, data, SERVER_SIGN, SERVER_SEAL)
}

/// The client's NTLM signature, as [`server_signature`] in the other
/// direction.
pub fn client_signature(exported: &[u8; 16], flags: u32, seq: u32, data: &[u8]) -> [u8; 16] {
    signature(exported, flags, seq, data, CLIENT_SIGN, CLIENT_SEAL)
}

fn signature(
    exported: &[u8; 16],
    flags: u32,
    seq: u32,
    data: &[u8],
    sign_magic: &[u8],
    seal_magic: &[u8],
) -> [u8; 16] {
    let sign = derive(exported, sign_magic);
    let mut mac = Hmac::<Md5>::new(&sign);
    mac.update(&seq.to_le_bytes());
    mac.update(data);
    let mut digest = [0u8; 16];
    mac.finish(&mut digest);
    let mut checksum = [0u8; 8];
    checksum.copy_from_slice(&digest[..8]);
    if flags & NEGOTIATE_KEY_EXCH != 0 {
        let seal = if flags & NEGOTIATE_128 != 0 {
            derive(exported, seal_magic)
        } else {
            // 56- and 40-bit sealing keys are not offered by modern
            // clients; fall back to the 128-bit derivation's input size.
            let mut k = [0u8; 16];
            k[..7].copy_from_slice(&exported[..7]);
            derive(&k, seal_magic)
        };
        Rc4::new(&seal).apply(&mut checksum);
    }
    let mut out = [0u8; 16];
    out[..4].copy_from_slice(&1u32.to_le_bytes());
    out[4..12].copy_from_slice(&checksum);
    out[12..].copy_from_slice(&seq.to_le_bytes());
    out
}

/// The flags a client asks for: Unicode, NTLMv2 with extended session
/// security, signing, 128-bit keys and key exchange.
pub const CLIENT_FLAGS: u32 = NEGOTIATE_UNICODE
    | REQUEST_TARGET
    | NEGOTIATE_SIGN
    | NEGOTIATE_NTLM
    | NEGOTIATE_ALWAYS_SIGN
    | NEGOTIATE_EXTENDED_SESSIONSECURITY
    | NEGOTIATE_TARGET_INFO
    | NEGOTIATE_VERSION
    | NEGOTIATE_128
    | NEGOTIATE_KEY_EXCH
    | NEGOTIATE_56;

/// The version a client announces: 10.0, build 0, NTLM revision 15.
const VERSION: [u8; 8] = [10, 0, 0, 0, 0, 0, 0, 15];

/// Builds a client's NEGOTIATE message (no domain or workstation) at the
/// start of `out`; returns its length.
pub fn negotiate(out: &mut [u8]) -> Option<usize> {
    let m = out.get_mut(..40)?;
    m.fill(0);
    m[..8].copy_from_slice(SIGNATURE);
    le::put32(m, 8, 1);
    le::put32(m, 12, CLIENT_FLAGS);
    // Empty domain and workstation fields point just past the header.
    le::put32(m, 20, 40);
    le::put32(m, 28, 40);
    m[32..40].copy_from_slice(&VERSION);
    Some(40)
}

/// The parts of a server's CHALLENGE message a client needs.
pub struct Challenge<'a> {
    pub flags: u32,
    pub server_challenge: [u8; 8],
    pub target_info: &'a [u8],
}

impl<'a> Challenge<'a> {
    pub fn parse(msg: &'a [u8]) -> Option<Challenge<'a>> {
        if msg.len() < 48 || &msg[..8] != SIGNATURE || le::u32(msg, 8) != 2 {
            return None;
        }
        let mut server_challenge = [0u8; 8];
        server_challenge.copy_from_slice(&msg[24..32]);
        Some(Challenge { flags: le::u32(msg, 20), server_challenge, target_info: field(msg, 40)? })
    }

    /// The server's timestamp (MsvAvTimestamp), if it sent one.
    pub fn timestamp(&self) -> Option<u64> {
        let mut info = self.target_info;
        while info.len() >= 4 {
            let (id, len) = (le::u16(info, 0), le::u16(info, 2) as usize);
            let value = info.get(4..4 + len)?;
            if id == 0 {
                break;
            }
            if id == 7 && len == 8 {
                return Some(le::u64(value, 0));
            }
            info = &info[4 + len..];
        }
        None
    }
}

/// What the client keeps from its AUTHENTICATE message.
pub struct Authenticated {
    /// The message's length at the start of the output buffer.
    pub len: usize,
    /// The negotiated flags.
    pub flags: u32,
    /// The exported session key, which SMB derives its keys from.
    pub exported: [u8; 16],
}

/// The random values an AUTHENTICATE message needs: the client
/// challenge and, with key exchange, the exported session key.
pub struct ClientRandom {
    pub client_challenge: [u8; 8],
    pub session_key: [u8; 16],
}

/// Builds a client's AUTHENTICATE message answering `challenge_msg` at
/// the start of `out`, with an NTLMv2 response for `user`/`domain` and
/// the password behind `nt_hash`, and a MIC over the three messages.
/// `time` (FILETIME) is used when the server sent no timestamp.
#[allow(clippy::too_many_arguments)]
pub fn authenticate(
    out: &mut [u8],
    negotiate_msg: &[u8],
    challenge_msg: &[u8],
    nt_hash: &[u8; 16],
    user: &str,
    domain: &str,
    random: &ClientRandom,
    time: u64,
) -> Option<Authenticated> {
    const HEADER: usize = 88;
    let ch = Challenge::parse(challenge_msg)?;
    if ch.flags & NEGOTIATE_EXTENDED_SESSIONSECURITY == 0 {
        return None;
    }
    let flags = ch.flags & CLIENT_FLAGS | NEGOTIATE_UNICODE | NEGOTIATE_EXTENDED_SESSIONSECURITY;
    let server_time = ch.timestamp();
    let key = ntowf_v2(nt_hash, user, domain);
    // The NTLMv2 response: NTProofStr, then the blob with the server's
    // AV pairs, to which the client adds MsvAvFlags (MIC present) when the
    // server sent a timestamp.
    let mut blob = [0u8; 1024];
    blob[..2].copy_from_slice(&[1, 1]);
    le::put64(&mut blob, 8, server_time.unwrap_or(time));
    blob[16..24].copy_from_slice(&random.client_challenge);
    let mut at = 28;
    let mut info = ch.target_info;
    while info.len() >= 4 {
        let (id, len) = (le::u16(info, 0), le::u16(info, 2) as usize);
        let value = info.get(4..4 + len)?;
        if id == 0 {
            break;
        }
        if id != 6 {
            av_pair(&mut blob, &mut at, id, value)?;
        }
        info = &info[4 + len..];
    }
    if server_time.is_some() {
        av_pair(&mut blob, &mut at, 6, &2u32.to_le_bytes())?;
    }
    av_pair(&mut blob, &mut at, 0, &[])?;
    at += 4; // trailing zeros
    let blob = blob.get(..at)?;
    let mut proof = [0u8; 16];
    let mut mac = Hmac::<Md5>::new(&key);
    mac.update(&ch.server_challenge);
    mac.update(blob);
    mac.finish(&mut proof);
    let mut base = [0u8; 16];
    Hmac::<Md5>::mac(&key, &proof, &mut base);
    let (exported, mut encrypted) = if flags & NEGOTIATE_KEY_EXCH != 0 {
        let mut e = random.session_key;
        Rc4::new(&base).apply(&mut e);
        (random.session_key, Some(e))
    } else {
        (base, None)
    };
    // Header, then LM response (24 zeros with a timestamp, as NTLMv2
    // clients send), NT response, domain, user, empty workstation and the
    // encrypted session key.
    let (mut ub, mut db) = ([0u8; 256], [0u8; 256]);
    let un = utf16_encode(user, &mut ub)?;
    let dn = utf16_encode(domain, &mut db)?;
    let lm = [0u8; 24];
    let key_len = if encrypted.is_some() { 16 } else { 0 };
    let total = HEADER + 24 + 16 + blob.len() + dn + un + key_len;
    let m = out.get_mut(..total)?;
    m.fill(0);
    m[..8].copy_from_slice(SIGNATURE);
    le::put32(m, 8, 3);
    let put_field = |m: &mut [u8], at_field: usize, off: usize, len: usize| {
        le::put16(m, at_field, len as u16);
        le::put16(m, at_field + 2, len as u16);
        le::put32(m, at_field + 4, off as u32);
    };
    let mut off = HEADER;
    put_field(m, 12, off, 24);
    m[off..off + 24].copy_from_slice(&lm);
    off += 24;
    put_field(m, 20, off, 16 + blob.len());
    m[off..off + 16].copy_from_slice(&proof);
    m[off + 16..off + 16 + blob.len()].copy_from_slice(blob);
    off += 16 + blob.len();
    put_field(m, 28, off, dn);
    m[off..off + dn].copy_from_slice(&db[..dn]);
    off += dn;
    put_field(m, 36, off, un);
    m[off..off + un].copy_from_slice(&ub[..un]);
    off += un;
    put_field(m, 44, off, 0);
    put_field(m, 52, off, key_len);
    if let Some(e) = encrypted.as_mut() {
        m[off..off + 16].copy_from_slice(e);
    }
    le::put32(m, 60, flags);
    m[64..72].copy_from_slice(&VERSION);
    // MIC: HMAC-MD5 under the exported key over the three messages, with
    // the MIC field zero.
    let mut mic = [0u8; 16];
    let mut mac = Hmac::<Md5>::new(&exported);
    mac.update(negotiate_msg);
    mac.update(challenge_msg);
    mac.update(m);
    mac.finish(&mut mic);
    m[72..88].copy_from_slice(&mic);
    foddi_crypto::wipe(&mut base);
    foddi_crypto::wipe(&mut proof);
    Some(Authenticated { len: total, flags, exported })
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;
    use std::vec::Vec;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// [MS-NLMP] 4.2.4: NTLMv2 authentication test vectors.
    #[test]
    fn ms_nlmp_ntlmv2_vectors() {
        let nt = nt_hash("Password");
        assert_eq!(nt.to_vec(), hex("a4f49c406510bdcab6824ee7c30fd852"));
        assert_eq!(
            ntowf_v2(&nt, "User", "Domain").to_vec(),
            hex("0c868a403bfd7a93a3001ef22ef02e3f")
        );
        let server_challenge: [u8; 8] = hex("0123456789abcdef").try_into().unwrap();
        // temp = 01 01 00*6, time (0), client challenge, 00*4, AV pairs
        // (domain "Domain", server "Server", end), 00*4.
        let mut blob = Vec::new();
        blob.extend_from_slice(&[1, 1, 0, 0, 0, 0, 0, 0]);
        blob.extend_from_slice(&[0; 8]);
        blob.extend_from_slice(&[0xaa; 8]);
        blob.extend_from_slice(&[0; 4]);
        let mut av = [0u8; 64];
        let mut at = 0;
        let mut name = [0u8; 16];
        let n = utf16_encode("Domain", &mut name).unwrap();
        av_pair(&mut av, &mut at, 2, &name[..n]).unwrap();
        let n = utf16_encode("Server", &mut name).unwrap();
        av_pair(&mut av, &mut at, 1, &name[..n]).unwrap();
        av_pair(&mut av, &mut at, 0, &[]).unwrap();
        blob.extend_from_slice(&av[..at]);
        blob.extend_from_slice(&[0; 4]);
        let key = ntowf_v2(&nt, "User", "Domain");
        let mut proof = [0u8; 16];
        let mut mac = Hmac::<Md5>::new(&key);
        mac.update(&server_challenge);
        mac.update(&blob);
        mac.finish(&mut proof);
        assert_eq!(proof.to_vec(), hex("68cd0ab851e51c96aabc927bebef6a1c"));
        let mut response = proof.to_vec();
        response.extend_from_slice(&blob);
        let base = verify_v2(&nt, "User", "Domain", &server_challenge, &response).unwrap();
        assert_eq!(base.to_vec(), hex("8de40ccadbc14a82f15cb0ad0de95ca3"));
        // The user name is case-insensitive, the password is not.
        assert!(verify_v2(&nt, "USER", "Domain", &server_challenge, &response).is_some());
        assert!(
            verify_v2(&nt_hash("password"), "User", "Domain", &server_challenge, &response)
                .is_none()
        );
        // Key exchange: [MS-NLMP] 4.2.4.2.3 encrypted session key.
        let random: [u8; 16] = hex("55555555555555555555555555555555").try_into().unwrap();
        let mut encrypted = random;
        Rc4::new(&base).apply(&mut encrypted);
        assert_eq!(encrypted.to_vec(), hex("c5dad2544fc9799094ce1ce90bc9d03e"));
        assert_eq!(exported_key(&base, NEGOTIATE_KEY_EXCH, &encrypted), random);
        assert_eq!(exported_key(&base, 0, &encrypted), base);
    }

    #[test]
    fn rc4_known_answer() {
        // RFC 6229, 40-bit key 0102030405, first bytes of the key stream.
        let mut data = [0u8; 8];
        Rc4::new(&[1, 2, 3, 4, 5]).apply(&mut data);
        assert_eq!(data.to_vec(), hex("b2396305f03dc027"));
    }

    #[test]
    fn challenge_message_layout() {
        let mut out = [0u8; 256];
        let flags = server_flags(0xe288_8215);
        let n = challenge(&mut out, flags, &[7; 8], "FODDIOS", 1234).unwrap();
        assert_eq!(&out[..8], SIGNATURE);
        assert_eq!(le::u32(&out, 8), 2);
        assert_eq!(le::u32(&out, 20), flags);
        assert_eq!(&out[24..32], &[7; 8]);
        let info = field(&out[..n], 40).unwrap();
        assert_eq!(le::u16(info, 0), 2);
        assert_eq!(&info[info.len() - 4..], &[0, 0, 0, 0]);
        assert_eq!(flags & NEGOTIATE_KEY_EXCH, NEGOTIATE_KEY_EXCH);
        assert_eq!(server_flags(0) & NEGOTIATE_KEY_EXCH, 0);
    }

    #[test]
    fn client_and_server_agree() {
        let mut neg = [0u8; 64];
        let nn = negotiate(&mut neg).unwrap();
        let client = negotiate_flags(&neg[..nn]).unwrap();
        let flags = server_flags(client);
        let mut ch = [0u8; 256];
        let cn = challenge(&mut ch, flags, &[3; 8], "FODDIOS", 0x01d0_0000_0000_0000).unwrap();
        let nt = nt_hash("correct horse");
        let random = ClientRandom { client_challenge: [5; 8], session_key: [6; 16] };
        let mut out = [0u8; 1024];
        let a = authenticate(&mut out, &neg[..nn], &ch[..cn], &nt, "Anna", "", &random, 1).unwrap();
        let msg = &out[..a.len];
        let parsed = Authenticate::parse(msg).unwrap();
        assert_eq!(parsed.flags, a.flags);
        let base = verify_v2(&nt, "anna", "", &[3; 8], parsed.nt_response).unwrap();
        let exported = exported_key(&base, a.flags, parsed.encrypted_session_key);
        assert_eq!(exported, a.exported);
        assert_eq!(exported, [6; 16]);
        // The blob carries the server's timestamp and MsvAvFlags = MIC.
        assert_eq!(le::u64(parsed.nt_response, 24), 0x01d0_0000_0000_0000);
        let blob = &parsed.nt_response[16..];
        assert!(blob.windows(8).any(|w| w == [6, 0, 4, 0, 2, 0, 0, 0]));
        // The MIC checks out.
        let mut zeroed = msg.to_vec();
        zeroed[72..88].fill(0);
        let mut mic = [0u8; 16];
        let mut mac = Hmac::<Md5>::new(&exported);
        mac.update(&neg[..nn]);
        mac.update(&ch[..cn]);
        mac.update(&zeroed);
        mac.finish(&mut mic);
        assert_eq!(&msg[72..88], &mic);
        // A wrong password does not.
        assert!(verify_v2(&nt_hash("wrong"), "anna", "", &[3; 8], parsed.nt_response).is_none());
        // The two directions sign differently.
        assert_ne!(
            client_signature(&exported, a.flags, 0, b"x"),
            server_signature(&exported, a.flags, 0, b"x")
        );
    }
}
