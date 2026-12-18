# ADR-0063: Remote desktop with several screens (RDP-compatible server)

- Status: accepted (2026-12-18; asked by Valerio, milestone S8)

## Context
Valerio will install FoddiOS on a server (the Dell PowerEdge R710 of ADR-0037) that has no monitor attached: he reaches his servers with a remote desktop from his Windows PC. He asked for a "very powerful" remote desktop, for an estimate and a day-by-day plan worked through without stopping, and above all for **several screens**: his PC has three monitors, and a remote session that opens on one of them is not enough. He wants all three to be FoddiOS screens, with windows moving from one to the other, as on a PC with three monitors of its own. He also asked whether a client of our own has to be written for Windows.

What FoddiOS already has: a display server that drives up to 5 outputs in one desktop coordinate space, with outputs provided by a GPU driver over a small protocol (ADR-0009); listening TCP sockets and a firewall in `netd` (ADR-0020, ADR-0021); a TLS 1.3 server and self-signed P-256 certificates (ADR-0027); NTLMv2 and SPNEGO from the SMB server (`libc/smb`); keyboard layouts including Italian (ADR-0041); a text clipboard in the display server.

## Decision

### An RDP-compatible server, no client of our own
FoddiOS gets a server that speaks the Remote Desktop Protocol as Microsoft publishes it in its Open Specifications. The client is the Remote Desktop Connection program that comes with Windows (`mstsc`), so **nothing is installed on the PC**. The same server is reachable from the RDP clients of macOS, iOS, Android and Linux (FreeRDP, Remmina).

A client of our own is **not needed** and is not planned: `mstsc` already does several monitors ("Use all my monitors", `mstsc /multimon`, or `selectedmonitors` in a `.rdp` file to pick some of them), resizing during a session, clipboard and sound. A FoddiOS *client* app (to reach other computers from FoddiOS) is a separate, later idea and not part of this milestone.

The server is written from scratch from the specifications, like the SMB and NFS servers. No code from FreeRDP, xrdp, rdesktop or any other implementation is read or copied; FreeRDP is used only as a test client, as a program we run. The specifications used:

| Specification | What for |
|---|---|
| ITU-T X.224, T.125 (MCS), T.124 (GCC), as profiled by MS-RDPBCGR | Connection sequence |
| MS-RDPBCGR | Basic connectivity, capabilities, input, fast-path output, monitor layout |
| MS-CSSP, MS-NLMP, MS-SPNG | Network Level Authentication (CredSSP with NTLMv2) |
| MS-RDPEDYC | Dynamic virtual channels |
| MS-RDPEGFX | Graphics pipeline (surfaces mapped to monitors, caches, codecs) |
| MS-RDPRFX, MS-RDPNSC | RemoteFX and NSCodec image compression |
| MS-RDPEDISP | Display control: the client changes its monitor layout during the session |
| MS-RDPECLIP | Clipboard |
| MS-RDPEA (later) | Sound, once FoddiOS has an audio server (A7) |

### Several screens: one FoddiOS output per client monitor
This is the centre of the design. An RDP client that uses several monitors sends the list of them (position, size, which one is primary, scale) in its first data blocks (`TS_UD_CS_MONITOR`, `TS_UD_CS_MONITOR_EX`) and again whenever the layout changes (MS-RDPEDISP).

- A new server, `rdpd`, registers with the display server as a **remote GPU**: a provider of outputs that exist only in memory. For each monitor of the client it offers one output of the same size, and the display server arranges them at the positions the client gave. FoddiOS then has N screens exactly as with N real monitors: the taskbar on the primary one, a wallpaper on each, windows dragged or maximized on any of them, the pointer crossing their edges (all of this is M13 code, unchanged).
- The display protocol grows three things (documented in `docs/abi/display.md`): a second GPU slot for the remote provider with `GPU_CHANGED` (the provider's outputs were added, removed or resized: ask again), layouts given by the provider (positions and primary) instead of left to right, and absolute pointer input (`INPUT_POINTER`), since a remote client sends positions, not movements.
- While a remote session is connected the desktop lives on the remote outputs. A machine with real screens shows a "in use remotely" lock screen on them and takes the desktop back when the session ends (the same rule as Windows; two people never look at one session). A machine without screens (FoddiOS Server on the R710) has no outputs at all until a client connects.
- Changes during the session (a monitor added or removed, the client window resized, another resolution) arrive through MS-RDPEDISP: `rdpd` resizes its outputs, the display server sends `OutputsChanged`, windows that were on a removed screen move to the nearest one, and the client is told the new layout (`RDPGFX_RESET_GRAPHICS`, or a deactivation-reactivation sequence without the graphics pipeline).
- Limits of the first version: 5 screens (the display server's `MAX_OUTPUTS`; the specification allows 16, raising ours is a later step), monitors must touch (a layout with gaps is closed up), one session at a time, the session of the one desktop user.

### Pictures
Three steps, each a working system:
1. **Fast-path bitmap updates** (MS-RDPBCGR): changed rectangles, uncompressed then with the interleaved RLE codec. Every client understands them; enough for a LAN.
2. **Graphics pipeline** (MS-RDPEGFX over a dynamic channel): one surface per monitor, `RDPGFX_MAP_SURFACE_TO_OUTPUT`, frame acknowledgements for flow control so a slow link drops frames instead of lagging, solid fills and surface-to-surface copies for scrolling and window moves, the planar codec for lossless tiles.
3. **RemoteFX codec** (MS-RDPRFX: DWT, quantization, RLGR entropy coding) for photographs, video and slow links; NSCodec as a cheaper fallback.

The pointer is drawn by the client (pointer shape updates), not composed into the picture, so it moves without waiting for a frame. H.264 (AVC420/AVC444) is left out: it is covered by third-party patent pools, a question separate from LEG5. RemoteFX and NSCodec are Microsoft's own codecs and fall under LEG5.

### Security
- **Off by default.** A switch "Remote desktop" in Settings (and in the server console and web panel for machines without a screen), stored like the sharing switch of ADR-0051. With it off nothing listens.
- **Only encrypted and authenticated connections.** TLS with Network Level Authentication (CredSSP, MS-CSSP): the user proves their password before any screen exists. Standard RDP Security (RC4) is never offered; plain TLS without NLA is refused. The password is checked with NTLMv2 against the FoddiOS user account; Kerberos is not available (no domain).
- **TLS.** The TLS 1.3 server of ADR-0027 with the machine's self-signed P-256 certificate (the client shows its usual "identity cannot be verified" question once, with the fingerprint that Settings also shows). A TLS 1.2 server (ECDHE with AES-GCM, extended master secret) is added because older clients, Windows 10 among them as far as we know (to be verified on day 13), do not offer TLS 1.3.
- **Firewall.** Turning the switch on adds a rule for TCP 3389 scoped to the local network; exposing it to the internet is never done automatically, and Settings says to use a VPN instead.
- **Abuse.** Failed sign-ins are delayed and limited per address, reported as events (A1) and shown by the Security Center (A4); every session start and end is logged. These records hold the client's IP address and user name, stay on the machine, follow the journal's 14-day retention, and reach Anthropic only if the user has turned Claude on and asks it about them, as the first-send notice says. All parsing is bounds-checked, sizes from the client are capped, and the parsers are fuzzed on the host.

### Input, keyboard, clipboard
- Keyboard: scancodes (fast-path input) go through the same layout tables as the PS/2 driver (`libc/keymap`); the session starts with the layout the client announces (`keyboardLayout`, 0x0410 = Italian) unless the user chose one in Settings. Unicode key events are accepted too (phones, on-screen keyboards). Lock keys are synchronized.
- Mouse: absolute positions across all monitors, three buttons, wheel.
- Clipboard: text both ways (MS-RDPECLIP, `CF_UNICODETEXT`); the display server gains a "clipboard changed" event. Files and pictures later.

### Where the code goes
- `libc/rdp` (`foddi-rdp`): every packet format and state machine, no I/O, tested on the host against the byte examples printed in the specifications (each example cites its section) and against captures of our own sessions.
- `libc/ntlm`: NTLM and SPNEGO move out of `libc/smb` so `smbd` and `rdpd` share them.
- `libc/tls`: TLS 1.2 server.
- `userland/servers/rdpd`: sockets, TLS, sessions, the remote GPU, encoders.
- `tools/rdp-check.py`: a scripted test client written for the gate (three monitors, input, clipboard, a resize), plus `xfreerdp /multimon` under a virtual X server with several screens as an interoperability check in `make test`. `mstsc` itself is tried on Valerio's PC against FoddiOS in QEMU and on the R710.

## Plan (14 working days, one pull request per day or pair of days)

| Day | Work | Checked by |
|---|---|---|
| 1 | `libc/rdp`: TPKT, X.224, negotiation, MCS, GCC blocks incl. monitor blocks, the licensing PDU of the connection sequence (status "no licence required"), capability exchange, finalization. `rdpd` over TLS; one screen, uncompressed fast-path bitmaps; settings switch file | `rdp-check.py` connects and reads the desktop picture |
| 2 | Input: fast-path keyboard (layouts, lock keys, Unicode), absolute pointer (`INPUT_POINTER`), wheel; client-side pointer shapes | The test types a name and clicks a button remotely |
| 3 | **Several screens (1)**: remote GPU slot in the display server, outputs created from the client's monitor list, monitor layout PDU, headless start (no local outputs) | Three monitors in the test client give three FoddiOS screens; a window dragged to the third appears in its picture |
| 4 | **Several screens (2)**: local screens locked during a session and restored after; reconnect with another layout; windows rescued from removed screens; arrangement saved per client layout | Reconnecting with two monitors keeps every window reachable |
| 5 | NLA: `libc/ntlm` split out, CredSSP server (versions 2–6, public key binding), sign-in against the user account, delays and limits, events | Wrong password refused before any picture; `xfreerdp` with NLA connects |
| 6 | TLS 1.2 server in `libc/tls` (for Windows 10 clients); certificate fingerprint in Settings | `openssl s_client -tls1_2` and the test client complete a session |
| 7 | Settings page "Remote desktop" (switch, address, fingerprint, who is connected, disconnect), firewall rule, server console and web panel switch; EN and IT strings | UI test turns it on; a fresh disk listens on nothing |
| 8 | Dynamic channels (MS-RDPEDYC) and **MS-RDPEDISP**: live resize, monitors added and removed during a session | The test client sends a new layout and receives pictures of the new size |
| 9 | MS-RDPEGFX (1): capabilities, surfaces per monitor, uncompressed and planar tiles, frame acknowledgement and flow control | `xfreerdp /gfx /multimon` shows three screens |
| 10 | MS-RDPEGFX (2): solid fill, surface-to-surface for scrolling and window moves, tile cache, damage coalescing, bitrate measured | Frame rate and bytes per second logged by the test; a scrolled page costs under a tenth of step 1 |
| 11 | RemoteFX codec (DWT, quantization, RLGR1/3), NSCodec fallback | Host tests decode our tiles with an independent decoder written for the tests; picture checks in the gate |
| 12 | Clipboard (MS-RDPECLIP), text both ways; "clipboard changed" event | Text copied in the test client is pasted in FoddiOS and back |
| 13 | Hardening: fuzzing of every parser on the host, timeouts, memory caps, idle disconnect, auto-reconnect cookie, security review; `mstsc` trial on Valerio's PC with three monitors | No panic in a fuzz run of an hour; findings fixed |
| 14 | FoddiOS Server on the R710 without a monitor: start with no outputs, turn on from the console or web panel; documentation (`docs/REMOTE-DESKTOP.md`, user guide EN/IT); website and release image only after LEG5 is closed | A `develop` image reached from Windows with nothing attached to the server |

After day 14, as follow-ups: sound (MS-RDPEA) once A7 exists, files and pictures in the clipboard, more than 5 screens, HiDPI scale factors, UDP transport (MS-RDPEUDP), several users with their own sessions.

## Alternatives
- *VNC (RFB)*: simple, but Windows has no client built in, monitors are one picture stretched across a single window, and its basic password authentication is weak. It would not meet the request.
- *A protocol and Windows client of our own*: months of work on the client alone (capture of the monitors' layout, full-screen windows per monitor, installer, signing), for less than `mstsc` already gives.
- *A web client (remote desktop in the browser)*: no installation either, but a browser cannot open one full-screen window per monitor without a prompt per screen, and keyboard shortcuts are taken by the browser. Possible later for a quick look from a phone.
- *Composing one big desktop and letting the client cut it*: works for step 1 but windows would maximize across all monitors; real outputs per monitor is what makes it feel like a PC with three screens.

## Consequences
- **Names.** FoddiOS says "Remote desktop" and "RDP-compatible"; it never uses Microsoft's product names or logos as its own, and documentation that mentions Windows, Remote Desktop Connection or `mstsc` does so only to say what it works with. User-facing text never uses "RemoteFX" or "Remote Desktop Connection" as feature names; `docs/REMOTE-DESKTOP.md` repeats the README's trademark statement.
- **Patents: to be confirmed before a release that ships this (BACKLOG LEG5).** Microsoft publishes these specifications for implementers, and each one carries a notice that patents may apply and that rights come either from one of Microsoft's patent promises, where the specification is on that promise's list, or from a licence. Checked on 2026-12-18: the Open Specifications Promise list names no RDP document, and the Community Promise list names only ITU X.224. Microsoft runs a separate RDP licensing programme and has said that RDP implementers need a patent licence. Microsoft also publishes a Patent Pledge for Open Source Developers (Interoperability Principles) for non-commercial open-source projects; whether it covers these documents must be read from Microsoft's Patent and Program Map. That pledge would not extend to anyone distributing FoddiOS commercially, and the MIT licence grants no Microsoft patent rights. Independent open-source RDP servers have existed for many years, but that is not a grant of rights. Until LEG5 is closed the feature stays off by default and out of release images and of the website; Valerio decides how far the code goes meanwhile, and the question may need a lawyer or a written answer from Microsoft.
- The display server no longer assumes that outputs exist from boot or last for ever; programs already handle `OutputsChanged`.
- A listening service that grants a full desktop is the most sensitive one FoddiOS has: NLA-only, off by default, local network only, and counted in the security score (ADR-0044).
- `make test` needs FreeRDP and a virtual X server in the build container (`freerdp3-x11`, `xvfb`), as test tools only: nothing of them is shipped (FreeRDP is under the Apache 2.0 licence; if the container image is ever published it carries FreeRDP's notices).
- Sound is not in the first version.
