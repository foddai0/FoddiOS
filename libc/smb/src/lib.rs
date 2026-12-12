//! Building blocks of an SMB 2 file server, written from Microsoft's
//! published specifications ([MS-SMB2], [MS-NLMP], [MS-SPNG], [MS-FSCC],
//! [MS-DTYP]) and RFC 4178: NTLMv2 authentication, the SPNEGO wrapping
//! around it, message signing, and the little formats the protocol needs
//! (UTF-16 names, FILETIME, wildcards). No heap; host tested.

#![no_std]

pub mod ntlm;
pub mod smb3;
pub mod spnego;
pub mod util;

/// Little-endian readers and writers over byte slices.
pub mod le {
    pub fn u16(b: &[u8], at: usize) -> u16 {
        b.get(at..at + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
    }

    pub fn u32(b: &[u8], at: usize) -> u32 {
        b.get(at..at + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    pub fn u64(b: &[u8], at: usize) -> u64 {
        b.get(at..at + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap()))
    }

    pub fn put16(b: &mut [u8], at: usize, v: u16) {
        b[at..at + 2].copy_from_slice(&v.to_le_bytes());
    }

    pub fn put32(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    pub fn put64(b: &mut [u8], at: usize, v: u64) {
        b[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
}
