# ADR-0090: System volume, microphone permission and sound devices

- Status: accepted (2026-12-21)

## Context
FoddiOS plays and records since ADR-0083 and ADR-0084, but three things
were left open (backlog AUD1, AUD2, AUD3): there was no system volume and
no page for sound in Settings; a program that ended without closing its
streams kept them; and because nobody could give a program permission to
record, no desktop program could. The driver also looked at the card
every 10 ms and always took the first output it found.

## Decision
- **audiod holds the sound settings and enforces them.** Volume (0-100, 70
  at first), mute, the microphone switch, the chosen output and input, and
  the user's answer for each program (at most 16; the oldest answer makes
  room). The volume is applied after mixing, on a square curve (50 sounds
  about half as loud), and moves to a new value in 10 ms, so it does not
  click. The parsing, the curve and the rules are in `libc/sound`, tested
  on the host.
- **Who may change them.** The unbadged capability (the shell) and
  capabilities with the badge bit `MAY_CONTROL` (Settings). Others get
  `EACCES`. The shell writes them to `FoddiOS/sound` one second after the
  last change and before a shutdown or restart, and hands them back to
  audiod when it starts: audiod has no access to the disk.
- **The desktop.** With a sound card the taskbar has a speaker button: a
  click opens a small panel with the slider, mute and a link to Settings,
  and the wheel over it changes the volume. Settings > System > Sound has
  the volume, a sample sound, the outputs and inputs, and the microphone.
  Without a sound card there is no button.
- **Recording needs the user's yes, once per program.** A program is known
  by the path the shell started it from; the shell tells audiod which
  badge belongs to which path. It first copies the launch block it was
  given, so the caller cannot change the path between the two uses. When a
  program without an answer opens a capture stream, audiod answers
  `EACCES` and the shell asks: "Let recorder.exe use the microphone?" with
  the full path, Allow and Don't allow, neither highlighted. Clicks in the
  first 600 ms are ignored, because they were meant for something else.
  The program can try again after an Allow; nothing is recorded before.
  Settings lists the answers, changes them and forgets them, and has one
  switch that turns the microphone off for everything. Taking a permission
  back, or that switch, closes the open recordings at once.
- **The sign.** While any capture stream is open, whoever has it, the
  taskbar shows a red microphone; pointing at it names the program, and a
  click opens the Sound page. It follows audiod's list of open streams, so
  a program cannot record without it.
- **Windows programs.** `waveInStart` returns `MMSYSERR_NOTENABLED` and
  `IAudioClient::Start` returns `E_ACCESSDENIED` until the user allows the
  program. They see a recording device while the question is open, or they
  would never try. `IAudioClient::Stop` closes the capture stream, so the
  sign goes away when the program stops. A program started by a Windows
  program shares its parent's badge, and so its permission.
- **AI agents and native apps** have no audiod capability at all today, so
  they can neither play nor record. An agent that needs sound will get a
  badge of its own and go through the same question.
- **Streams end with their program.** audiod keeps the capability to each
  session's shared buffer. The new system call `mem_refs` (58) tells how
  many capabilities and mappings a memory object still has: when only
  audiod's own two are left, the client is gone, and its session and
  streams are freed. audiod looks twice a second while a stream is open,
  and when it runs out of sessions or streams.
- **Interrupts.** devmgr gives the driver the card's interrupt (MSI where
  the card has it, else the routed line). The card interrupts after each
  2 KiB part (about 11 ms); the driver wakes audiod, which refills it. A
  timer stays as a safety net, and the driver polls as before if no
  interrupt ever arrives.
- **Plugs and HDMI.** The driver lists every usable output and input of
  all codecs, reads which have something plugged in (pin sense, with
  unsolicited responses for changes) and picks: headphones, then line
  out, then built-in speakers, then HDMI or DisplayPort; a microphone
  before line in. The user can choose another in Settings. HDMI and
  DisplayPort pins get the audio infoframe. With several controllers,
  devmgr prefers one that is not on a graphics card.

## Alternatives
- **A permission bit in the badge, given when the program starts.**
  Simple, but a "no" could not become a "yes" (or the reverse) while the
  program runs, and the shell would have to ask before knowing whether the
  program ever records.
- **Blocking the program until the user answers.** A program that waits
  inside `waveInStart` looks frozen, and audiod's reply slot would be held
  by it. An error it already knows how to handle is better.
- **Identifying a program by the hash of its file.** It would survive a
  move and notice a replaced file, but every update would ask again, and
  the answers in Settings would mean nothing to the user.
- **Process capabilities in audiod instead of `mem_refs`.** Every program
  that starts another would have to register it with audiod; the buffer
  is already there and says the same.
- **A virtio-sound driver.** HD Audio already covers QEMU, VirtualBox and
  real PCs; virtio-sound stays in the backlog (AUD5).

## Consequences
- The sound test also ends a program while it plays and counts the free
  streams, and checks that recording without permission is denied. A new
  one (`make test-sound`) moves the volume in the taskbar and in Settings
  while a tone plays and measures the levels in QEMU's recording, lets a
  Windows program ask for the microphone, checks the sign on a screenshot,
  and turns the microphone off while the program records.
- Jack sensing, HDMI and boards with several codecs are tested only on the
  host, with made-up codecs: QEMU's codecs have no presence detection. They
  still have to be tried on real boards (backlog AUD6).
- The permission belongs to a path: a program that can write to the disk
  can replace an allowed program's file and inherit its permission.
  Windows programs can write to the whole disk today, except the
  `FoddiOS` system folder, where the answers are kept, so the permission
  protects against programs that record without the user knowing, not
  against malware that attacks other programs. The sign shows in both
  cases.
- The sound test's own programs keep the `MAY_CAPTURE` badge bit, which
  skips the question but not the microphone switch.
