# ADR-0063: FoddiOS Remote Desktop, our own protocol with several screens

- Status: accepted (2026-12-18; asked by Valerio, milestone S8). It replaces the first draft of this ADR, written the same night, which planned an RDP-compatible server; that draft was never merged.

## Context
Valerio will install FoddiOS on a server (the Dell PowerEdge R710 of ADR-0037) that has no monitor attached, and he reaches his servers with a remote desktop from his Windows PC. He asked for a "very powerful" remote desktop and above all for **several screens**: his PC has three monitors, and all three must be FoddiOS screens, with windows moving from one to the other as on a PC with three monitors of its own.

The first draft chose Microsoft's Remote Desktop Protocol, so that the client built into Windows could be used. The legal review of that draft found that none of the RDP documents is on the list of Microsoft's patent promises, and that Microsoft has said that RDP implementers need a patent licence. Valerio then decided (2026-12-18): **no RDP; FoddiOS gets a remote desktop of its own, designed from scratch, with our own client for Windows and for FoddiOS**, built only on techniques that are free to use. He also saw an opportunity in it: the free alternative everyone knows, VNC, is old, and a modern free protocol is worth having. He asked for it to be done thoroughly, even if it takes days.

What FoddiOS already has: a display server that drives up to 5 outputs in one desktop coordinate space (ADR-0009); listening TCP sockets and a firewall in `netd` (ADR-0020, ADR-0021); a TLS 1.3 server and self-signed P-256 certificates (ADR-0027); cryptography written from the standards (`libc/crypto`); keyboard layouts including Italian (ADR-0041); a text clipboard in the display server. During the first night's work the display server also learned **remote screens** (screens that exist only in memory, one per monitor of a client, with a shared list of changed rectangles and absolute pointer input); a boot test with a scripted client with three monitors got three FoddiOS screens and their pictures. That part does not depend on any protocol and is kept.

## Decision

### Our own protocol: FoddiOS Remote Desktop (FRD)
A protocol designed for this project, documented in the repository (`docs/abi/frd.md`) so that anyone can write a client or a server, with a version number and capability negotiation from the first message. Nothing in it is taken from RDP: no message formats, no codecs, no document of Microsoft's is used as a reference from now on, and the code written from them during the first night is not merged.

**The rule for what goes in**: every technique is either our own straightforward engineering, or published more than 20 years ago (so that any patent on it has expired), or published by its owners for royalty-free use. Each technique and its source is listed in `docs/abi/frd.md`, so the origin of every part can be checked.

**Transport and framing.** One TLS 1.3 connection over TCP (the server of ADR-0027; port chosen on day 1 from the unassigned ones, the same number in the firewall rule). Inside it, messages are `type: u8, channel: u8, length: u32, body`, little endian, with lengths capped per type. Channels separate control, each screen's pictures, input, the pointer, the clipboard and, later, sound and files, so that a large picture never delays a key press: the sender interleaves channels in chunks. A UDP transport for bad links is a later study, not part of this plan.

**Trust and sign-in.** Like SSH: the first time a client connects it shows the server's key fingerprint (Settings on the server shows the same) and remembers it; a different key later is refused with a clear warning. The user then signs in with the FoddiOS account name and password, sent inside TLS and checked against the account's salted hash, with a delay that grows per address after failures and a limit of attempts. A later step replaces the password message by a password-authenticated key exchange (SPAKE2, RFC 9382, or OPAQUE) so that the password never leaves the client; the protocol reserves the message for it.

**Several screens: one FoddiOS output per client monitor.** After sign-in the client sends its monitor list: position, size in pixels, scale factor, which one is primary. The server (`remoted`) gives the display server one remote screen per monitor, at the same positions. FoddiOS then has N screens exactly as with N real monitors: the taskbar on the primary one, a wallpaper on each, windows dragged or maximized on any of them, the pointer crossing their edges (M13 code, unchanged). The client opens one borderless full-screen window per monitor, or one ordinary resizable window when the user prefers; it sends a new list whenever a monitor is added or removed, the resolution changes or its window is resized, and the server rearranges the screens while the session continues. Windows left on a removed screen move to the nearest one. While a session is connected, a machine with real screens shows a "in use remotely" lock on them and takes the desktop back when the session ends; a machine without screens has no outputs until a client connects. First version: up to 5 screens (the display server's limit, to be raised), one session at a time.

**Pictures: a codec of our own for desktops.** Desktop pictures are mostly flat colours, text and things that move as a block, so the codec is built for that, in four layers, each a working system:
1. *Changed rectangles* from the display server, cut into tiles of 64 x 64 pixels, each compared with what the client already has (a hash per tile), so only tiles that really changed are sent.
2. *Per tile, the cheapest of*: one colour; a palette of up to 16 colours with run lengths (text, icons, window frames); raw pixels through a general lossless compressor. The compressor is LZ77 with Huffman coding in the DEFLATE format (RFC 1951, published 1996, our own implementation); run-length and palette coding of tiles are in the public RFB documentation since the 1990s.
3. *Motion as copies*: when a window moves or a page scrolls, the server already knows it from the display server (a surface moved) or finds it by matching tile hashes at an offset, and sends "copy this rectangle from there", a technique of RFB (CopyRect, 1998).
4. *Photographs and video*: tiles whose content is photographic are sent lossy first, as baseline DCT pictures (the method of ITU-T T.81 "JPEG", 1992, with Huffman coding; our own encoder and decoder), and refined to lossless when the area stops changing, so text is never left blurry. A modern royalty-free video codec (AV1, with its patent licence from the Alliance for Open Media) is studied afterwards for full-screen video; writing an encoder for it is a project of its own and not needed for a desktop to feel fast.

Flow control is the client's: it acknowledges frames, and the server keeps at most two frames in flight per screen and always sends the newest picture, so a slow link drops frames instead of falling behind. The pointer is drawn by the client from shapes the server sends, so it moves without waiting for a picture.

**Input.** Keys travel as positions (USB HID usages, the public USB table that `libc/keymap` already uses) with press and release, so the server's layout decides the character, plus a "text" message for characters without a key (phones, input methods). The session starts with the client's layout when the server has it (Italian included). Pointer positions are absolute per screen; buttons, vertical and horizontal wheel. The client catches the system keys (the Windows key, Alt+Tab) while its window is active, with a visible way out.

**Clipboard, sound, files.** Text clipboard both ways in the first version; the display server gains a "clipboard changed" event. Pictures and files in the clipboard, a file transfer panel and sound (once FoddiOS has an audio server, A7) are reserved channels and follow-ups.

**Security.** Off by default: a switch "Remote desktop" in Settings, in the server console and in the web panel, stored like the sharing switch of ADR-0051; with it off nothing listens. Turning it on adds a firewall rule scoped to the local network; exposing it to the internet is never automatic, and Settings says to use a VPN. No session without TLS and sign-in. Failed sign-ins are reported as events (A1) and shown by the Security Center (A4); every session start and end is logged. These records hold the client's IP address and user name, stay on the machine, follow the journal's 14-day retention, and reach Anthropic only if the user has turned Claude on and asks it about them, as the first-send notice says. All parsing is bounds-checked, sizes are capped, and the parsers are fuzzed on the host.

### The clients
One client core, three shells.

- `libc/frd` (`foddi-frd`): the protocol and the codec, `no_std`, no I/O, used by the server and by every client, tested on the host (round trips of every message and every tile coder, corrupted input, fuzzing).
- `clients/core`: the session logic of a client (connect, trust, sign in, monitors, decode, input), portable Rust on top of `foddi-frd` and `foddi-tls`.
- **FoddiOS Remote for Windows** (`clients/windows`): a native program in Rust on the Win32 API through the `windows-sys` bindings (MIT/Apache-2.0, declarations only). One window per monitor or one resizable window, per-monitor DPI awareness, the connection screen with saved servers and fingerprints, the toolbar at the top edge in full screen (disconnect, switch to a window, send Ctrl+Alt+Del), clipboard, system keys. A single `.exe` with nothing to install, cross-built in the project's container with the MinGW-w64 toolchain already there, downloadable from the releases and from the server's own web panel. English and Italian.
- **Remote** app for FoddiOS (`userland/apps/remote`): the same core on the FoddiOS toolkit, so one FoddiOS reaches another.
- `clients/headless`: the core with no window, for the gate: it connects with three monitors, saves pictures, types and clicks from a script. `tools/frd-check.py`, a second, independent client in Python, checks the server from the documentation alone.

The server is `userland/servers/remoted` (sockets, TLS, sign-in, sessions, remote screens, encoder).

## Plan (20 working days, one pull request per day or pair of days)

| Day | Work | Checked by |
|---|---|---|
| 1 | Remote screens in the display server brought over (already written and booted): `REMOTE_*`, the damage ring, `INPUT_POINTER`; documented in `docs/abi/display.md`. `docs/abi/frd.md`: framing, channels, version and capability negotiation, the technique list with sources | A test program gets three remote screens and their pictures |
| 2 | `libc/frd`: messages (hello, trust, sign-in, monitors, input, pointer, frames, acknowledgements), host tests. `remoted` with TLS, a fixed test account, raw tiles; `tools/frd-check.py` | The Python client with three monitors receives three FoddiOS screens |
| 3 | Sign-in against the user account (salted hash), delays and limits, events; server key kept on the disk, fingerprint | Wrong password refused before any picture; a changed key detected |
| 4 | Input end to end: keys as positions with layouts and lock keys, text, absolute pointer, wheel; pointer shapes sent to the client | The test types a name in Italian and clicks a button remotely |
| 5 | Codec layer 1 and 2: tile hashes, solid and palette tiles, our DEFLATE compressor and decompressor (host tests against `zlib` as a reference decoder) | Bytes per typical desktop frame under a tenth of raw |
| 6 | Codec layer 3: copies for window moves and scrolling; frame acknowledgement and flow control | Dragging a window costs a few kilobytes per frame |
| 7 | `clients/core` and `clients/headless`; the gate uses it with three monitors | Headless client saves pictures equal to the server's screens, pixel for pixel |
| 8–9 | **Windows client (1)**: window, drawing, keyboard and mouse, one resizable window; connection screen with fingerprint trust and sign-in | Valerio's PC shows the FoddiOS desktop of a virtual machine in a window |
| 10–11 | **Windows client (2)**: full screen on all monitors or chosen ones, one FoddiOS screen per monitor, DPI, toolbar, system keys | Three monitors on Valerio's PC are three FoddiOS screens; a window is dragged across them |
| 12 | Live changes: monitors added or removed, resolution changes, window resize, reconnect with another layout; windows rescued from removed screens; local screens locked during a session | The test client changes its layout five ways during one session |
| 13 | Clipboard text both ways; "clipboard changed" event | Text copied in Windows is pasted in FoddiOS and back |
| 14 | Settings page "Remote desktop" (switch, address, fingerprint, who is connected, disconnect), firewall rule, server console and web panel switch and client download; EN and IT | UI test turns it on; a fresh disk listens on nothing |
| 15 | Codec layer 4: lossy DCT tiles with lossless refinement, content detection | A photo slideshow at a tenth of the lossless size, text still exact |
| 16 | FoddiOS **Remote** app | One virtual machine controls another in the gate |
| 17 | FoddiOS Server on the R710 without a monitor: start with no outputs, turn on from the console or web panel | A server image with nothing attached reached from Windows |
| 18 | Hardening: fuzzing of every parser and decoder, timeouts, memory caps, idle disconnect, reconnect after a network drop, security review | No panic in a fuzz run of an hour; findings fixed |
| 19 | Performance: measurements on a LAN and on a limited link, encoder tuning, latency from key to picture | Numbers in `docs/REMOTE-DESKTOP.md` |
| 20 | Documentation (`docs/REMOTE-DESKTOP.md`, user guide EN/IT, the protocol document complete), website, release notes | A person who never saw it connects by following the guide |

Follow-ups after day 20: password-authenticated key exchange, sound, files and pictures in the clipboard, file transfer, more than 5 screens, several users with their own sessions, a UDP transport, AV1 for video, clients for macOS, Linux and phones (the core is portable), a web client.

## Alternatives
- *RDP (the first draft)*: nothing to install on Windows, but Microsoft has said implementers need a patent licence. Dropped by Valerio's decision.
- *VNC (the RFB protocol)*: free and documented, but old: one picture for all monitors in most clients, weak basic authentication, no encryption in the base protocol, extensions that differ from one implementation to the next. We keep what it proved (tiles, run lengths, copies), which is also why those techniques are safe to use.
- *SPICE, or other existing free protocols and their clients*: capable, but designed around virtual machine hosts, and adopting one means porting or re-implementing a large stack we do not control; the project's rule is to write its own.
- *A web client only*: nothing to install, but a browser cannot open one full-screen window per monitor without a prompt per screen and keeps many keyboard shortcuts for itself. Possible later for a quick look from a phone.
- *Starting with a modern video codec*: best for video, but an encoder written from scratch is months of work and text on a desktop is better served lossless.

## Consequences
- **A client has to be installed on Windows**, and until it is signed with a code-signing certificate Windows shows a warning when it is first started. A certificate costs money and needs Valerio's identity: BACKLOG LEG5. The documentation says how to check the download's SHA-256 meanwhile.
- **Patents.** Designing our own protocol removes the dependence on Microsoft's RDP patents; it is not a guarantee that no patent of anyone applies, which nobody can give for any software. The rule above (own engineering, or older than 20 years, or published royalty-free, each with its source written down) is how the risk is kept low, and the legal reviewer checks every pull request against it. No RDP document is consulted for this work.
- **Names.** The feature is "Remote desktop" and the client "FoddiOS Remote"; documentation mentions Windows only to say where the client runs, and repeats the README's trademark statement.
- The display server no longer assumes that outputs exist from boot or last for ever; programs already handle `OutputsChanged`.
- A listening service that grants a full desktop is the most sensitive one FoddiOS has: off by default, local network only, TLS and sign-in always, counted in the security score (ADR-0044).
- The repository gains host programs (`clients/`), built and tested by the gate; the Windows client is cross-built there and tried on a real Windows by hand, since the gate has no Windows.
- Sound is not in the first version.
