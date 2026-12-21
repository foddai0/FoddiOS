# ADR-0084: Windows audio (winmm and WASAPI)

- Status: accepted (2026-12-21)
- Extended by ADR-0090: system volume, per-program recording permission,
  interrupts, jack sensing, and streams that end with their program.

## Context
Day 27 of the Windows plan (ADR-0040) puts the two Windows sound APIs
that programs use on top of the FoddiOS sound path of ADR-0083: the old
multimedia functions of `winmm.dll` (`waveOut*`, `waveIn*`, `PlaySound`,
the multimedia timer) and the Core Audio interfaces of WASAPI
(`IMMDeviceEnumerator`, `IMMDevice`, `IAudioClient`,
`IAudioRenderClient`, `IAudioCaptureClient`). Both are written from
Microsoft's public documentation of these functions and interfaces.

A program sees one device for each direction, in any PCM or float format
it asks for, while audiod only knows 48 kHz, 16-bit stereo streams. A
Windows program may also have several threads using sound and child
processes that use sound too, all through winrun.

## Decision
- **Sessions in audiod.** `AUDIO_ATTACH` now returns a session id, and
  every later call carries it in `data[5]`; `AUDIO_DETACH` (9) ends a
  session and closes its streams. Several sessions may share one badge:
  winrun's children get the same audiod capability as their parent, and
  each process attaches its own buffer. Streams belong to the session
  that opened them. Up to `MAX_CLIENTS` sessions exist at once; when a
  new one does not fit, the oldest session without open streams is
  dropped.
- **Capabilities.** init gives the shell an unbadged audiod capability
  (handle 19); the shell mints one badge per Windows program it starts,
  next to its network badge. winrun receives it as the capability after
  the optional netd one, flagged by bit 61 of start argument 3
  (`AUDIO_FLAG`), and passes it on to the programs that `CreateProcess`
  starts. Without it, or without a card, the Windows APIs report no
  device (`waveOutGetNumDevs` returns 0, `E_NOTFOUND` from WASAPI)
  instead of failing in other ways.
- **Recording needs permission.** An audiod capability may record only
  when its badge has the `MAY_CAPTURE` bit (bit 48); without it
  `AUDIO_INFO` hides capture and opening a capture stream fails with
  `EACCES`. Badged capabilities cannot be minted again, so a program
  cannot add the bit itself. Today only init's capabilities for the sound
  test's programs carry it; the shell's, and so every desktop program,
  native or Windows, may only play. Windows programs without it see no
  recording device (`waveInGetNumDevs` returns 0, WASAPI lists only the
  speakers). The user's per-program permission and a recording indicator
  in the taskbar (backlog AUD3) come before the shell hands out the bit.
- **winmm** (`winrun/src/api/winmm.rs`). One device each way, connected
  to audiod the first time a function needs it. Formats: `WAVEFORMATEX`
  and `WAVEFORMATEXTENSIBLE` with PCM of 8, 16, 24 or 32 bits and 32-bit
  float, one to eight channels (the first two are played; mono goes to
  both), any rate;
  winrun converts to the device format with linear interpolation (32.32
  fixed point). `waveOut` keeps about 150 ms queued in audiod and marks a
  header done when audiod's played-frame count passes its end, so
  `WHDR_DONE`, `waveOutGetPosition` and the callbacks follow what was
  heard. Callbacks: function, event, thread and window (`MM_WOM_*` and
  `MM_WIM_*` messages). `waveIn` opens a capture stream on `waveInStart`.
  `PlaySound` and `sndPlaySound` play `RIFF/WAVE` data from memory, a
  `WAVE` resource or a file, synchronously, asynchronously or in a loop,
  and stop with `SND_PURGE` or a NULL sound; system aliases answer TRUE
  without a sound. The multimedia timer functions use the system clock
  in milliseconds.
- **One pump thread.** A winrun thread wakes every 10 ms while any
  waveOut, waveIn, `PlaySound` or WASAPI stream is open, feeds and drains
  audiod, sends the callbacks (with the winrun lock released) and ends
  when nothing is left, so a program without sound has no extra thread.
- **WASAPI** (`winrun/src/api/mmdevapi.rs`), a built-in COM class
  (`CLSID_MMDeviceEnumerator`) of the COM runtime of day 10. The
  enumerator lists two active endpoints, "Speakers (FoddiOS sound)" and
  "Line in (FoddiOS sound)", with a property store holding their friendly
  names. `IMMDevice::Activate` gives an `IAudioClient` (also answering
  `IAudioClient2` and `IAudioClient3`) in shared mode only: the mix
  format is 48 kHz stereo 32-bit float (`WAVEFORMATEXTENSIBLE`), other
  formats are converted as in winmm, the period is 10 ms and the buffer at
  least two periods. Event-driven and polled clients work: the pump moves
  a period at a time between the client's buffer and audiod and signals
  the client's event. `GetService` gives `IAudioRenderClient`,
  `IAudioCaptureClient`, `ISimpleAudioVolume` (audiod's stream gain) and
  `IAudioClock` (frequency in frames per second of the client's format,
  position from audiod's played frames). Exclusive mode behaves like
  shared mode.
- **The test.** `winaudio.exe`, built with MinGW-w64, runs in the sound
  test boot after `audio-check`: 660 Hz through `waveOut` (16-bit mono,
  22050 Hz), 550 Hz through `PlaySound(SND_MEMORY)` (8-bit mono,
  11025 Hz), 880 Hz through WASAPI (the mix format, event driven), each
  alone, then 300 ms of recording through `waveIn` and through WASAPI
  capture. `tools/wavcheck.py` now takes groups of frequencies and checks
  that each sound is found alone and clean in QEMU's recording of the
  line out. QEMU 8.2 cannot feed a WAV file into the line in, so the
  recording checks are about frames arriving on time and being the line
  in's silence, not about their content.

## Consequences
- Windows programs and games that use `PlaySound`, waveOut or WASAPI
  play sound on FoddiOS, mixed with native programs.
- 32-bit programs get no winmm or WASAPI yet: their thunks are added when
  a 32-bit program needs them (backlog AUD4).
- No DirectSound, XAudio2, MIDI (`midiOut*`), mixer (`mixer*`) or MCI
  (`mciSendString`) yet; DirectSound and XAudio2 can later be written on
  top of the same pump (backlog AUD4).
- Recording content cannot be checked automatically until the test has
  an input source; a generated signal in a newer QEMU or a loopback in
  audiod would allow it.
