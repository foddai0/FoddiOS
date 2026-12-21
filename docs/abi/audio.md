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
share a badge (a Windows program and its children). Only a badge with
bit 48 (`MAY_CAPTURE`) may record: for others `AUDIO_INFO` clears the
capture flag and `AUDIO_OPEN` of a capture stream answers `EACCES`. Without a sound card, every call to
audiod answers `ENODEV`.

## DEV (driver ← audiod)

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `DEV_ATTACH` | `cap` = buffer | – |
| 2 | `DEV_INFO` | – | `data[0]` rate, `data[1]` channels, `data[2]` flags (1 playback, 2 capture), `data[3]` codec vendor and device id |
| 3 | `DEV_PLAY` | `data[0]` bytes in the buffer | `data[0]` bytes taken |
| 4 | `DEV_STATE` | – | `data[0]` bytes the ring can take, `data[1]` bytes queued, `data[2]` frames played |
| 5 | `DEV_CAPTURE` | `data[0]` 1 start, 0 stop | – |
| 6 | `DEV_RECORD` | – | `data[0]` bytes captured, copied into the buffer |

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

A stream belongs to the session that opened it. When every session slot
is taken, a new `ATTACH` drops the oldest session that has no open
stream (`EBUSY` if there is none). A playback stream holds
128 KiB (about 680 ms); a closed one still plays what it queued unless
`data[1]` asks to drop it. Up to 8 streams are open at once (`EBUSY`
after that).
