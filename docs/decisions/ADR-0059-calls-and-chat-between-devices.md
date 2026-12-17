# ADR-0059: Calls and chat between devices

- Status: accepted (2026-12-17; milestone A11, asked by Valerio)

## Context
Valerio asked for a communication system of our own, built into FoddiOS, with the features people know from team chat and meeting apps: chat, and audio and video calls between several devices. He asked whether Microsoft Teams has a public repository to learn from.

It does not. Teams is a closed product: Microsoft publishes SDKs and APIs for building apps, bots and tabs *inside* Teams (the Teams JavaScript library, the Teams SDK, Microsoft Graph) and the documentation for them, but not the client, the servers or the protocols between them. Those APIs need a Microsoft 365 tenant and account, so they cannot be the base of a system that works without one. "Teams" is also a Microsoft trademark, so FoddiOS will not use the name for its own app.

The open building blocks, studied for this decision (specifications only; FoddiOS writes its own code, CLAUDE.md):

| Building block | What it is | Licence of the specification / reference code | Fit for FoddiOS |
|---|---|---|---|
| Noise Protocol Framework (rev. 34) | Handshakes from Diffie-Hellman, a hash and an AEAD; used by WireGuard and WhatsApp | Specification in the public domain | Small, uses only primitives `foddi-crypto` already has (X25519, SHA-256, ChaCha20-Poly1305) |
| Matrix | Open, federated chat and signalling standard; end-to-end encryption with Olm/Megolm, MLS in progress | Specification under Apache-2.0 | Good for chat with people on other systems through a server the user chooses; large client-server API |
| XMPP | Older federated messaging standard (IETF RFC 6120 ff.) | IETF RFCs | Similar role to Matrix, fewer modern clients |
| SIP + RTP/SRTP | The telephone-network way to set up calls (RFC 3261, 3550, 3711) | IETF RFCs | Needed to ring ordinary phones and office PBXs |
| WebRTC | Browser calls: ICE (RFC 8445), STUN (RFC 8489), TURN (RFC 8656), DTLS-SRTP (RFC 5764), data channels (RFC 8831) | IETF RFCs and W3C | Needed to talk to browsers; many layers (DTLS, SCTP) |
| Jitsi Meet / Jitsi Videobridge | Open-source meeting app and selective forwarding unit (SFU) | Apache-2.0 code (Java, JavaScript) | A model of how an SFU works; not portable to FoddiOS (we do not copy code, and it needs a JVM and a browser) |
| Signal protocol (X3DH, Double Ratchet) | Asynchronous end-to-end encryption for messengers | Public specifications; the reference library libsignal is AGPL-3.0 | The ideas (forward secrecy for offline messages) matter for step 3; the code cannot be used |
| MLS (RFC 9420) | End-to-end encryption for groups | IETF RFC | For group chats and group calls, later |
| Opus (RFC 6716) | The standard voice/music codec of WebRTC | BSD-licensed reference code, royalty-free patent licences from the contributors | Main voice codec, written from the RFC |
| G.711 (ITU-T) | Telephone codec (64 kbit/s) | ITU-T recommendation; patents long expired | Trivial; first codec and SIP interoperability |

## Decision
- **A native FoddiOS protocol first, standards for the outside world later.** Two FoddiOS devices talk to each other directly with a small protocol of our own ("FoddiOS Talk"), so the first working version needs no server, no account and no third party. Interoperability (Matrix for chat, SIP for phones, WebRTC for browsers) comes as separate steps on top of the same apps.
- **Every session is end-to-end encrypted and mutually authenticated with Noise XX.** `Noise_XX_25519_ChaChaPoly_SHA256` with the prologue `FoddiOS talk 1`, over TCP port 47470, one two-byte length before each Noise message. Each device has a long-term X25519 key made from the kernel's random number generator on first use and kept in `FoddiOS/talk/identity`; the private key never leaves the device. The library is `libc/talk` (`foddi-talk`), free of I/O and tested on the host, including the published Cacophony test vector for this exact protocol.
- **People are keys, checked with a safety code.** A contact is a device's public key with the name the user gave it (`FoddiOS/talk/contacts`). A new key is trusted on first contact; the app shows a 20-digit safety code, computed from both keys and stable for as long as neither changes, which the two people compare to rule out someone in the middle (like Signal's safety numbers). If a known contact's device shows a different key, the app says so clearly and does not silently accept it.
- **Messages.** Inside the session: `Hello` (display name), `Text` (random id, sender's time, up to 4000 bytes of UTF-8), `Delivered`, `Bye`. Kinds from 16 on are kept for call signalling. Unknown kinds are ignored, so newer devices can add features. History is stored only on the two devices.
- **Reaching the other device.** Step 2 works on the local network (typed address, then DNS-SD service `_foddios-talk._tcp` over mDNS, which the home network work of A5 already speaks). Over the internet, step 3 adds a **relay chosen and run by the user**, never one run by the project: a small service on a FoddiOS server or NAS (Server/NAS track) that only forwards the already encrypted Noise frames and keeps undelivered ones for a while, so it never sees the content. This follows Valerio's principle that users decide where their data goes. Matrix, on a homeserver the user chooses, is the step that reaches people on other systems.
- **Calls after sound (A7).** Signalling travels inside the Noise session (kinds 16+: offer, answer, ringing, hang-up, network candidates). Audio goes over UDP as RTP packets (RFC 3550) encrypted with keys derived from the session's handshake hash, so a call is as private as the chat. NAT traversal uses STUN and, when a direct path fails, the user's relay (TURN-like). Codecs: G.711 first (simple, and what SIP phones speak), then Opus written from RFC 6716. Video (camera driver, VP8 or AV1 written from their specifications) and screen sharing come after voice. Group calls start as a mesh of up to four devices; larger ones need a forwarding unit (SFU) on a FoddiOS server, and group encryption with MLS.
- **Claude.** Claude gets tools to look up contacts, start a call and send a message ("Call Mario", "Tell Anna I'm late"). Sending a message or starting a call speaks to another person, so it always asks for confirmation, also with "Full control" on (ADR-0012). Chats are not sent to Claude unless the user asks Claude about a chat; the privacy rules of ADR-0042 apply.
- **Names.** The app is called "Messages" / "Messaggi" in the interface, and the call screen "Calls" / "Chiamate". No other company's product names, logos or sounds are used.

## Steps (A11)
1. **Protocol library** (`libc/talk`): Noise XX handshake and transport, framing, messages, safety code, contact list format; host tests with the Cacophony vector. *(This ADR.)*
2. **Chat on the local network**: a `talkd` service (identity key, listening socket, contacts, history on the disk, the session loop) and the Messages app (contacts, conversation, add a contact by address, safety code screen, unread badge, notifications); the boot test chats with an independent Python implementation on the host.
3. **Discovery and the internet**: DNS-SD on the local network; the user's own relay service on the Server/NAS track; messages kept while the other device is offline, with forward secrecy for them (a ratchet in the spirit of the Signal specifications).
4. **Voice calls** (needs A7): signalling, encrypted RTP over UDP, G.711 then Opus, ring tone, call window, mute, Claude's "Call Mario".
5. **Video, screen sharing and group calls**: camera support, video codec, mesh calls, an SFU on the server track, MLS for groups.
6. **Interoperability**: a Matrix client (chat with people on other systems through the user's homeserver), a SIP client (phones and PBXs), WebRTC (calls with browsers).

## Alternatives
- *Teams itself*: no public client, server or protocol; its APIs need Microsoft accounts and only extend Teams.
- *Matrix as the only protocol from the start*: it needs a homeserver before two devices can say hello, and its client-server API, federation and Olm/Megolm are a large first step. It stays the way to reach other systems (step 6).
- *SIP for everything*: SIP was made for telephony; chat, presence and media encryption are add-ons that phones rarely support. It stays for phones.
- *WebRTC for everything*: DTLS, SCTP and ICE are many layers before the first message. Its pieces (ICE, STUN, SRTP-style media) are used where they help, and full WebRTC comes for browser calls.
- *TLS 1.3 with self-signed certificates between devices*: possible with `libc/tls`, but certificate handling adds nothing when both sides identify each other by a raw key, and the TLS server side is newer code. Noise XX does exactly the job in a few hundred lines.
- *A central FoddiOS server*: it would make the project a provider of a communications service, with the obligations that come with it, and would hold metadata about who talks to whom. Rejected; users run their own relay if they want one.

## Consequences
- **Privacy (GDPR).** The project runs no server and receives no messages, contacts or metadata; everything stays on the users' devices (and, from step 3, on a relay the user runs, which sees only encrypted frames, sizes, times and addresses). Using FoddiOS to chat with friends and family is a purely personal activity. Someone who runs a relay for other people becomes responsible for that relay's data; the relay's documentation will say so. The other device learns the sender's IP address, as with any direct connection; the app says so.
- **Electronic communications law.** As long as the project offers no service (only software that people run themselves), the provider obligations of the European Electronic Communications Code and of the ePrivacy rules do not fall on the project. If a public relay or directory were ever offered by the project, that must be checked with a lawyer first.
- **Encryption.** The cryptography is written from public standards and published as open source; publicly available open-source encryption software is generally outside the EU dual-use export controls (Regulation (EU) 2021/821, Annex I, Category 5 Part 2 notes). Nothing in the protocol gives anyone else, including the project, a way to read messages.
- **Security.** Trust on first use means the first contact can be intercepted by someone on the path; the safety code is how users close that gap, and the app encourages comparing it. A device's key is only as safe as its disk until disk encryption exists. Messages kept on the disk are not encrypted yet either (the same as other user files today).
- **Testing.** Step 2's boot test needs a second implementation to talk to: a Python script on the host written independently from the Noise specification (with the `cryptography` package), so a shared mistake in both sides is unlikely and the published vector still pins the Rust side.
- Calls wait for sound (A7); until then A11 delivers chat.
