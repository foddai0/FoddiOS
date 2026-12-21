# Sound protocols (provisional)

Two IPC protocols carry sound (ADR-0083): **DEV** between the sound card
driver (`hda`) and `audiod`, and **AUDIO** between programs and `audiod`.
Constants and a client (`libfoddi::audio::Audio`) live in
`libc/libfoddi/src/audio.rs`.

Sound is always in the device format: 48 kHz, signed 16-bit little-endian
samples, two interleaved channels (4 bytes a frame). As with the other
protocols, each client attaches one shared buffer (64 KiB) with `ATTACH`;
a reply's label is 0 on success or a negative error code. On AUDIO,
`ATTACH` starts a session (ADR-0084): its reply's `data[0]` is the session
id, which every later call carries in `data[5]`. Several sessions may
share a badge (a Windows program and its children). Without a sound card,
every call to audiod answers `ENODEV`. A session ends by itself when its
program does: audiod keeps the capability to the buffer and notices when
nobody else has it any more (`mem_refs`, ADR-0090).

Recording needs the user's permission (ADR-0090). It belongs to a
program's path, which the shell connects to a badge with `AUDIO_PROGRAM`.
Without it `AUDIO_OPEN` of a capture stream answers `EACCES`; if the user
was never asked about this program, the shell asks, and the program can
try again later. `AUDIO_INFO` then has the flag 4 (`ASK_CAPTURE`) instead
of 2. A badge with bit 48 (`MAY_CAPTURE`, only the sound test's programs)
records without asking. Nobody records while the microphone switch is
off. When a permission ends, audiod closes the capture stream and
`AUDIO_READ` answers `EINVAL`.

## DEV (driver ← audiod)

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `DEV_ATTACH` | `cap` = buffer | – |
| 2 | `DEV_INFO` | – | `data[0]` rate, `data[1]` channels, `data[2]` flags (1 playback, 2 capture), `data[3]` codec vendor and device id |
| 3 | `DEV_PLAY` | `data[0]` bytes in the buffer | `data[0]` bytes taken |
| 4 | `DEV_STATE` | – | `data[0]` bytes the ring can take, `data[1]` bytes queued, `data[2]` frames played |
| 5 | `DEV_CAPTURE` | `data[0]` 1 start, 0 stop | – |
| 6 | `DEV_RECORD` | – | `data[0]` bytes captured, copied into the buffer |
| 7 | `DEV_WATCH` | `cap` = notification, `data[0]` bits for each part (about 11 ms) played or captured, `data[1]` bits for a change of ports | – |
| 8 | `DEV_PORT` | `data[0]` number, `data[1]` 0 outputs, 1 inputs | `data[0]` how many there are, `data[1]` kind (0 past the last), `data[2]` flags (1 in use, 2 nothing plugged in), `data[3]` id |
| 9 | `DEV_USE` | `data[0]` port id (0: choose by the plugs), `data[1]` 0 output, 1 input | – |

Kinds: 1 line out, 2 speakers, 3 headphones, 4 HDMI or DisplayPort,
5 line in, 6 microphone (`foddi_sound::codec::Kind`).

The output stream starts with the first `DEV_PLAY` and stops by itself
after 500 ms with nothing queued.

## AUDIO (audiod ← programs)

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `AUDIO_ATTACH` | `cap` = buffer | `data[0]` session |
| 2 | `AUDIO_INFO` | – | as `DEV_INFO` |
| 3 | `AUDIO_OPEN` | `data[0]` 0 playback, 1 capture | `data[0]` stream |
| 4 | `AUDIO_WRITE` | `data[0]` stream, `data[1]` bytes in the buffer | `data[0]` bytes taken (the rest is written later) |
| 5 | `AUDIO_READ` | `data[0]` stream, `data[1]` at most this many bytes | `data[0]` bytes copied into the buffer |
| 6 | `AUDIO_STATE` | `data[0]` stream | `data[0]` bytes queued, `data[1]` frames played or captured, `data[2]` free bytes in the queue |
| 7 | `AUDIO_GAIN` | `data[0]` stream, `data[1]` gain in 1/256 (at most 1024) | – |
| 8 | `AUDIO_CLOSE` | `data[0]` stream, `data[1]` 1 to drop what is queued | – |
| 9 | `AUDIO_DETACH` | – | – (the session's streams are closed) |
| 10 | `AUDIO_SOUND` | – | `data[0]` volume (0–100), `data[1]` 1 muted; with control also `data[2]` 1 when the microphone is on, `data[3]` open capture streams, `data[4]`, `data[5]` the chosen output and input (0: by the plugs) |

Calls 11 to 20 are **control** calls: only the unbadged capability (the
shell) and badges with bit 49 (`MAY_CONTROL`, Settings) may make them;
others get `EACCES`. Paths and the settings file travel in the shared
buffer.

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 11 | `AUDIO_SET` | `data[0]` 0 volume, 1 mute, 2 microphone switch, 3 output, 4 input; `data[1]` value | – |
| 12 | `AUDIO_WATCH` | `cap` = notification, `data[0]` bits, signalled when anything here changes | – |
| 13 | `AUDIO_PORT` | as `DEV_PORT` | as `DEV_PORT` |
| 14 | `AUDIO_PROGRAM` | `data[0]` badge, `data[1]` length of the path in the buffer | – |
| 15 | `AUDIO_ANSWER` | `data[0]` number | the path in the buffer, `data[0]` its length (0 past the last), `data[1]` 1 allowed |
| 16 | `AUDIO_PERMIT` | `data[0]` 0 deny, 1 allow, 2 forget; `data[1]` length of the path | – |
| 17 | `AUDIO_ASKING` | – | the path that waits for an answer, `data[0]` its length (0: none) |
| 18 | `AUDIO_RECORDER` | `data[0]` number of an open capture stream | its program's path, `data[0]` its length (0: not known) |
| 19 | `AUDIO_LOAD` | `data[0]` length of the settings file in the buffer | – |
| 20 | `AUDIO_SAVE` | – | the settings file in the buffer, `data[0]` its length |

The settings file (`FoddiOS/sound`) has one `name=value` a line: `volume`,
`muted`, `microphone`, `output` and `input` (hexadecimal ids), and one
`allow=PATH` or `deny=PATH` for each program the user answered for.

A stream belongs to the session that opened it. When every session slot
is taken, a new `ATTACH` drops the oldest session that has no open
stream (`EBUSY` if there is none). A playback stream holds
128 KiB (about 680 ms); a closed one still plays what it queued unless
`data[1]` asks to drop it. Up to 8 streams are open at once (`EBUSY`
after that).
