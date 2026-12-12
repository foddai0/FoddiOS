//! foddi-tls: a TLS client, TLS 1.3 (RFC 8446) and TLS 1.2 (RFC 5246),
//! with X.509 certificate checks, and a small HTTP/1.1 client on top of
//! it. Written from the RFCs; the cryptography comes from `foddi-crypto`.
//!
//! Choices, on the conservative side: TLS 1.3 preferred, with two cipher
//! suites (TLS_CHACHA20_POLY1305_SHA256, preferred, and
//! TLS_AES_128_GCM_SHA256, which every TLS 1.3 server must support) and
//! two key exchange groups (X25519 and secp256r1, a key share for each in
//! the ClientHello). TLS 1.2 only for servers without 1.3, and only with
//! forward secrecy and AEAD: ECDHE with ECDSA or RSA certificates and
//! ChaCha20-Poly1305 or AES-128-GCM, the extended master secret when the
//! server offers it, downgrade detection. Full handshakes only (no
//! resumption, no 0-RTT, no renegotiation). No heap: the client works in
//! caller-provided buffers.

#![no_std]

pub mod cert;
pub mod der;
pub mod http;
pub mod server;
pub mod tls;
pub mod x509;

/// What went wrong.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The transport (TCP) failed with this error code.
    Io(i64),
    /// The connection closed in the middle of the handshake.
    Closed,
    /// The peer broke the protocol.
    Protocol,
    /// A record failed authentication.
    BadRecord,
    /// The peer sent an alert with this description.
    Alert(u8),
    /// The server chose something we did not offer.
    Unsupported,
    BadCertificate,
    UnsupportedAlgorithm,
    UnsupportedCriticalExtension,
    /// A certificate is not valid now.
    Expired,
    /// The certificate is not for this host name.
    HostMismatch,
    /// No chain to a trusted root.
    UnknownIssuer,
    /// A certificate that signed another is not a CA.
    NotCa,
    /// A signature in the handshake does not verify.
    BadSignature,
    /// A message does not fit in the buffers.
    TooBig,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "network error {e}"),
            Error::Closed => write!(f, "connection closed"),
            Error::Protocol => write!(f, "protocol error"),
            Error::BadRecord => write!(f, "bad record"),
            Error::Alert(a) => write!(f, "alert {a} from the server"),
            Error::Unsupported => write!(f, "server chose unsupported parameters"),
            Error::BadCertificate => write!(f, "malformed certificate"),
            Error::UnsupportedAlgorithm => write!(f, "unsupported certificate algorithm"),
            Error::UnsupportedCriticalExtension => {
                write!(f, "unsupported critical certificate extension")
            }
            Error::Expired => write!(f, "certificate expired or not yet valid"),
            Error::HostMismatch => write!(f, "certificate is for another host"),
            Error::UnknownIssuer => write!(f, "certificate not issued by a trusted authority"),
            Error::NotCa => write!(f, "certificate issuer is not an authority"),
            Error::BadSignature => write!(f, "bad handshake signature"),
            Error::TooBig => write!(f, "message too big"),
        }
    }
}
