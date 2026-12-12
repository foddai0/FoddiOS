//! SMB 3 key derivation ([MS-SMB2] 3.1.4.2).

use foddi_crypto::hash::{Hmac, Sha256};

/// Label and context of the signing key for dialects 3.0 and 3.0.2.
pub const SIGN_LABEL_30: &[u8] = b"SMB2AESCMAC\0";
pub const SIGN_CONTEXT_30: &[u8] = b"SmbSign\0";
/// Label of the signing key for dialect 3.1.1 (the context is the
/// session's pre-authentication integrity hash).
pub const SIGN_LABEL_311: &[u8] = b"SMBSigningKey\0";

/// Labels and contexts of the AES-CCM keys for dialects 3.0 and 3.0.2:
/// what the client encrypts with ("ServerIn ", with its space) and what
/// the server encrypts with.
pub const CIPHER_LABEL_30: &[u8] = b"SMB2AESCCM\0";
pub const CIPHER_IN_CONTEXT_30: &[u8] = b"ServerIn \0";
pub const CIPHER_OUT_CONTEXT_30: &[u8] = b"ServerOut\0";
/// Labels of the cipher keys for dialect 3.1.1 (client to server, server
/// to client); the context is the pre-authentication integrity hash.
pub const CIPHER_IN_LABEL_311: &[u8] = b"SMBC2SCipherKey\0";
pub const CIPHER_OUT_LABEL_311: &[u8] = b"SMBS2CCipherKey\0";

/// The key derivation function of NIST SP 800-108 in counter mode with
/// HMAC-SHA256, one iteration, a 128-bit result.
pub fn kdf(key: &[u8; 16], label: &[u8], context: &[u8]) -> [u8; 16] {
    let mut mac = Hmac::<Sha256>::new(key);
    mac.update(&1u32.to_be_bytes());
    mac.update(label);
    mac.update(&[0]);
    mac.update(context);
    mac.update(&128u32.to_be_bytes());
    let mut full = [0u8; 32];
    mac.finish(&mut full);
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_key_30() {
        // Session and signing key of the SMB 3.0 example in Microsoft's
        // "SMB 2 and SMB 3 security in Windows 10" article.
        let session = [
            0x7c, 0xd4, 0x51, 0x82, 0x5d, 0x04, 0x50, 0xd2, 0x35, 0x42, 0x4e, 0x44, 0xba, 0x6e,
            0x78, 0xcc,
        ];
        let signing = [
            0x0b, 0x7e, 0x9c, 0x5c, 0xac, 0x36, 0xc0, 0xf6, 0xea, 0x9a, 0xb2, 0x75, 0x29, 0x8c,
            0xed, 0xce,
        ];
        assert_eq!(kdf(&session, SIGN_LABEL_30, SIGN_CONTEXT_30), signing);
    }

    #[test]
    fn cipher_keys_30() {
        // The SMB 3.0 encryption example of the same article.
        let session = [
            0xb4, 0x54, 0x67, 0x71, 0xb5, 0x15, 0xf7, 0x66, 0xa8, 0x67, 0x35, 0x53, 0x2d, 0xd6,
            0xc4, 0xf0,
        ];
        let client_encrypts = [
            0x26, 0x1b, 0x72, 0x35, 0x05, 0x58, 0xf2, 0xe9, 0xdc, 0xf6, 0x13, 0x07, 0x03, 0x83,
            0xed, 0xbf,
        ];
        let client_decrypts = [
            0x8f, 0xe2, 0xb5, 0x7e, 0xc3, 0x4d, 0x2d, 0xb5, 0xb1, 0xa9, 0x72, 0x7f, 0x52, 0x6b,
            0xbd, 0xb5,
        ];
        assert_eq!(kdf(&session, CIPHER_LABEL_30, CIPHER_IN_CONTEXT_30), client_encrypts);
        assert_eq!(kdf(&session, CIPHER_LABEL_30, CIPHER_OUT_CONTEXT_30), client_decrypts);
    }
}
