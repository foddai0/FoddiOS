# ADR-0083: Sound

- Status: accepted (2026-12-20)
- Extended by ADR-0090: system volume, per-program recording permission,
  interrupts, jack sensing, and streams that end with their program.

## Context
Day 26 of the Windows plan (ADR-0040) brings sound to FoddiOS, so that
day 27 can put `winmm` and WASAPI on top of it. FoddiOS had no sound at
all. QEMU emulates Intel High Definition Audio (the ICH6 and ICH9
controllers with simple codecs), and almost every PC since 2004 has an HD
Audio controller with a codec from Realtek, Conexant, IDT or others, so
one driver for that interface covers QEMU, VirtualBox (which also offers
HD Audio) and most real machines. Programs need to play several sounds at
once (a game's music and effects, a notification while a video plays),
but a card's analog output path is one stream.

## Decision
- **Driver: `userland/drivers/hda`**, written from Intel's public High
  Definition Audio Specification (revision 1.0a). devmgr starts it for the
  first PCI device of class 04h, subclass 03h, with its BAR0 and the sound
  card endpoint. Neither init nor devmgr keeps a receive right on that
  endpoint, so without a card (or after the driver ends) calls to it fail
  at once and audiod answers "no device" itself; no extra process runs.
  The driver:
  - resets the controller (`GCTL.CRST`), finds the codecs in `STATESTS`
    and talks to them through the command ring (CORB, 256 entries) and the
    response ring (RIRB), polled;
  - reads each codec's audio function group: widget capabilities, pin
    capabilities and default configurations, connection lists;
  - finds an output path from a connected output pin (line out, then
    speaker, then headphones) to an output converter, and an input path
    from an input converter to a connected input pin (line in, then a
    microphone), by a depth-first search through mixers and selectors; it
    powers the nodes up, unmutes their amplifiers at their 0 dB step,
    selects the connections, enables the pins (and EAPD where present);
  - may take the output from one codec and the input from another (real
    boards often have HDMI codecs next to the analog one);
  - runs one output and one input stream descriptor, each over a cyclic
    buffer of four parts (64 KiB out, 32 KiB in), in one format:
    48 kHz, 16-bit, stereo;
  - polls the position in buffer every 10 ms while a stream runs, zeroes
    what the card has played (so an underrun is silence, not a repeat of
    old sound), and stops the output stream after 500 ms with nothing
    queued, so an idle machine does not wake up for sound.
  Interrupts stay off, as in the network drivers: FoddiOS does not route
  legacy interrupt lines through ACPI yet, and 10 ms polling is enough for
  a 100 ms mix ahead of the card.
- **Server: `userland/servers/audiod`**, the only client of the driver.
  Programs open playback and capture streams there
  (`libfoddi::audio`, `docs/abi/audio.md`). Each playback stream has a
  queue of 128 KiB (about 680 ms) and a gain; every 10 ms, while any
  stream has sound queued, audiod keeps the card 100 ms ahead by adding
  the queued samples of every stream and clamping the sum to 16 bits. A
  stream that runs dry adds silence, so one slow program never stalls
  the others. Captured sound is copied to every open capture stream
  (the oldest is dropped when a program does not read). Up to 8 streams;
  a queue's memory is taken when its stream opens and given back when it
  closes, so an idle audiod costs almost nothing.
- **One format for now.** Streams are in the device format; converting
  rates, sample sizes and channel counts is the job of the Windows layer
  on day 27 (`WAVEFORMATEX`), where the formats come from.
- **Test.** The `audiotest` image boots without the Windows test
  programs and runs `audio-check`: two playback streams at once, 440 Hz
  and 1000 Hz for 2 s each, then 500 ms of capture. QEMU gets two codecs
  on the controller (`tools/qemu-test.sh`, `QEMU_AUDIO`): `hda-output`,
  recorded by QEMU's `wav` back end, and `hda-duplex`, whose line in is
  fed silence by the `none` back end (QEMU has no file input). The host
  (`tools/wavcheck.py`, a Goertzel filter in plain Python) requires both
  frequencies in at least 80% of the loud 100 ms windows of the recording
  and nothing much at control frequencies between and around them, which
  checks the driver, the path, and the mixing. BIOS runs the ICH6
  controller, UEFI the ICH9 one.

## Alternatives
- **Mixing in the driver.** Simpler today, but every future driver (USB
  audio, virtio-sound, HDMI) would need its own mixer.
- **Interrupt-driven streams.** Lower latency and fewer wake-ups while
  playing, but it needs the ACPI interrupt routing FoddiOS lacks; the
  driver's structure (position in buffer, four parts) is ready for it.
- **AC'97 first.** Older and simpler, but only old machines and some
  virtual machines have it.

## Consequences
- FoddiOS plays and records sound on QEMU's HD Audio controllers. Real
  codecs with deeper paths, jack sensing, volume knobs and HDMI outputs
  are untested; the driver picks the first path it finds.
- There is no system volume or mute yet, and no Settings page; audiod's
  per-stream gain is the only control (backlog AUD1).
- Streams do not belong to processes yet: a program that ends without
  closing its streams keeps them until audiod restarts (backlog AUD2).
- Capture has no per-program permission yet. Since ADR-0084 only
  capabilities with the `MAY_CAPTURE` badge bit (the sound test's) may
  record; desktop programs, the Windows layer included, may only play.
  The user's permission and an indicator come before the shell hands out
  that bit (backlog AUD3).
- Day 27 builds `winmm` and WASAPI on `libfoddi::audio`.
