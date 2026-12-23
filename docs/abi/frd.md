# FoddiOS Remote Desktop protocol (FRD), draft 0

The protocol between a FoddiOS machine that shares its desktop (the
**server**, `remoted`) and a program that shows it (a **client**:
FoddiOS Remote for Windows, the Remote app of FoddiOS, the test clients).
Design and reasons are in ADR-0063. This document is meant to be enough
to write either side; it is a draft until the first release that ships
the feature, and messages may still change with the version number.

No message format, name or constant here is taken from another remote
desktop protocol; the design is our own. Where a technique was published
by others, the table at the end names the publication. This lowers the
risk; it is not a statement that no patent of anyone applies (ADR-0063).

How to turn it on and connect, what was measured and what is still open:
`docs/REMOTE-DESKTOP.md`.

## Conventions

- Integers are little endian. `u8`, `u16`, `u32`, `i32` as usual.
- Text is UTF-8, never zero terminated; its length travels beside it.
- Coordinates are pixels. A **screen** is one monitor of the client and
  one output of FoddiOS; screens are numbered from 0 in the order of the
  server's latest `SCREENS` list. The **desktop** is the plane holding all
  screens, with the top left corner of their bounding box at 0,0.
- Pixels are `u32` values `0x00RRGGBB`, sent as four bytes B, G, R, 0.
- A receiver that finds a length above the cap of its message type, an
  unknown value in a field that lists its values, or a message that is not
  allowed in the current state, ends the connection with `BYE`. Messages of
  an unknown type or on an unknown channel are skipped (their length says
  how, up to 64 KiB), so that later versions can add messages; before the
  session starts (`SCREENS`) only the control channel exists and anything
  else ends the connection.

## Transport

One TCP connection to the server's port (provisional: 5791; the number is
checked against the IANA registry before the first release), secured with
TLS 1.3 from the first byte. The server's certificate is self-signed; the
client does not check it against any authority. Instead it shows the
SHA-256 fingerprint of the certificate (of its DER bytes) the first time,
the user compares it with the one the server's Settings show, and the
client stores it; a different certificate on a later connection is
refused until the user accepts the new fingerprint explicitly. The server
makes its key and certificate once and keeps them on its disk, so the
fingerprint stays the same; the certificate names no address and clients
do not go by its dates.

The private key is stored unencrypted in `FoddiOS/remote-tls`, like the
web panel's in `FoddiOS/tls`: anyone who can read the machine's disk can
pretend to be this server, and deleting the file makes a new key and
fingerprint. The password travels inside TLS to whichever server the
client accepted, so a user who accepts a fingerprint without comparing it
may give the administrator password, which also opens the web panel, to
another machine; the password-authenticated key exchange reserved below
removes this. This is unaudited, experimental code (see SECURITY.md).

## Messages

Every message has a 6-byte header:

| Field | Type | Meaning |
|---|---|---|
| `kind` | `u8` | message type, per channel |
| `channel` | `u8` | see below |
| `length` | `u32` | bytes of body after the header |

A large body may be cut into several messages of the same kind where the
message's description says so; otherwise a body is whole. Messages are
never interleaved: a sender finishes the message it is sending and then
takes the next one from the waiting channel with the highest priority, in
this order: control, input, pointer, clipboard, screens. Since a picture
message is small (a tile), this is what keeps a key press or a `PONG`
from waiting behind pictures.

| Channel | Name | Direction |
|---|---|---|
| 0 | control | both |
| 1 | input | client to server |
| 2 | pointer | server to client |
| 3 | clipboard | both |
| 4 | sound (reserved) | – |
| 5 | files (reserved) | – |
| 16 + n | pictures of screen n | server to client; acknowledgements back |

## Control channel (0)

| Kind | Name | From | Cap | Body |
|---|---|---|---|---|
| 1 | `HELLO` | client | 256 | `magic: [u8; 4]` = "FRD0", `version: u16` (this draft: 0), `features: u32`, `name_len: u8` (at most 200), client name (shown on the server) |
| 2 | `WELCOME` | server | 256 | `version: u16` (the lower of the two), `features: u32` (those both sides have), `auth: u8` (1 = password), `name_len: u8` (at most 200), server name |
| 3 | `SIGN_IN` | client | 600 | `user_len: u8` (at most 200), user name, `password_len: u16` (at most 256), password |
| 4 | `SIGNED_IN` | server | 8 | `result: u8` (0 welcome, 1 wrong name or password, 2 too many attempts: wait, 3 remote desktop is in use, 4 off), `wait_seconds: u16`, `max_screens: u8` |
| 5 | `MONITORS` | client | 16 + 24 × 16 | `count: u8`, 3 reserved bytes, then per monitor: `x, y: i32` (client's own coordinates), `w, h: u16`, `scale: u16` (percent, 100 = one to one), `flags: u16` (bit 0 primary), 8 reserved bytes |
| 6 | `SCREENS` | server | 16 + 16 × 16 | `count: u8`, `layout_id: u8`, 2 reserved bytes, then per screen: `monitor: u8` (index in the client's list), 3 reserved, `x, y: i32` on the desktop, `w, h: u16` |
| 7 | `PING` | both | 8 | `token: u64`; answered by `PONG` with the same token |
| 8 | `PONG` | both | 8 | `token: u64` |
| 9 | `BYE` | both | 64 | `reason: u8` (0 user asked, 1 protocol error, 2 signed in elsewhere, 3 switched off, 4 idle), `text_len: u8` (at most 60), text for the log |
| 10 | `KEYBOARD` | client | 8 | `layout: [u8; 4]` (a layout code such as "it" or "us", zero padded), sent after sign-in if the client knows it, and again when it changes |

Order: `HELLO`, `WELCOME`, `SIGN_IN`, `SIGNED_IN` (the last two repeat
after results 1 and 2, on the same connection, at most five times),
`MONITORS`, `SCREENS`, then everything else. The server sends nothing
about the desktop before result 0.

The account is one of the machine's administrators: a user marked as
administrator in `FoddiOS/accounts` (ADR-0067), with the password the web
administration panel keeps there. Other users are refused like a wrong
password. Result 4 means nobody can sign in because no administrator has
a password yet; the server then ends the connection. Wrong passwords are counted over all connections: after five
the server answers result 2 with the seconds to wait, to everybody and
whatever the password, for one minute, then twice as long after each
further five, up to an hour, until someone signs in. The server ends a
connection after its fifth refused attempt. It logs the account name and the client's address of a
successful sign-in in the system journal (kept on the machine like every
other log line); it does not log the names of refused attempts, because
people type passwords into the name field. It also logs the name each
client gives in `HELLO` (FoddiOS Remote for Windows sends the computer's
name) with the client's address, before sign-in; these lines stay in the
system journal on the machine.

Known limit of this draft: the pause is shared, so any device on the
local network can keep everybody out of remote desktop by sending wrong
passwords; the web panel and the machine's own screen are not affected,
and a restart clears the pause. A pause per address is planned with the
hardening work.

A password-authenticated key exchange
will later be offered as `auth` 2 with its own messages (kinds 16–19 are
reserved for it).

A side that has sent nothing for 10 seconds sends a `PING`; a side that
has received nothing for 30 seconds may end the connection (`BYE` with
reason 4). Before `SCREENS` the server allows two minutes in all, and 15
seconds until `HELLO`. The server has one place: a connection that has
not signed in after 5 seconds gives way (is closed without a word) when
another one arrives, so that a connection without a password cannot hold
the place for long (reconnecting can still compete with a real client);
a session is never given up this way. A client limits its own memory
too: it refuses `SCREENS` with a side over 7680 or with more pixels in
all than the monitors it sent.

`MONITORS` may be sent again at any time: the server finishes the frame
it is sending, then answers with a new `SCREENS` carrying the next
`layout_id` (it wraps from 255 to 0), and every picture message after
that `SCREENS` belongs to the new layout, starting with every screen
whole. Frames of the old layout need no `ACK` any more. The server uses at most
`max_screens` monitors (the primary one always; then in the client's
order), moves the layout so that its bounding box starts at 0,0, and
closes gaps between monitors that do not touch, since FoddiOS screens
must touch. A monitor side outside 320–7680 pixels is refused with `BYE`.
These limits are FoddiOS's own: the smallest desktop its shell lays out,
and the width of an 8K monitor.

Features (bits of `features`): 0 = palette tiles, 1 = compressed tiles,
2 = copies, 3 = client draws the pointer, 4 = lossy tiles, 5 = clipboard
text. A sender never uses a feature the other side did not announce.

## Input channel (1), client to server

| Kind | Name | Cap | Body |
|---|---|---|---|
| 1 | `KEY` | 4 | `usage: u16` (key position: a usage of the USB HID keyboard page), `down: u8`, `locks: u8` (bit 0 Caps Lock, 1 Num Lock, 2 Scroll Lock as the client has them) |
| 2 | `TEXT` | 64 | UTF-8 text typed without key positions (on-screen keyboards, input methods) |
| 3 | `POINTER` | 12 | `screen: u8`, `buttons: u8` (bit 0 left, 1 right, 2 middle, 3 back, 4 forward), `x, y: u16` on that screen, 6 reserved bytes |
| 4 | `WHEEL` | 8 | `screen: u8`, 3 reserved, `dy: i16`, `dx: i16` in 1/120 of a notch, positive towards the user and to the right |
| 5 | `RELEASE_ALL` | 0 | the client lost the keyboard focus: every key and button counts as released |

Modifier keys are ordinary keys with their own usages; the server keeps
the state, and turns key positions into characters with the layout the
client named in `KEYBOARD` (the server's own layout if the client named
none or one the server does not have; this draft's server has `us` and
`it`). A client repeats `KEY` with `down` 1 while a key is held, as its
own system repeats keys. `TEXT` carries characters that have no key
position; line feed and tab count as the Enter and Tab keys, other
control characters and private-use characters are dropped. A client sends `RELEASE_ALL` when its window stops being
active, so no key stays held.

## Pointer channel (2), server to client

| Kind | Name | Cap | Body |
|---|---|---|---|
| 1 | `SHAPE` | 16 + 64 × 64 × 4 | `id: u16`, `w, h: u8` (at most 64), `hot_x, hot_y: u8`, 2 reserved, then `w × h` pixels `0xAARRGGBB` with straight alpha |
| 2 | `USE` | 2 | `id: u16` of a shape sent before on this connection; `0xffff` hides the pointer |
| 3 | `MOVED` | 8 | `screen: u8`, 3 reserved, `x, y: u16`: the server moved the pointer (a program did, or the layout changed) |

With feature 3 the server does not draw the pointer into the pictures.

## Screen channels (16 + n)

Pictures travel as **frames**. A frame is everything that changed on one
screen since the previous frame of that screen.

| Kind | Name | From | Cap | Body |
|---|---|---|---|---|
| 1 | `FRAME` | server | 8 | `layout_id: u8`, 3 reserved, `frame: u32` (counts up per screen, from 1, and goes on across layouts) |
| 2 | `PART` | server | 1 MiB | one part, see below |
| 3 | `DONE` | server | 8 | `frame: u32`, `parts: u32` (how many parts the frame had): show it |
| 4 | `ACK` | client | 8 | `frame: u32`, `shown_ms: u32` (time from `DONE` arriving to the picture being on the monitor) |

The client applies the parts of a frame in order and shows the result
only at `DONE`, so a half-drawn frame is never visible. Frames of
different screens are not mixed: after `FRAME` on one screen's channel no
picture message of another screen comes before its `DONE`. An `ACK`
acknowledges that frame and every earlier one of the screen. `shown_ms`
is informational; this draft's server does not use it. The server keeps
at most two frames per screen unacknowledged; when the limit is reached
it keeps collecting changes and sends them as one frame once an `ACK`
arrives, so a slow link gets fewer, larger frames instead of old ones.

A part is `encoding: u8`, 3 reserved bytes, `x, y, w, h: u16`, then data:

| Encoding | Name | Feature | Data |
|---|---|---|---|
| 0 | raw | – | `w × h` pixels, top row first |
| 1 | fill | – | one pixel: the whole rectangle has this colour |
| 2 | palette | 0 | `colours: u8` (2–16), the colours, then runs covering the rectangle in row order: one byte `index << 4 \| (length - 1)` for lengths up to 15, and for longer runs `index << 4 \| 15` followed by `u16` length - 16 |
| 3 | compressed | 1 | the next piece of the screen's DEFLATE stream (RFC 1951, no zlib or gzip wrapper), which decompresses to the raw form of this part. Each screen has one stream per layout: repeats may reach into the 32 KiB the stream produced before this part. A piece is a run of whole blocks, none marked final, ending with an empty stored block (the bytes `00 00 FF FF`), so it ends on a byte boundary and can be read when it arrives. Parts sent in other encodings are not part of the stream |
| 4 | copy | 2 | `from_x, from_y: u16`: the rectangle's new content is what the screen showed at that place **before this frame** |
| 5 | lossy | 4 | `scale: u8` (1–255), one reserved byte (0), then a baseline DCT picture of the rectangle without a file around it (see "Lossy parts") |

Parts with `w` or `h` of 0, or reaching outside the screen, end the
connection. Raw, palette, compressed and lossy parts lie inside one **tile** (tiles are
64 × 64 pixels and start at multiples of 64), so they are at most that
large; fill and copy parts may be of any size. The server chooses per tile a form the client announced; the
choice is not part of the protocol. A server sends a tile only if it
differs from what the client shows, and then only the smallest rectangle
around the pixels that differ, except in a screen's first frame of a
layout, which carries every tile whole.

### Lossy parts

A lossy part shows its rectangle approximately. Its data is coded the way
ITU-T T.81 (1992) describes for the baseline sequential DCT process, with
that document's example tables, but with nothing of a picture file: no
markers, no table or frame headers, no byte stuffing.

1. The rectangle is widened to multiples of 16 pixels by repeating its
   last column and its last row.
2. Each pixel becomes Y, Cb and Cr (`Y = 0.299 R + 0.587 G + 0.114 B`,
   `Cb = 128 - 0.168736 R - 0.331264 G + 0.5 B`,
   `Cr = 128 + 0.5 R - 0.418688 G - 0.081312 B`); Cb and Cr are kept at
   half the size in both directions, each value the mean of 2 × 2 pixels.
3. The picture is coded in units of 16 × 16 pixels, row by row, each as
   four 8 × 8 blocks of Y (top left, top right, bottom left, bottom
   right), one of Cb and one of Cr.
4. A block's samples minus 128 go through the forward DCT of T.81 A.3.3
   and each coefficient is divided, rounding, by its entry of the
   quantization table: T.81 table K.1 for Y, K.2 for Cb and Cr, each entry
   multiplied by `scale` / 100, rounded, and kept within 1–255.
5. The coefficients are coded in the zigzag order of T.81 figure A.6 as in
   T.81 F.1.2: the first as the difference from the first coefficient of
   the same component's previous block in this part (0 before the first),
   the others as runs of zeros and values, with the Huffman tables K.3
   (DC, Y), K.4 (DC, Cb and Cr), K.5 (AC, Y) and K.6 (AC, Cb and Cr). Bits
   are written from the most significant bit of each byte; the last byte
   is filled with 1 bits.

A decoder does the reverse and drops the columns and rows that were added.
Data that ends early, has a code of no table, more than 64 coefficients in
a block, or bytes after the last block is a protocol error. Decoders need
not give the same pixels bit for bit, because a lossy part never stays:
**every tile that got a lossy part is sent again whole in a lossless
encoding** once it has not changed for a short time. The FoddiOS server
looks every 400 ms and sends again the tiles whose lossy part is at least
one such turn old, so a picture at rest is exact within 0.8 s; a client
may show lossy tiles as they come and needs no state for them.

Which rectangles go lossy is the server's choice. The FoddiOS server
decides by a size test, without analysing what a picture shows: a
rectangle of at least 256 pixels goes lossy (at `scale` 50) only when the
client takes lossy and compressed parts, the rectangle is neither one
colour nor a palette, and its compressed form would be larger than a
quarter of its pixels' bytes. Text and flat drawings compress far below
that and always travel exact; photographs and video frames do not. A
client that wants every pixel exact at every moment does not announce the
feature, and the clients in this repository announce it only when their
user chose it (none offers the choice yet; the headless test client
always does). When a copy part moves an area with lossy tiles, the tiles it
lands on are sent again without loss too.

Copy parts come before every other part of their frame, and all of them
take their pixels from the screen as it was before the frame, so a client
keeps that picture until the frame is complete. The server sends a copy
only where the display server reported a move (a window dragged or moved
by its program, content a program says it scrolled): it compares the reported rectangle with its own record
of what the client shows at the place the content came from, sends the
copy when at least half of the pixels agree, and repairs the rest with
ordinary tiles in the same frame. It never looks for where content might
have come from. This server sends at most one copy per frame; a first
frame of a layout has none.

For the boot tests only (when the tests' account exists) the server
writes a whole-screen Adler-32 checksum (RFC 1950) of its record to the
log, which the test client compares with its own pictures. It is not on
the wire and is never used to find, compare or refer to content.

## Clients in this repository

`clients/core` (`foddi-frd-client`) is the client side of this document
without a window system: connection, trust, sign-in, pictures and input.
`clients/headless` (`frd-headless`) is a client built on it that saves
the screens to files; the boot tests use it, and `tools/frd-check.py`
remains a second, independent client written from this document alone.

## Clipboard channel (3)

Used only when both sides announced feature 5 (clipboard text).

| Kind | Name | Cap | Body |
|---|---|---|---|
| 1 | `OFFER` | 8 | `serial: u32`, `formats: u32` (bit 0 text; 0: the clipboard holds nothing this protocol carries): this side's clipboard changed |
| 2 | `REQUEST` | 8 | `serial: u32`, `format: u32` (exactly one bit) |
| 3 | `DATA` | 1024 per message, 1 MiB of content in all | `serial: u32`, `format: u32`, `total: u32`, `offset: u32`, then at most 1008 bytes of content |

Content is sent only when asked for. Each side numbers its own offers;
a `REQUEST` names the offer it wants, and only the sender's latest offer
is answered (a request for an older one is ignored, since a newer `OFFER`
is on its way). The answer is the content in `DATA` messages, in order
and without gaps: the first has `offset` 0, each next one continues where
the last ended, all carry the same `total`, and the last ends at `total`.
Empty content is one `DATA` with `total` 0 and no bytes. Pieces of an
offer the receiver did not ask for, or no longer waits for, are skipped;
pieces out of order end the session as a protocol error. A new `REQUEST`
for the same offer starts the content again.

Text is UTF-8 with `\n` line ends; text that is not valid UTF-8 is a
protocol error. A clipboard with more than 1 MiB of text is offered with
`formats` 0. Either side may have clipboard sharing off: it then does not
announce the feature. On a FoddiOS machine the switch "Share the
clipboard" of Settings > Network > Remote desktop turns it off (the file
`FoddiOS/remote-clipboard-off`, read when a client connects, so it
applies from the next connection); the Windows client has "Share the
clipboard" in its window menu.

The FoddiOS server asks for offered text at once, because the desktop's
clipboard holds content, not a promise of it. It offers the desktop's
clipboard when it changes (looked at four times a second) and once when
the session's first screens are made, if it holds text; a change it made
itself with the client's text is not offered back. A client may ask at
once or when the user pastes.

Text that came from a client is removed from the desktop's clipboard when
that client's session ends, unless the clipboard changed since: it is not
there for the next person who signs in or sits at the machine. Text
copied in FoddiOS itself stays. The server writes how many bytes went
each way in its log, never the text, and wipes its copies when the
session ends.

## The switch and the status on a FoddiOS machine

Remote desktop is off on a fresh disk: `remoted` then talks to nobody but
the disk (no connection to the network service, no key, no port, no
firewall rule). Four files in `FoddiOS/` on the disk carry the switch and
the status (`libfoddi::remote`):

| File | Written by | Meaning |
|---|---|---|
| `remote-desktop` | Settings, web panel | Present: remote desktop is on. |
| `remote-clipboard-off` | Settings | Present: the clipboard is not shared. |
| `remote-status` | `remoted` | Lines of `key=value` in a file of fixed size (320 bytes, rewritten in place): `state` (`off`, `no-network`, `listening`), `address`, `port`, `fingerprint`, and while someone is signed in `peer`, `device`, `account`. |
| `remote-disconnect` | Settings, web panel | Made to ask the server to end the session; the server removes it. |

`remoted` looks at the switch and at the request to disconnect once a
second. Switched on, it waits for a network address, listens, opens the
firewall for the local network and writes its status. Switched off, it
says goodbye to the session (reason 3), closes the port, removes the
firewall rule and writes `state=off`; nothing is restarted. A request to
disconnect ends the session with reason 0. A client appears in the status
only after it signed in (anybody can send a name), and leaves it when the
session ends; a status left by a power cut is cleared at the next start.
The status names the connected client only during its session; the file
stays on this disk and is not served by file sharing, the panel's files or
Claude's tools.

The switch is on Settings > Network > Remote desktop, with the address,
the port, the fingerprint in groups of four as the clients show it, who is
connected with a Disconnect button, and the clipboard switch; the page
reads the status again once a second. The web panel's overview has the
same switch, address, fingerprint and Disconnect button for the
administrator (`POST /remote`), which is how a server without a monitor is
switched on. The server console shows the address while it is on; it takes
no input, so it has no switch.

### A server's desktop between sessions

On a server (the `server` boot entry, or a machine without a screen)
the desktop is kept between sessions. Disconnecting does not sign out:
programs keep running. The machine's keyboard and mouse do not reach
that desktop; its power button still shuts the machine down.

On every machine the shell locks the desktop when a session ends (it
reads who is connected from the status file each time the screens
change; `remoted` writes the status before it gives the screens back).
The lock screen is the user account's (ADR-0096) and asks for its
password when there is one. The remote desktop account that left the
desktop is let in again at its next session without the lock screen;
another account finds the lock screen. Screens that were locked already
when the session ended open for nobody by themselves. When the user account
has no password the lock screen opens with a click or a key: it then
hides the desktop and makes taking it over a deliberate step, but does
not keep another administrator, or someone at the machine, out.
Close what others should not see before leaving.

## Techniques and their sources

ADR-0063's rule: every technique is our own plain engineering, or was
published more than 22 years ago, or is published for royalty-free use.
This table is kept current as the codec grows. An entry marked "lawyer:
before use" is not implemented until that question is answered (BACKLOG
LEG7); an entry marked "lawyer: to confirm" is implemented only in its
plainest form meanwhile.

| Technique | Where used | Source |
|---|---|---|
| Length-prefixed messages on numbered channels with priorities | framing | ordinary engineering |
| TLS 1.3 | transport | RFC 8446 (IETF) |
| Remembering a server's key at first contact | trust | the practice of SSH clients since the 1990s (RFC 4251 section 4.1 describes it, 2006) |
| Key positions as USB HID usages | input | USB HID Usage Tables (USB-IF, 1.0 in 1996), free to implement |
| Changed rectangles reported by the window system; comparing a tile with the sender's own copy of what the receiver shows, at the same position | frames | ordinary engineering; rectangle updates are in the RFB protocol document (Richardson, Wood, "The RFB Protocol", ORL/AT&T, 1998) |
| Sending, of a changed tile, only the smallest rectangle around the pixels that differ from the sender's record at the same position | parts | ordinary engineering; RFB 1998 sends updates as rectangles of any size |
| Fill of one colour, raw pixels | parts | RFB 1998 (Raw, RRE, Hextile) |
| Small palettes with run lengths on 64 × 64 tiles | parts | RFB's ZRLE and Tight encodings (about 2000–2003; exact publication dates to be recorded here before the codec ships) |
| LZ77 with Huffman coding in the DEFLATE format, one stream per screen; repeats found inside the compressor's own byte stream with the chained hash table over three-byte sequences that RFC 1951 section 4 describes (greedy, no lazy matching). This is the general-purpose compressor's internal search over its last 32 KiB of output; it is not a search of the screen for moved content and not a store of tiles referred to by hash (see the row below); this draft's server writes blocks with the fixed codes only | parts | RFC 1951 (1996), whose stated purpose includes a format that "can be implemented readily in a manner not covered by patents"; a persistent stream whose pieces each end with an empty stored block, as in the PPP Deflate Protocol (RFC 1979, 1996) and later RFB's Zlib and ZRLE encodings; taking a piece back when it does not get smaller is our own engineering |
| Copying a rectangle the receiver already shows, only where the window system reported a move or a program declared a scroll; one same-position comparison of the reported destination with the sender's record of the reported source (sent when at least half the pixels agree), the rest repaired with ordinary tiles; successive reported moves of one rectangle joined into one. No search for where content came from | parts | RFB 1998 (CopyRect; stable description in RFC 6143 section 7.7.2, 2011); the check, the threshold and the repair are our own engineering. lawyer: to confirm (LEG7) |
| Finding moved screen content by hashing blocks of pixels; caches of tiles keyed by hash and referred to on the wire | **not used** | avoided as a precaution: patents on such techniques may still be in force (automated first-pass review of 2026-12-18, not a patent search or legal opinion; BACKLOG LEG7) |
| Per-row prediction filters (None, Sub, Up, Average, Paeth) on a tile before DEFLATE; blocks with dynamic Huffman codes | reserved | PNG 1.0 (W3C Recommendation 1996; RFC 2083, March 1997); RFC 1951 section 3.2.7 (1996). Only the filters and selection heuristic as published; lawyer: to confirm (LEG7) |
| Showing a frame only when complete; acknowledging frames; a limit of frames in flight | flow control | ordinary engineering (windowed acknowledgement as in transport protocols since the 1970s). Implemented in its plainest form: a fixed limit of two frames, changes collected meanwhile, no adaptation of rate or quality from acknowledgement timing. lawyer: to confirm (LEG7) |
| A pause after repeated wrong passwords, doubling up to a limit | sign-in | ordinary engineering (binary exponential back-off as in Ethernet, 1970s; growing delays after failed logins in time-sharing systems) |
| The client names its keyboard layout; the server turns key positions into characters with its own layout tables | input | ordinary engineering (key positions with a separate keyboard mapping, as in the X Window System protocol of the 1980s); layout tables written for FoddiOS (`foddi_keymap`) |
| Characters sent as text when they have no key position | input | ordinary engineering; RFB 1998 sends keys as character symbols |
| Pointer drawn by the client from shapes sent once | pointer | RFB cursor pseudo-encodings (about 2000); X11 and others earlier |
| One borderless window per client monitor, one screen each | Windows client | ordinary engineering; one screen per monitor is in the X11 protocol (1987) and Xinerama (XFree86 4.0, 2000); the multi-monitor API of Windows 98 (1998) |
| A bar at the screen's top edge, shown when the pointer touches the edge | Windows client | ordinary engineering; the auto-hide taskbar and application desktop toolbars of Windows 95 (1995) |
| Taking the system's key combinations while the session window is in front and sending them to the remote machine | Windows client | the documented purpose of the operating system's low-level keyboard hook; keyboard grabs in X11 (`XGrabKeyboard`, 1987); Synergy (2001) |
| The session in one ordinary window whose size is the remote screen's; a new monitor list when the window is resized; fingerprints remembered in a text file, one address and fingerprint a line | FoddiOS client (`apps/remote`) | ordinary engineering; a viewer window as in RFB viewers (1998) and nested X servers (Xnest, X11R6, May 1994); a client-chosen desktop size as in RFB's SetDesktopSize (TigerVNC, 2009; message 251 in the registry of RFC 6143 section 8.2.2, 2011) and RandR (2001); a database of known host keys, an unknown key accepted and stored at first contact, as in SSH (1995; Ylönen, USENIX Security 1996) |
| The local pointer hidden over the picture, since the server draws its own; modifier keys pressed and released on the other machine to match the modifier state reported with each local key | FoddiOS client (`apps/remote`) | ordinary engineering; sources to be recorded (LEG7) |
| Per-monitor scale taken from the operating system and sent with the monitor list | Windows client, MONITORS | ordinary engineering; use of a platform API; X11 reports each screen's physical size (1987) |
| The machine's own screens show a fixed picture and its keyboard and mouse are ignored while the desktop is on remote screens. Plainest form: no key sequence is let through and nothing at the machine ends the session. An administrator can end it from Settings inside the session or from the web panel on another computer; the machine's own keyboard and mouse cannot | display server | ordinary engineering; a remote-control server that ignores the machine's own keyboard and mouse and blanks its monitor while a viewer is connected: sources to be recorded (the VNC servers' options to disable local input; BACKLOG). lawyer: to confirm, and before any way to take the desktop back at the machine (LEG7) |
| On a server (the `server` boot entry, or a machine with no screen) the desktop exists only for remote sessions: between them it is drawn into memory that nobody sees, and the machine's screen shows a status console that takes no input | display server, init | ordinary engineering; a desktop with no physical screen: the X virtual framebuffer server (Xvfb, new in X11R6, May 1994); a desktop kept in the server's memory that outlasts its viewers: the X-based VNC server (Xvnc; Richardson, Stafford-Fraser, Wood, Hopper, "Virtual Network Computing", IEEE Internet Computing 2(1), 1998); local screen and input: see the row above. lawyer: first pass only (LEG7) |
| A moving wallpaper held still (desktop, welcome screen and lock screen) while the desktop is on remote screens or parked | shell, `OUTPUT_LIST` bit 2 | ordinary engineering; sources to be recorded (LEG7) |
| The desktop locked when a session ends; the account that left it let in again at its next session, another account shown the lock screen | shell (`Desktop::session_changed`), status file | ordinary engineering; a display locked until its owner's password is given (the lock screen itself is ADR-0096's): xlock (Naughton, Sun Microsystems, 1988-90); a session that waits detached and returns to the same authenticated user, and a server that locks when the last viewer leaves: sources to be recorded (GNU screen; Sun Ray hot desking; the VNC servers' disconnect option). lawyer: first pass only (LEG7) |
| A new monitor list during a session: the previous screens stay the desktop until the new ones are committed, then one swap; programs are told the screens changed | MONITORS, display server | ordinary engineering (replace only when the new state is complete); screens resized while programs run, with clients notified, in the X Resize and Rotate Extension (Gettys, Packard, USENIX 2001). lawyer: to confirm (LEG7) |
| Windows left on a screen that went moved to the primary screen; maximized windows refitted to their screen | display server | ordinary engineering of window systems with several monitors (multi-monitor support of Windows 98, 1998; RandR 2001) |
| Clipboard content sent on request, in numbered pieces; a side's own change is not offered back to it (the server remembers the sequence number of the clipboard it set; the Windows client the text it put); text from a client leaves the desktop's clipboard with its session | clipboard | the selection model of X11: content converted on request, the INCR mechanism for large content, timestamps naming a selection's ownership (ICCCM, 1988–1989); clipboard text passed between viewer and server in RFB (ClientCutText and ServerCutText, about 1998); delayed rendering of clipboard content in the Windows API (about 1990–1992); a clipboard change counter (GetClipboardSequenceNumber, Windows 2000); not echoing the text just received, and clearing what a session brought, are ordinary engineering. lawyer: first pass only (LEG7) |
| A lossy DCT tile, later replaced whole by a lossless one; lossy chosen by a size test on the lossless form; all tables fixed; off unless the client's user chose it | lossy parts | the baseline DCT process and example tables of ITU-T T.81 (1992), the colour conversion of JFIF (1992); JPEG-compressed rectangles next to palette and zlib ones in the Tight encoding, enabled by a quality setting and used only for areas the server finds suitable (TightVNC 1.2.0, about 2001); a lossless copy of the screen sent on the user's request after lossy ones ("Lossless Refresh", TurboVNC, documented 2008); the same sent automatically after inactivity (TurboVNC 1.0, about 2011: younger than 22 years, so not a source under the ADR's rule); picking the smaller of two codings is ordinary engineering. Reduced form of ADR-0063: no progressive refinement, no per-region quality. lawyer: the automatic timed re-send and the size test, before a release has lossy on by default (LEG7) |
| Password-authenticated key exchange | reserved | SPAKE2 (RFC 9382) or OPAQUE; IETF patent disclosures to be recorded here before use |

Windows is a trademark of the Microsoft group of companies; VNC and RFB
are trademarks of RealVNC. Other names are trademarks of their owners and
are used only to describe published techniques. FoddiOS is not affiliated
with or endorsed by any of them; FRD is not compatible with RDP or with
RFB/VNC.
