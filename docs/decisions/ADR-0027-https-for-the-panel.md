# ADR-0027: HTTPS for the web administration panel

Status: accepted (2026-12-12)

## Context
The web panel (ADR-0020) carries the administrator's password and the
files of the server over plain HTTP. On a home or office network anybody
on the same network can read that traffic. Servers on such networks have
no public name, so no certificate authority will sign a certificate for
them; FoddiOS already has a TLS 1.3 client (`foddi-tls`) and P-256 and
X25519 key exchange, AES-GCM and ChaCha20-Poly1305 in `foddi-crypto`.

## Decision
- **A TLS 1.3 server in `foddi-tls` without I/O of its own**
  (`tls::server::Server`): the caller moves bytes between the socket and
  the connection and between the connection and the application, so the
  panel's single thread keeps serving up to 8 connections with
  `NET_WAIT`. It shares the client's record protection and key schedule.
  Scope: full TLS 1.3 handshakes, X25519 (preferred) or P-256, ChaCha20-
  Poly1305 (preferred, our AES is constant-time but slower) or
  AES-128-GCM, ALPN http/1.1, key updates, close_notify. No TLS 1.2, no
  HelloRetryRequest, no session tickets, no 0-RTT, no client
  certificates: every current browser and `curl` speak TLS 1.3 with an
  X25519 or P-256 share in their first hello.
- **ECDSA P-256 signatures** for CertificateVerify and the certificate,
  with the deterministic nonce of RFC 6979 (no dependence on the random
  generator for the nonce); constant-time scalar multiplication and
  arithmetic modulo the group order.
- **A self-signed certificate per server.** At its first start the panel
  makes a P-256 key and a certificate (X.509 v3, ten years,
  subjectAltName with the server's IPv4 address and `foddios.local`,
  extKeyUsage serverAuth) and keeps them in `FoddiOS/tls`. A new address
  gets a new certificate with the same key. Browsers warn about a
  self-signed certificate; the panel's overview, the console log and
  `FoddiOS/server` (`secure=`, `fingerprint=`) show its SHA-256
  fingerprint so the user can compare it with the browser's.
- **HTTP stays on port 80, HTTPS listens on 443** (start argument 1 for
  another port). Redirecting HTTP to HTTPS is left for later: it would
  make every first visit start with the certificate warning.

## Alternatives
- A separate TLS terminator process in front of the panel: would need
  loopback TCP in `netd` and a second copy of every byte.
- Let's Encrypt or another ACME authority: needs a public DNS name and
  reachability from the Internet, which a NAS on a home network does not
  have. A user-provided certificate and key can be added later through
  the same `FoddiOS/tls` file.
- TLS 1.2 as well: more code and more ways to get it wrong, for clients
  that no longer exist in practice.

## Firewall
The firewall (ADR-0021) lets TCP 443 in from the local network by default,
next to port 80. A `firewall.conf` saved before this change keeps the
user's own list and does not gain the rule; the user can add it in
Settings.
