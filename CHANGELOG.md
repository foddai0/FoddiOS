# Changelog

All notable changes to FoddiOS are recorded here, following
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and
[semantic versioning](https://semver.org/spec/v2.0.0.html) (ADR-0022).
Work in progress is listed under "Unreleased" on the `develop` branch; a
release moves it under its version when `develop` is merged into `main`.

## [Unreleased]

### Changed
- README: new screenshots of FoddiOS 1.3.0 (desktop, calendar, quick panel,
  Files, Task Manager and Settings) in place of the 1.0.0 ones.

## [1.3.0] — 2026-12-28

Windows programs go much further: Chromium's content_shell, and in a first
form its full browser, run and open from the Start menu (Chromium is fetched
for the test and is not part of FoddiOS), and 32-bit programs get many more
functions. TCP gets keep-alive, window scaling and bigger buffers, and the
kernel can use every processor with `smp` (off by default, experimental).
Installed systems pick it up at their next update check.

### Added
- Windows programs, day 52: about 290 more functions for 32-bit programs,
  with adapters for the structures whose layout differs (start-up and
  process information, system and processor information, job limits,
  token groups, ACL entries, shell execution, the 32-bit SLIST and
  OVERLAPPED), as Chrome's real installer needs them (ADR-0142). Handles,
  pointers and sizes a function returns through a pointer come back in 4
  bytes, and file views of a 32-bit program lie below 4 GiB. New test
  programs `inst32.exe` and `npipe32.exe` (32-bit) run in the desktop test.
- TCP connections can have up to 64 KiB of data on the way instead of at
  most eight segments, from a 64 KiB send buffer instead of 16 KiB, so
  uploads wait less for each round trip (ADR-0076, step 5).
- TCP connections receive up to 128 KiB at a time instead of 16 KiB, with
  window scaling (RFC 7323) when the other side offers it too, so
  downloads wait less for each round trip (ADR-0076, step 4).
- TCP keep-alive (RFC 1122): a program can turn it on for a connection
  (`Net::tcp_keepalive`); after two hours of silence netd checks that the
  other side is still there and ends the connection if nine checks in a row
  go unanswered. netd now also answers the other side's keep-alive checks
  (ADR-0076, step 3).
- A virtual machine that stops with a triple fault leaves the guest's
  registers in the kernel log (AMD-V), for the bug report.
- The kernel can use every processor of the machine (ADR-0141): each gets
  its own descriptor tables, interrupt stacks and data block, and with
  `smp` on the kernel command line runs threads, with TLB flushes between
  processors over NMI. It stays off by default for now: without `smp` (or
  with `nosmp`) the others wait, as one processor did everything before.
  `smp` is experimental: a full test run on a slower emulated machine lost
  or moved pointer clicks, waited forever for mail and cloud answers and
  hung once with it (ADR-0141). With `smp`, a process that creates a
  virtual machine or runs a virtual processor keeps all its threads on the
  first processor, and while one exists the other processors run only
  their idle threads and threads pinned to them: guests under
  QEMU's emulated AMD-V sometimes fail when several processors run threads
  (cause unknown), and none of 60 runs failed this way (ADR-0141). The self-test runs with four
  processors three ways (default, `smp`, `nosmp`), checks that SSE
  registers follow threads between processors and logs the speed-up of
  parallel work (about 3x with four under QEMU); every test machine now
  has two processors (the second waits unless `smp` is set), and the R710 test machine starts sixteen.
- Containers (V7, ADR-0056, step 5c): named volumes keep a container's
  folder from one run to the next (`containers run -v data:/data`,
  `containers volumes`, `containers rmvol`).
- Windows programs: Chromium's content_shell loads a page in winrun in one process (day 46, ADR-0133): GDI regions, DirectWrite factories 1 to 3 and glyph run analysis, accessibility stubs, named pipes and files passed to children, handle access, process parameters in the PEB.
- Windows programs: content_shell runs in its multi-process mode (day 47): handles a child made itself can be duplicated out of it, as Chromium's Mojo does.
- Windows programs: content_shell opens on the desktop from a Start menu shortcut, and the shell passes a shortcut's arguments (day 48); a program's children load its image from its memory instead of the disk; the file servers keep 512 open files; several processes can append to one file.
- Windows programs: content_shell draws its page in a window on the desktop (in one process for now) and gets mouse clicks; the winapps test checks the page's pixels and a click (day 48b).
- Windows programs: text in content_shell's pages. DirectWrite maps Windows font names (Arial, Segoe UI, Courier New...) to the bundled fonts, builds font collections from font files a program hands it, and gives the bitmap fonts OpenType tables and glyph outlines; the boot image carries the bundled font faces as files (day 48c).
- Windows programs: Chromium's content_shell loads pages over HTTPS through its own network stack; a non-blocking `connect` reports the connection through `FD_CONNECT`, as on Windows (day 49).
- Windows programs: Chromium's full browser (chrome.exe, open source) loads a page headless and runs its script, in one process (day 50): about 250 more functions that it loads late, version resources for the built-in DLLs, events and semaphores inherited by child processes, directory handles, `ReplaceFile` with a backup; winrun reports an exception before the program's own crash handler ends it. The kernel allows memory objects up to 1 GiB.
- Windows programs: chrome.exe opens its window on the desktop from a Start menu shortcut and usually runs the page's script (day 51); the page is not drawn in the window yet.

### Changed
- The Chrome 160 and Spotify installer sums used by `tools/fetch-winapp.sh`
  are pinned, with their Google LLC and Spotify AB signatures checked.
  Chrome is a trademark of Google LLC and Spotify of Spotify AB; FoddiOS is
  not affiliated with or endorsed by either.
- The FAT server writes large files and creates many files faster: a
  write continues the file's cluster chain from where the last request
  ended instead of walking it from the start (writing a file in order no
  longer slows down as it grows), and a new long name's short alias is
  chosen in one pass over the folder instead of one pass for each `~N`
  already taken. `fs-check` times a 4 MiB write and 64 files with the
  same long start in one folder in the desktop test, and `make test`
  checks that it finishes.

### Fixed
- Boot tests: after moving the pointer to the top left corner, the click
  scripts wait until QEMU has sent all of that motion, so it is no longer
  taken off the next move and the click lands where it should.
- The Windows programs test waits up to seven minutes, not three, for
  content_shell's page and HTTPS page: under emulation without KVM the
  short wait failed about one run in two, and the run passed again
  unchanged.
- Windows programs: `ReadFile` and `WriteFile` on a disk file with an
  OVERLAPPED now read and write at the OVERLAPPED's offset and complete it
  (result, event, completion port); they used the file position and left
  it untouched. An overlapped read at the end fails with
  `ERROR_HANDLE_EOF`, as on Windows.
- Listing a folder on a FAT disk no longer skips an entry when another
  program removes an earlier entry of the same folder meanwhile: each step
  of a listing now continues after the slot of the previous answer instead
  of counting entries from the start. With several processors running
  threads this made the desktop test fail once (a
  folder made in the first boot was missing from fs-check's listing in the
  second, though it was on the disk); fs-check now removes a listed file in
  the middle of a listing and checks that none is skipped.
- The shell kept only 512 bytes of a Windows shortcut's arguments and started the program without any when they were longer; it now keeps 2048 (Windows allows 1024 characters) and logs a shortcut it cannot read.
- winrun: a built-in DLL's module handle pointed at no memory, so programs that read the DLL's PE headers crashed (chrome.exe, started a second time); each built-in DLL now has a page of PE headers there, and ntdll.dll's export directory lists `NtMapViewOfSection`.
- Windows programs: a 32-bit program marked large address aware (Chrome's installer is one) is placed below 4 GiB; it was placed above and refused.
- `tools/chromium.sh` unpacks Chromium's content_shell with Python's
  zipfile module, so the Windows programs test needs no `unzip` program on
  the build machine.
- An NMI that reaches a processor during the first instructions of a
  system call (between the two `swapgs`) finds that processor's data
  again (ADR-0141): there the two GS bases are swapped, and the handler
  read a user address as the processor's block, so a TLB flush could go
  unanswered and stop the processor that asked for it.
- `llm-check` no longer reports the wide registers of two threads as not
  kept when it could not start its second thread: with memory short it
  waits and tries again, and otherwise says that the check did not run.
- The Task Manager shows a chart for each processor that runs threads and
  counts them under "Cores in use / found"; Windows programs are told the same
  number of processors and get each one's times. Both said one before.

## [1.2.1] — 2026-12-24

A small update to 1.2.0: a stricter check in the kernel, and a test tool.
Installed systems pick it up at their next update check.

### Added
- `tools/fetch-winapp.sh` downloads the official installers of real Windows
  programs (Chrome, Spotify) at test time and checks their pinned SHA-256;
  `make real-apps-disk` puts them on a 3 GiB FAT32 test disk. They are never
  stored in the repository or shipped (ADR-0140).

### Changed
- README: the trademarks paragraph names which services are AI services.

### Fixed
- A stricter check in the kernel, with a new self test. Details follow in a
  security advisory once installed systems have updated.

## [1.2.0] — 2026-12-24

Everything merged into `develop` since 1.1.0. Highlights: the first built-in
network port of the Dell PowerEdge R710 (tested on an emulated R710, not yet
on the real server), Mail and Calendar as separate apps (tested against
stand-in servers so far), a user password at sign-in and optional encryption
of the files in your folder (file contents only; the code has not been
audited), FoddiFS (our own file system, experimental), reading NTFS disks
(read-only, tested on disk images), remote desktop on a server without a
monitor and the Remote app, containers, virtual machines on Intel processors
(tried on an emulated Intel PC so far) with up to four processors and
snapshots, the first steps of the voice assistant and of JavaScript in the
browser, the first steps of Wi-Fi (no driver for a Wi-Fi card yet), and more
of the Windows programming interfaces (Direct3D 11, Direct2D, DirectWrite,
installers).
Experimental: try it in a virtual machine.

### Security
- Release images trust no key of the build machine (LEG5, ADR-0030): neither
  the test root CA of the `foddios.test` servers nor the test update key is
  built in when `FODDIOS_RELEASE` is set; `make test-release` checks every
  file of the release initrd for them.
- Programs without system control get a coarse performance record (SEC7,
  ADR-0072): no APERF/MPERF, temperatures in whole degrees and times in
  whole milliseconds, since fine-grained values can be used as side
  channels. The event counters stay exact, so this narrows the leak but
  does not close it. The Task Manager still gets the exact values.
- An AI agent that has read a file, a web page, the system's events or what
  other devices say now asks before every change, even with full control on,
  and the question names the file or the page (ADR-0100). Hidden
  instructions in a document the agent reads cannot delete, move or write
  anything without your answer; they can still influence what it says and
  what else it reads. The activity log says where each action came from.
- Open SMB connections follow, within about two seconds, the changes an
  administrator makes to a shared folder and to who may use it; files open
  through a connection that loses its access are closed. In FoddiOS 1.1.0
  and earlier a connection keeps its access until the client connects
  again: after taking access away there, restart the computer.
- A virtual machine's guest can no longer hang the computer with debug or
  alignment check exceptions that raise each other without end
  (CVE-2015-5307 and CVE-2015-8104 describe the same problem in others). FoddiOS 1.1.0 and earlier are
  affected on AMD processors: run only guests you trust there.
- The HTTP request parser (`libc/http`, used by the web admin panel)
  refuses a request with several Content-Length headers that differ
  (RFC 9112 section 6.3), found by the security watch of 2026-12-21.

### Added
- `tools/real-update-check.sh` checks the update path with the published
  files: it installs a release's ISO from GitHub on a virtual disk and waits
  until it has updated itself to the latest release with the user's files
  kept (from 1.0.0 to 1.1.0 on 2026-12-24), or to a pre-release's files
  before they are published (docs/RELEASING.md).
- `docs/REQUIREMENTS.md` says what a computer needs to run FoddiOS: a 64-bit
  x86 processor, 256 MiB of memory, 1 GiB of disk to install, BIOS or UEFI
  with Secure Boot off, and no TPM. `make test-lowmem`, the last step of
  `make test`, starts the release image with 256 MiB and opens Files (WF10).
- Thread dump for hangs: on an NMI (QEMU's monitor command `nmi`) the kernel
  prints every thread with what it waits for (a call names the endpoint and
  the server thread that has it) and where it is in its program. The boot
  tests ask for it when a line they wait for does not come, so a hang in a
  test log names the stuck call.
- Talking to the assistant (ADR-0109): Ctrl+Shift+Space opens the
  assistant's panel listening, and the sentence heard is sent as the
  question, shown in the chat like a typed one. The microphone is asked
  for once, as "the assistant's voice input". Only with a speech model in
  `FoddiOS/models`, which the Models app does not offer yet.
- Voice service (ADR-0109): `voiced` listens for one sentence through the
  microphone permission, lowers the music meanwhile, finds the end of the
  sentence from the silence after it and turns it into text on the
  computer; the sound is never stored or sent. Nothing uses it from the
  desktop yet: the microphone permission for it comes with the assistant's
  panel, and it needs a speech model in `FoddiOS/models`.
- Speech to text engine, first step of the voice assistant (ADR-0109):
  `libc/speech` turns 16 kHz sound into a log-mel spectrogram and runs a
  Whisper-type encoder-decoder on the CPU with greedy decoding, written
  from the paper; the host tests check it against an independent Python
  reference on tiny random models (`tools/speech/mktiny.py`).
- Mail does not offer "Make an event" with Claude for messages of Microsoft
  accounts, until it is clear that Microsoft's terms allow it; invitations
  still open in Calendar. The Microsoft sign-in dialogs of Mail and Calendar
  name the privacy notice and the terms of use.
- Mail tells about new messages on the desktop, if you say yes when it asks
  (ADR-0093): who wrote and the subject, and a click opens the message. It
  looks every 5 minutes, also while Mail is closed; while the screen is
  locked it shows nothing, and a closed Mail does not look. A line under the folders turns it off. A click on a calendar
  reminder no longer minimizes Calendar when it is already in front.
- Calendar and Mail stay signed in: passwords, sign-in tokens and private
  calendar addresses are kept encrypted by `authd`, for each app apart and
  only for the server they were given for. Without a FoddiOS password the
  key is on the same disk. Removing an account deletes them.
- Network on the Dell PowerEdge R710's built-in ports (ADR-0102): a `bnx2` driver for the Broadcom NetXtreme II BCM5709 (first port, polled) with Broadcom's on-chip firmware, its chip logic tested on the host against a model of the controller; `make test-r710` now boots the installer from a USB stick on a USB 2 controller.
- The screens lock when a remote desktop session ends (ADR-0063), with
  the lock screen of the user account (ADR-0096): it asks for the
  password when the account has one; without one a click or a key opens
  it. The remote desktop account that left the desktop is let in again
  without the lock screen at its next session; another account finds
  the lock screen. Screens locked before the session ended open for
  nobody by themselves.
- The Start menu no longer minimizes a program that is already in front
  when its name is typed and Enter pressed (it asked the display server
  for the window, which is also how a taskbar button minimizes one).
- FoddiOS Remote Desktop, measurements (ADR-0063, day 19):
  `tools/frd-bench.py` measures a session (sign-in, the first picture, a
  letter typed to its picture, a pointer step, a dragged window, a desktop
  at rest) directly or through a link of a given rate and delay, and
  `docs/REMOTE-DESKTOP.md` has the numbers of one run per link in a
  virtual machine (not real hardware, not a real network). Found and fixed
  by measuring: the network server answered a short wait only at its
  100 ms tick, so a key's picture came about 100 ms late (a wait that ends
  before the next tick now has a timer of its own; a letter typed over a
  direct link went from 106 ms to 39 ms under the same conditions); the
  welcome and lock screens kept the moving wallpaper going during a
  remote session, a megabyte for each of its frames on a screen of 1920 x 1080
  (they keep it still now, like the desktop). The hour-long fuzz run of
  day 18 found that a name of 201 to 245 bytes or a password of more than
  256 bytes was understood but could not be written back: both are refused
  now (`MAX_NAME`, `MAX_PASSWORD` in `foddi-frd`), and `FRD_FUZZ_STATE`
  replays a failed round.
- FoddiOS Remote Desktop, hardening (ADR-0063, day 18): fuzz tests for
  every parser and decoder of the protocol (`libc/frd/tests/fuzz.rs`; not
  the TLS layer below) and
  for the picture a client builds (`clients/core/src/fuzz.rs`), a moment
  each in `make test-host` and as long as wanted with `make fuzz-frd`
  (overflow checks on); the boot test sends 20 seconds of random and
  damaged messages to the running server, before and after sign-in. An
  hour a target with overflow checks found one fault, in no decoder (a
  length that was read but could not be written, see day 19) and no
  panic; this is testing, not a security audit.
  Fixed on the way: a client no longer
  lets a server make its pictures larger than the monitors it sent (a
  server could ask for gigabytes); a connection that does not sign in
  no longer keeps the server's one place for two minutes (it gives way
  to the next after 5 s, and must say `HELLO` within 15 s); the Remote
  app takes a connection for lost after 30 s of silence; the server's
  message caps are checked against its buffer when it is built.
- FoddiOS Remote Desktop, a server without a monitor (ADR-0063, day 17):
  the `server` boot entry now runs the desktop too, for remote sessions
  only. It waits on a parked screen that nobody sees, goes to the
  session's screens when a client signs in, and back when it leaves. The
  machine's own screen keeps showing the server console during a session
  (no padlock) and its keyboard and mouse never reach the desktop (the
  power button still shuts the machine down). The desktop was not locked
  between sessions at first; it is now (see above). A machine with no graphics card at all starts the same way
  instead of starting nothing (checked under BIOS; UEFI not yet tried). `test-r710` boots the server image on the emulated
  R710 with nothing attached and signs in from a client;
  `tools/qemu-test.sh` gained `QEMU_NO_SCREEN=1`.
- FoddiOS Remote Desktop, the Remote app (ADR-0063, day 16): FoddiOS's
  own client, `apps/remote`, in the Start menu. A form takes the address
  (with `:port` if not 5791), the name and the password; the first time
  the other computer's fingerprint is shown to compare and is then
  remembered in `FoddiOS/remote-known`, and a changed one asks again with
  a warning. The window's content is the other computer's desktop, one
  screen of the window's size, made anew when the window is maximized;
  keys, pointer, wheel and copied text pass, and this desktop's pointer
  is hidden over it. It is `clients/core`, the same code as the Windows
  client, over FoddiOS's TCP. In the gate a second virtual machine opens
  the app, connects to the machine under test and works its Start menu
  and Calculator (`tools/frd-app-check.sh`; `tools/qemu-keys.py` gained
  `log:PATH` to follow the other machine's log).
- FoddiOS Remote Desktop, lossy tiles (ADR-0063, day 15): parts of the
  screen that do not compress (photographs, video) first travel as small
  DCT pictures and are sent again exact as soon as they rest, within
  0.8 s; text and flat drawings always travel exact. In the boot test a
  lossy part of the wallpaper has 167 bytes against 4.5 KiB for the exact
  tile, about one level of error per colour value. The encoder and the
  decoder are FoddiOS's own (`libc/frd/src/lossy.rs`, from the text of
  ITU-T T.81), in the reduced form of the ADR: which tiles go lossy is
  decided by a size test, and a client gets none unless it announces
  the feature. The clients do not announce it yet (the choice in the
  Windows client's menu comes after a lawyer's answer, LEG7), so today
  only the test clients use it.
- FoddiOS Remote Desktop, the switch (ADR-0063, day 14): Settings >
  Network > Remote desktop turns the server on and off without a restart
  and shows where to connect, the fingerprint to compare the first time,
  who is connected (with a Disconnect button) and a switch for the shared
  clipboard, which replaces the file of day 13 as the way to set it. The
  web panel's overview has the same switch, address, fingerprint and
  Disconnect button, so a server without a monitor can be switched on
  from a browser; the server console shows the address while it is on.
  `remoted` follows the switch within a second: off, it closes its port
  and removes its firewall rule, and on a fresh disk it does not even
  connect to the network service. English and Italian.
- FoddiOS Remote Desktop, clipboard text (ADR-0063, day 13): text copied
  on the client can be pasted in FoddiOS and text copied in FoddiOS on
  the client, up to 1 MiB. Each side tells the other when its clipboard
  changed and the text travels when it is asked for, in pieces. The
  Windows client follows the Windows clipboard (line ends converted both
  ways); it leaves alone what a password manager marks as private, keeps
  FoddiOS's text out of Windows's clipboard history and cloud sync, and
  has "Share the clipboard" in its window menu. On the FoddiOS machine
  the file `FoddiOS/remote-clipboard-off` turns sharing off. Text that
  came from a client is removed from the desktop's clipboard when its
  session ends. remoted's log says only how many bytes went, never the
  text (with the tests' account, also a checksum of it).
- FoddiOS Remote Desktop, live layout changes (ADR-0063, day 12): the
  client may change its monitors during a session (one added or removed,
  another resolution, another window size, another primary) and the
  desktop moves straight to the new screens, without passing through the
  machine's own. Windows left on a screen that went come back to the main
  one, and maximized windows take the new size. During a session the
  machine's own screens show a padlock and its keyboard and mouse do
  nothing. For now the desktop cannot be taken back at the machine
  itself: the session ends when the client leaves or the machine
  restarts.
- Mail (ADR-0093): a new app for several mailboxes at once: Microsoft
  (personal and work, in builds registered with Microsoft), Gmail and iCloud
  with an app password (where the service offers one), and other IMAP and
  SMTP servers. Tested so far against stand-in servers only, not real
  mailboxes. Reading, answering, attachments, drafts, search, folders and
  all inboxes together. Messages are shown as text and stay on the server; nothing in them is
  loaded from the internet.
- Mail to Calendar: an invitation opens as a new event, and Claude can find
  the event in a message after you agree each time; you check it in Calendar
  before it is saved.
- Calendar (ADR-0092): a new app with day, week and month views, events
  with repeats and reminders, import and export of `.ics` files, and
  several accounts at once: Microsoft (personal and work, in builds
  registered with Microsoft), iCloud and other CalDAV servers, and
  published calendars such as Google's private address, which can be read.
  Reminders show on the desktop also while the app is closed.
- User password (ADR-0096): asked for at the sign-in screen, set in the
  setup or in Settings > Accounts, always optional. The screen locks by
  itself after some minutes without input or from the padlock in the Start
  menu; the display server shows nothing else on any screen meanwhile.
  Wrong passwords bring growing pauses. A recovery code, shown once, sets a
  new password when the old one is forgotten.
- Encryption of the files in your folder (ADR-0112), off until you turn it on
  in Settings > Accounts; it needs a password. The contents of the files in
  `Users` can then be opened only after the sign-in. Names, sizes, dates and
  files outside `Users` stay readable, and traces of older contents can remain
  on the disk. The attachments Mail saves and exported calendars go into your
  folder, and restored backups into `Restored backups` in it, so they are
  covered. The system's data in a backup (calendars, mail account names, logs)
  is restored into `FoddiOS/restored`, which is not encrypted and which AI
  agents and network shares cannot open through FoddiOS. Backups leave out
  `Restored backups` and `FoddiOS/restored`, but not the rest of your folder.
  Files restored with FoddiOS 1.1.0 or earlier stay in `Restored backups` at
  the root of the disk and are not encrypted: move them into your folder or
  delete them. After the sign-in every program can open the files, also while
  the screen is locked. Settings says so when the key of the files is damaged.
  If the key is missing, Settings says so when you turn the encryption on, and
  no new key is made while there are encrypted files. If you lose both the
  password and the recovery code, the files are lost: make a backup first.
  Older FoddiOS versions and other systems cannot open the encrypted files and
  can damage them if they write to the disk or defragment it: turn the
  encryption off, and wait until it has finished, before you use one. The code
  has not been audited.
- Secrets on the disk: with a password, the key that seals the Claude key
  and those of other AI services, the sign-ins of Calendar and Mail, the
  backup passphrase and the credentials of backup destinations (cloud
  sign-ins included) is itself encrypted with it (Argon2id). The password
  alone does not encrypt files (see the entry above). After a restart scheduled backups
  and the background work of the AI agents wait until the user has signed in. New service `authd`, which can also
  keep the secrets of apps, each apart from the others
  (`docs/abi/auth.md`). Backups no longer contain
  the keys of AI services, but ones made before this version can: after setting a
  password, replace the API keys at the provider or delete those backups.
- Setup in steps: language, keyboard, name, password, Claude (now or
  later). It needs no network and no account, and makes the user's Desktop
  and Documents folders.
- The arrangement of the screens and the pointer option are kept across
  restarts.
- FoddiFS, our own file system (S5, ADR-0091), as a choice when a partition
  is formatted: files larger than 4 GB, snapshots (no interface for them
  yet), checksums, and permissions for folders. A power cut in the middle of
  a write leaves the volume consistent, as of its last commit; a file being
  written may be only partly written. It is new and experimental: keep backups. FAT32 stays the
  default, no disk is converted, and only FoddiOS reads FoddiFS disks.
- Permissions for the folders inside a shared folder, when it is on a FoddiFS
  volume (ADR-0091): in the web panel an administrator chooses which users and
  groups may read or change a folder. It counts at once for what is in it,
  except files already open and folders in it with their own access, over SMB
  and in the panel; folders with their own access are closed to NFS, which
  has no sign-in. Administrators and the programs of the computer itself (AI
  agents too) are not limited, the names of closed folders stay visible,
  backups do not keep the permissions, and the files are not encrypted.
  Windows does not show these permissions yet: its Security tab says
  Everyone.
- Disk drivers can empty the disk's write cache (`BLK_FLUSH`), except the
  MegaRAID one.
- Music player (ADR-0110): a small glass to the right of the taskbar plays
  the MP3, FLAC and WAV files of the disk's `Music` folder, with their
  titles and covers. A click makes it grow into a panel with the position
  in the song, a search and the list of songs. Playlists (`.m3u`, `.m3u8`)
  and artists start by name when you ask the assistant ("play the playlist
  ..."). The music goes on while windows are closed; the journal never says
  which songs were played. With a docked taskbar the player is a button
  among the system icons.
- Quick panel (ADR-0095): a new button in the taskbar opens a small panel
  with the network, Do not disturb, the dark mode, the animations, the
  volume, Settings and Shut down, and a field to ask the assistant.
- The assistant's panel (ADR-0095): the field, typing in the quick panel or
  the assistant's icon in the taskbar turn the quick panel into the chat,
  which grows to almost the whole screen and goes back step by step with
  Escape. The conversation stays while the panel is hidden.
- Windows disks (M37, ADR-0108): NTFS volumes, on internal disks and USB
  sticks, open in Files, read-only: their files can be read and copied, and
  opening a disk changes nothing on it (formatting or deleting the
  partition in Settings still erases it). Shut Windows down fully first
  (not with fast startup), or the latest changes may be missing. Encrypted
  files, links and cloud files that are not on the disk are refused with a
  reason. New: tested on disk images, not yet on a volume made by Windows
  itself.
- Containers (V7, ADR-0056, step 5b): `containers run -p 8080:80` publishes a TCP port of the computer to a port inside the container while it runs, reachable from the local network only; containers now get a network address and DNS servers from netd.
- Containers (V7, ADR-0056): the Terminal shows what a container prints while it runs, and `containers run -d` keeps one running in the background, with `containers ps`, `containers logs` and `containers stop`.
- Containers (V7, ADR-0056, step 4): the Terminal's `containers` command lists, pulls, runs and removes images and stops the running container, asking before the first download from a registry; containersd serves programs through `libfoddi::containers` and does pulls and runs on a worker thread; the container's output comes back through the job disk.
- Containers (V7, ADR-0056, step 3): containersd runs pulled Linux images in the container host, a small Linux virtual machine whose only program is our own agent `ct-agent` (`userland/ct-host`): it unpacks the layers, starts the image's command in its own namespaces with the image's user, folder and environment, and reports the exit code. `tools/mkct-host.sh` builds the host's kernel and initramfs; the job disk format is `libc/ctjob`.
- Roadmap: JavaScript in the built-in browser (D10, ADR-0103), with our own interpreter first and Chromium for Windows through winrun as the full-compatibility engine.
- Installing next to another system (M36, ADR-0098): on a disk that already
  holds Windows, Linux or another system and has at least 1 GiB of free
  space, the installer can use that space and leave the other partitions as
  they are. A menu at start-up chooses between FoddiOS and the other system.
  If the installation fails, the partition table goes back to what it was.
  Tried on virtual disks only so far: back up important files first.
- JavaScript in the built-in browser (D10, ADR-0103), first part: our own
  JavaScript engine (no JIT, with time and memory limits) runs the page's
  scripts, which can build and change the page, react to clicks on links
  and buttons, and use timers. Many sites still need more (full CSS
  selectors, input events).
- JavaScript in the built-in browser, second part: ES modules (`import`,
  `export`, `import()`, import maps), `fetch` and `XMLHttpRequest`, and the
  CSS `height`, `min-height`, `max-height` and `box-sizing` properties.
  Requests from scripts follow the same-origin rules: to another site they
  never carry cookies, are limited to the simple kinds that need no
  preflight, and can be read only when that site allows it; a secure page
  cannot make insecure requests.
- System volume (ADR-0090): a speaker button in the taskbar with a slider
  and mute, and Settings > System > Sound with the volume, the outputs and
  inputs, and the microphone.
- Microphone permission (ADR-0090): FoddiOS asks the first time a program
  wants to record; Settings lists the answers and can turn the microphone
  off for every program. A red sign in the taskbar shows while anything
  records.
- Sound devices (ADR-0090): the HD Audio driver works with interrupts,
  follows what is plugged in and can use HDMI and DisplayPort outputs
  (these two not tried on real boards yet).
- Virtual machines on Intel processors (V2): VT-x with extended page tables,
  besides AMD-V. So far tried only on an emulated Intel PC.
- Virtual machines with up to four processors (V6): a Processors setting in
  the app. FoddiOS still runs on one processor core, so this lets a guest
  use several, but does not make it faster yet.
- Snapshots of virtual machines (V6): a machine that is off can keep one
  copy of its disk and settings and go back to it. It is on the same disk,
  so it does not replace a backup.
- Backups to Dropbox, Google Drive and OneDrive (ADR-0058): sign in from
  Settings > Backup with a QR code or a short code on any device; FoddiOS
  sees only the files it makes there. Only in builds registered with the
  provider (`docs/CLOUD-REGISTRATION.md`); tested against stand-in servers,
  not yet against the real services.
- Other AI programs of this computer can use FoddiOS's tools through the
  Model Context Protocol, only if you allow them (ADR-0101): off by default,
  in Settings > AI agents > Other AI programs. Each program has its own
  access key and permissions, and reaches only the folders you choose for
  it; before you allow it Settings says what it
  can receive. Every change it asks for waits for your answer on the desktop,
  whatever full control says, and every action it runs or asks you to allow
  is in the activity log. Before you sign in and while the screen is locked
  they can neither read nor change anything.
- Wi-Fi, first two steps (M38, ADR-0097): sign-in to WPA2, WPA3 and open
  networks, checked against the standard's test vectors and against hostapd
  in a virtual machine; Settings > Network > Wi-Fi with the networks around,
  saved networks (kept until the restart for now) and on/off; the change
  between cable and Wi-Fi. **There is no driver for a Wi-Fi card yet**: this
  runs only with the stand-in card of the tests.
- Network: when the cable has been out for more than 10 seconds and is
  plugged in again, FoddiOS ends open connections, asks for a new address
  unless it is set by hand, and starts the home network map again (Intel
  and Realtek cards).
- Virtual machines (V5): what is typed in a machine's screen window goes to
  its keyboard (an emulated PS/2 keyboard); Shut down asks a Linux guest to
  turn itself off (the ACPI power button) and Force stop asks for
  confirmation first; machines that are off can be renamed; a guest that
  restarts starts again by itself. Only guests that support ACPI answer to
  Shut down.
- System log: what a virtual machine's guest prints is never recorded as a
  system warning or error, so a diagnosis does not send it to an AI service.
- Display server: a key event says which key it was, and a window can ask
  for the keys without a key code (F1, F3 to F12, Insert).
- AI agents for every task (ADR-0064): the chat, the terminal's questions,
  the storage optimization and the diagnoses each go to the agents you chose
  in Settings > AI agents, in your order: Claude, OpenAI, Kimi, another
  compatible service or a model on this computer.
- Weekly security review (off by default): an AI agent reads the Security
  Center's and health reports once a week and writes its advice into the
  day's report. Claude does it as a batch, which Anthropic prices at half (December
  2026), deleted after
  the answer is read.
- Your own price for an AI service, so its cost shows in "Usage and budget",
  and a notification when the spending limit stops the system's AI work.
- The assistant can hand simple work, such as summarizing a file, to a model
  on this computer; it gets the model's answer, not the file.
- An API for other programs to the local models, in the OpenAI-compatible
  form, on this computer only (`http://127.0.0.1:11435/v1`). Off until you
  turn it on in the Models app.
- Local models answer faster on processors with AVX2; programs may use AVX.
- TCP connections between programs of the same computer (127.0.0.1 and ::1),
  also for Windows programs.
- Notifications for what FoddiOS fixes by itself (ADR-0061): a card says
  what was done and opens the History; Settings > Security shows the last
  fix. With "An AI agent explains problems and fixes" on, the History also
  says in plain words why each fix was made.
- Settings > System > Health > Events: the events of the system journal and
  the daily reports, which now also hold the storage optimizer's results.
- After a kernel panic the next start says what happened and records it in
  the journal (ADR-0088). Restart loops of a service and network losses are
  reported as incidents.
- Settings > Network > Devices: a map of the home network, a page for each
  device with its name, group, open ports and risks, and the names devices
  give themselves (UPnP, mDNS, NetBIOS). The Security Center checks the
  versions they announce against the NVD's records.
- Privacy: the incident diagnoses no longer hold any IP address, and turning
  network discovery off deletes the network map and stops the lookups. If
  "An AI agent explains problems and fixes" was already on, the fixes are
  sent only after you turn it off and on again.
- DXGI and the start of Direct3D 11 for Windows programs (ADR-0120): a software adapter whose output is the screen, swap chains on windows that are cleared and presented, and a Direct3D 11 device; Direct3D methods FoddiOS does not provide yet are named in the missing-function dialog.
- Direct3D 11 resources (ADR-0089): buffers, textures of any format with mip levels and arrays, views, mapping, updates and copies, and colour and depth clears.
- Direct3D 11 drawing (ADR-0121): vertex and pixel shaders in DXBC bytecode run by an interpreter, input layouts, blend, depth and rasterizer states, and a software rasterizer for triangles with depth testing and blending.
- Direct3D 11 textures (ADR-0122): shaders sample textures with point and linear filtering, mip levels, address modes and comparison; `ld` and `resinfo`; instanced drawing.
- Direct2D (ADR-0123): render targets on DXGI surfaces and windows, solid and gradient brushes, rectangle, ellipse, path and transformed geometries, strokes with dashes, anti-aliased fills, transforms, clips, bitmaps and geometry queries.
- DirectWrite, part 1 (ADR-0124): the system fonts (Geist and Geist Mono) with their families, faces, names and metrics, glyph indices and metrics, font files and loaders, rendering parameters and text formats.
- DirectWrite, part 2 (ADR-0094): text layouts with line breaking, alignment, formatting ranges, metrics and hit testing, drawn through a program's text renderer or Direct2D (`DrawText`, `DrawTextLayout`, `DrawGlyphRun`).
- Uniscribe (ADR-0125): itemizing, shaping, placing and drawing text, carets, breaks and the `ScriptString` functions; letters followed by combining accents are drawn as their precomposed letters in GDI, Uniscribe and DirectWrite.
- Text input for Windows programs (ADR-0126): the US and Italian keyboard layouts with Windows' virtual keys, `ToUnicode`, `VkKeyScan`, `MapVirtualKey`, the key state, `SendInput`, and IMM32 input contexts and compositions with the `WM_IME_*` messages.
- The missing-function report lists the imports every Windows program lacks when it is loaded, and Claude can read the report with a new tool to answer which functions a program needs (ADR-0127).
- ntdll's query functions answer the process, thread, system and object information classes that runtimes and browsers ask for, and Windows programs run in session 1 (ADR-0128).
- Windows programs can start a child suspended, pass it inherited sections and files through a handle list, map sections into it and duplicate handles into it before it runs (ADR-0129).
- Windows programs can put their children in job objects with an active process limit, kill on job close, a memory limit and clipboard restrictions, and follow them through I/O completion ports (ADR-0130).
- Windows programs have access tokens, SIDs, restricted low-integrity tokens for their children, window stations and desktops; a program below medium integrity writes files only under `AppData\LocalLow`; this is compatibility only, not a security boundary (only that file rule is checked; do not rely on it for isolation) (ADR-0131).
- Windows programs can talk to each other over named pipes (`CreateNamedPipe`, `ConnectNamedPipe`, clients through `CreateFile`) with overlapped reads, writes and connects that finish into events, `GetOverlappedResult` and I/O completion ports (ADR-0132). Byte mode only for now.
- Windows installers (ADR-0082): cabinet.dll unpacks `.cab` files (stored and MSZIP), and installers that carry their files in their own `.exe` install programs into `C:\Program Files` with an Uninstall entry and a Start menu shortcut, and uninstall them cleanly. `tools/winpack.py` makes such installers for the tests.
- Installed Windows programs on the desktop (ADR-0082): their Start menu shortcuts appear in the FoddiOS Start menu, and Settings > Apps lists them with their version and publisher, with buttons to open or uninstall them.
- Missing functions (ADR-0087): when a Windows program calls a function
  FoddiOS does not provide yet, a dialog says which one, and the report is
  kept in `C:\FoddiOS\winrun-missing.log`.
- Files: typing a name selects the first item that starts with it.
- Faster file reads from the disk: the FAT server reads contiguous
  clusters in one request (programs start up to twice as fast).
- Real open-source Windows programs (ADR-0086): Lua, zlib's test programs
  and bzip2, built unmodified with MinGW-w64, pass their own tests in
  winrun (`make test-winapps`, `docs/WINDOWS-APPS.md`).
- GDI+ for Windows programs (ADR-0085): anti-aliased shapes, gradients,
  paths, pictures (PNG, JPEG, GIF, BMP; saving PNG and BMP) and text
  through `gdiplus.dll`.
- Windows sound (ADR-0084): Windows programs play sound through winmm
  (`waveOut`, `PlaySound`) and WASAPI, mixed with native programs by
  audiod, and record with `waveIn` and WASAPI capture once the user
  allows it.
- Sound (ADR-0083): a driver for Intel HD Audio controllers and their
  codecs, and the sound server `audiod`, which mixes the sound of several
  programs and shares what the card records.
- Windows programs, day 24: 32-bit programs open windows, use the common controls,
  draw, use timers, dialogs, menus, resources and the colour, font and
  file dialogs; the test editor
  runs as a 32-bit program on the desktop.

### Changed
- What goes to Claude also loses file names with an apostrophe before a
  space, such as `'Downloads/Mario' notes.pdf'`: the filter used to see the
  name end at that apostrophe and kept the rest (LEG16, ADR-0042).
- A moving wallpaper stays still while the desktop is on remote screens
  (or parked): every frame of it redrew every remote screen, about
  290 KiB a frame on a fast machine, which also broke the copy check of
  `tools/frd-check.py` under KVM.
- The assistant uses Claude Opus 5.6, whose requests and answers Anthropic
  keeps for 30 days, or longer when flagged (Anthropic's policy as of
  December 2026); the storage optimization uses Claude Sonnet 5.6.
- Roadmap: six new milestones (A15 origin of an agent's action, A16 MCP, M36
  installing next to another system, M37 disks from other computers, M38
  Wi-Fi, V9 Linux programs on the desktop), and M33 (the store) records the
  approach chosen for later: Windows programs through winget's manifests.
- The Task Manager's network capability is look-only (SEC8): netd answers
  it only for the traffic counters and the status, and refuses every other
  request, so the Task Manager cannot open connections.
- Notification cards no longer take the keyboard: what is being typed keeps
  going to the window it was in.
- Backups: the passphrase and the destinations' passwords, keys and tokens are
  saved encrypted (with the user's password when there is one, see "Secrets
  on the disk"; without one, the key is on the same disk). Backups no longer
  hold the AI agents' saved keys or the remote desktop's key. Backups made before
  may still hold them until they are removed; whoever has the passphrase or
  the recovery code can read them.
- The taskbar floats by default, at the bottom, with soft icons
  (ADR-0069): the look chosen for FoddiOS. A saved appearance that names
  a taskbar style keeps it; one saved before the taskbar settings
  existed gets the new default. Settings > Appearance > Taskbar brings
  back the bar from corner to corner and the coloured tiles.
- The floating taskbar has round corners instead of round ends, and no
  light rim (ADR-0069); soft icons are a faint neutral tile with the glyph
  in a shade of the app's colour.

### Fixed
- The account boot tests press a key at the lock screen only after the
  shell says it is locked: on a busy machine the key could come first and
  go to the desktop, so the sign-in screen never opened.
- The network boot test gets 640 MiB, like the desktop one: with every
  Windows test program running at once, UEFI's 407 usable MiB ran out.
- Boot tests no longer click beside their target on a busy machine: after
  moving the pointer to the top left corner they wait until the display
  server says it is there, since QEMU adds motion it has not sent yet to
  the next move. The display server prints that line.
- The virtual machines test waits up to five minutes for the Linux guest
  to shut down and never clicks Stop again: a second click started the
  machine anew on a slow emulated disk.
- Two backups made in the same second, or around a small clock correction,
  keep their order. Before, the newer one could be listed as the older, and
  a plan that keeps only the last backups could delete it.
- A click on the Start menu (or another glass panel of the desktop) could
  go to the desktop or the window behind it when it came while the shell was
  drawing the panel again, for example right after the pointer moved over
  it; on a slow or busy computer this happened often enough that the menu
  seemed frozen. Glass panels now always take the clicks on them.
- When the assistant brought a window to the front that was already in front,
  the desktop hid it instead.
- The Start menu fits the screen again: with Mail and Calendar in it, its top
  with the padlock was cut off on screens 800 pixels high or less. The rows
  get lower when they would not all fit.
- The SMB server answers the pings (ECHO) that idle clients send outside
  their session.
- eventd writes the events to the disk before the day's long log, and that
  log in parts, so errors no longer wait behind it on a slow disk; it says
  when the journal cannot be written.
- The FAT32 server takes free clusters in runs and writes the ones that
  follow each other with one request: adding 64 KiB to a file on a disk
  with 512-byte clusters took more than 800 disk requests.
- The crash test's boots may last up to six minutes, so that eventd has
  time to save its errors on a slow emulated disk; they still end as soon
  as every expected line is there.
- eventd says when an error reached the journal on the disk, and the crash
  test waits for that before it stops the machine: on a slow disk the test
  could stop it before the write. The crash test's journal checks now say
  what failed instead of stopping silently.
- The desktop test no longer types into the Start menu before it opens:
  `app:` waits for the shell's answer to its own Ctrl+Escape, not for an
  older "start menu open" line. The shell now logs when the Start menu
  closes and when a click in it hits nothing, to tell a missed click from
  a stalled shell.
- The kernel's log ring holds 256 KiB instead of 64 KiB: on a slow disk
  eventd could wait so long at boot that lines were overwritten before it
  read them, and an error went missing from the journal.
- Programs get a 192 KiB stack instead of 128 KiB: Settings, with the
  Sound, Devices and History pages together, ran out of stack on the
  Appearance page.
- The boot tests wait for the Start menu to open before they type an app's
  name, instead of a fixed half second: on a busy machine the first letters
  went to the window in use. They also wait up to three minutes, not one,
  for each line they expect. The R710 test lets the disk settle
  five seconds before it checks it, and the weather screenshot waits four
  seconds after the forecast arrives instead of one and a half. The
  virtual machine snapshot boots, the installed-system boots and the crash
  test's journal check allow for slow emulated disks, and the registry
  test program waits up to two minutes for its child process. The test
  guest of the virtual machine tests tries a ping for 15 seconds, not 5,
  answers its neighbour for 20 seconds after the neighbour's first ping,
  and the USB boot may last eight minutes; the Task Manager screenshot
  waits three seconds after the filter is typed. The shell and healthd
  log when a call to healthd or the disk takes two seconds or more.
- `make test-boot` runs in four parts (`test-boot-desktop`, `-devices`,
  `-health`, `-vms`): as one recipe it had reached the shell's 128 KiB
  limit for a command, and the local gate now runs the parts side by side.
- tools/qemu-keys.py has `untilN:TEXT` for steps that take minutes by
  themselves: the Linux guest of the virtual machines test may take ten
  minutes to come up under emulation, and its boot twenty.
- A program that ends while it plays or records no longer keeps its sound
  streams (ADR-0090).
- Virtual machines on the external switch get answers with Intel and Realtek
  network cards too: the drivers only received frames for FoddiOS's own
  address.
- Files: a name typed quickly is no longer split in two when the machine is
  slow to redraw between letters.
- A backup plan that has never run waits five minutes after it is set up before its schedule runs it, so the first backup is the one asked for and not a second one started by the timer.
- The remote desktop test bounds the bytes of a copied frame per pixel the window moved, so a slow machine that joins pointer steps into one frame no longer fails it.
- Windows programs: the work area (what a maximized window fills, `SPI_GETWORKAREA`, `GetMonitorInfo`) now leaves exactly the space the taskbar keeps on its edge, docked or floating, and follows the bar when it moves (ADR-0069); it used to keep a fixed 30 px at the top and 80 px at the bottom.

## [1.1.0] — 2026-12-20

Everything merged into `develop` since 1.0.0. Highlights: local language
models and more AI agents with usage budgets, backups (folders, WebDAV,
S3-compatible storage, SMB), remote desktop (FoddiOS Remote, our own
protocol; a Windows client is in progress and not published yet), TCP with
loss recovery and congestion control, first steps in running some Windows
programs (sockets, WinHTTP, bcrypt, the first 32-bit programs; see
`docs/WINDOWS_COMPAT_PLAN.md`), Games,
Calculator, Terminal, notifications, a security log and a redesigned
Settings. Experimental: try it in a virtual machine.

### Added
- Soft app icons on the taskbar (ADR-0069): Settings > Appearance >
  Taskbar > Icons has a third choice, "Soft", a light tint of each app's
  colour with the glyph in a shade of that colour. Coloured tiles stay the
  default.
- netd's TCP has congestion control (RFC 5681, NET2 step 2, ADR-0076): a
  congestion window with slow start and congestion avoidance limits the
  data in flight, and is cut after a loss, so a lossy link is not flooded
  again right after a drop.
- Plan for an NVIDIA GPU driver, `nvgpu` (ADR-0049): legal review of
  NVIDIA's MIT-licensed open kernel modules and GSP firmware, and milestones
  G1–G3 (GSP boot, modesetting, acceleration) in the roadmap.
- Hardware test session (ADR-0049): a boot menu entry, "FoddiOS:
  hardware test (internal disks are read only)", where every write and TRIM
  to the internal disks (SATA, NVMe, RAID, virtio) is refused; USB disks
  stay writable; `make test-readonly` checks that a SATA disk image comes
  out unchanged.
- `foddi-nvgpu::firmware` (ADR-0049): the GSP firmware files each supported
  chip needs (version 570.144, pinned linux-firmware commit, sizes and
  SHA-256) and an ELF section reader for the GSP image.
- The health monitor no longer counts one jump in a program's memory as a
  leak (memory growth needs at least two rises in the window), so a
  driver taking its firmware buffers is not offered for ending; `nvgpu`
  is also protected from automatic ending.
- Settings > About > Graphics card, G1 step 3c (ADR-0049): with an NVIDIA
  card, the page explains that the firmware is NVIDIA's, shows NVIDIA's
  licence whole (in English, as published) when asked, and downloads the
  firmware only after Accept, which works once the text has been read to
  its end. Only Settings can accept; the download shows its progress.
- `nvgpu` firmware download, G1 step 3b (ADR-0049): on request the driver
  downloads NVIDIA's firmware licence from linux-firmware and checks it by
  SHA-256; only after the licence is accepted does it download the GSP
  firmware files into memory, refusing any file whose size or hash differs.
  The network boot test checks the order against a stand-in server
  (`gpu-check`).
- `nvgpu` driver, G1 step 1 (ADR-0049): `devmgr` starts it for NVIDIA display
  controllers; it reads the boot registers and logs the chip (for example
  GA104, Ampere) without touching the screen. Register definitions are
  generated from NVIDIA's MIT headers by `tools/nvgen/gen_regs.py`.
- Containers, step 2 (ADR-0056, milestone V7): `containersd` pulls OCI
  images over HTTPS (bearer tokens, image indexes, linux/amd64 manifests,
  configurations and layers) into a content-addressed store in
  `FoddiOS/containers`, checking every blob against its digest; the boot
  test pulls from a stand-in registry and refuses a damaged image and one
  whose layer would leave its tree.
- A taskbar you can move and restyle (ADR-0069): Settings > Appearance >
  Taskbar puts it at the bottom, at the top (slimmer), on the left or on
  the right; "Floating" turns it into a pill with round ends; icons can be
  coloured tiles or minimal one-colour icons, rounded squares or circles,
  on the bar only or in the whole system. Maximized windows, the Start
  menu, the calendar and the cards follow the bar.
- Frosted glass (ADR-0070): the taskbar, the Start menu, the calendar and
  the cards blur what is behind them. Programs ask the display server for
  it with `SURFACE_GLASS`; the blur (`foddi_gfx::frost`) reads and writes
  each pixel once, so its cost grows only with the area.
- `make lint` runs `tools/check-respect.sh` (WF2, ADR-0066): it fails when a
  string in `locale/` reads as advertising (reviewed phrases in English and
  Italian in `tools/respect/promo-words.txt`) or when the system's code
  names an internet host missing from `tools/respect/outbound-hosts.txt`,
  which says for each host which service contacts it and when.
- Encrypted key store (ADR-0064, step 3): the Claude key and the keys of
  other agents are kept sealed with ChaCha20-Poly1305 under a device key in
  `FoddiOS/agent-keys.bin`, no longer as text; a key saved as text by an
  earlier version is moved into the store at the next start. The device
  key is on the same disk (`FoddiOS/device-key`): this keeps keys out of a
  copy of the store file, not from someone who has the whole disk (see
  ADR-0064, Keys).
- AI agents (ADR-0064, step 2, first part): a client for services with an
  OpenAI-compatible API (`foddi-chatapi`), and the diagnosis of an incident
  goes to the agents the user assigned to the analysis task, in order,
  with Claude as one of them.
- Settings > AI agents > Agents and tasks (ADR-0064, step 2): add OpenAI,
  Kimi (Moonshot AI) or any service with a compatible API as an agent,
  with its key, and choose which agents diagnose incidents and in which
  order. Before an agent is saved the page says where the requests go and
  under whose terms. The key goes straight into the encrypted store and is
  forgotten when the agent is removed or pointed at another service.
- A model on this computer as an AI agent (ADR-0064, ADR-0055): Agents and
  tasks can add a local model by its file name; an incident it is given is
  diagnosed on the machine, with nothing sent and no charge. If the model
  cannot answer, the incident goes to the next agent of the task, which may
  be a service, under that agent's notice. A report too long for the model's
  context is cut at its end.
- Virtual machines app and manager (V5, in progress, ADR-0015): `vmmd`
  keeps each virtual machine's settings in its own folder on the disk,
  runs one monitor per running machine and starts the machines marked
  "start with FoddiOS" at boot. The Virtual machines app (English and
  Italian) lists the machines, creates new ones, changes their guest,
  network switch, memory and start option, starts and stops them, and
  shows a machine's screen in a window.
- An animated first start (ADR-0075): the welcome screen sits on the
  moving wallpaper, its panel rises into place, and after the name a
  greeting ("Hello, <name>") rises over the wallpaper before the desktop
  opens. With animations off both are skipped.
- Settings has a Home of its own: a greeting, a "This computer" card with
  one status line each for displays, Claude and updates, and four shortcut
  tiles. The sidebar shows FoddiOS and its version (two lines) on top and
  the user at the foot; "Network & internet" is now "Network". The Home
  page has its own layout and wording.
- Wallpapers that move and follow the theme (ADR-0068): Aurora (the new
  default) and Currents are animated, Glow and Plain stand still; all take
  their colours from the theme and the mode. Settings > Appearance >
  Background picks one; the lock and sign-in screens show it too. A moving
  wallpaper never uses more than about an eighth of one processor.
- FoddiOS Remote for Windows, full screen (ADR-0063, days 10-11; tried
  with one monitor under Wine, not yet on a Windows computer): Ctrl+Alt+Enter
  or the window's menu gives the FoddiOS machine one screen for each
  monitor of the Windows computer, each with the monitor's own pixels
  whatever its scale; a bar at the top edge turns single monitors on
  and off, goes back to a window, minimizes or disconnects; a FoddiOS
  window is dragged from monitor to monitor; the system key, Alt+Tab,
  Alt+Esc, Ctrl+Esc and Alt+F4 go to the FoddiOS machine while in full
  screen; the form follows the monitor's scale. While in full screen
  the program asks Windows to show it every key press so that it can
  take these keys; it looks at them only while a FoddiOS Remote window
  is in front, passes all others on untouched, and stores nothing.
  Ctrl+Alt+Del always stays with Windows; Ctrl+Alt+Enter or the bar
  leaves full screen.
- FoddiOS Remote for Windows, first version (ADR-0063, days 8-9; tried
  under Wine, not yet on a Windows computer): `clients/windows`
  builds `foddios-remote.exe` with MinGW-w64 (`make remote-client`): one
  resizable window with a form for the computer, the user and the
  password, a question about the server's fingerprint the first time
  and a warning when it changes, then the FoddiOS desktop as large as
  the window, with keyboard (key positions, AltGr), mouse and wheel;
  English and Italian.
- FoddiOS Remote Desktop client core (ADR-0063, day 7): `clients/core`
  (`foddi-frd-client`: the connection with trust by fingerprint,
  sign-in, monitors, the screens' pictures built from frames, input; no
  window system, `no_std` with `alloc`) and `clients/headless`
  (`frd-headless`, a client without a window that saves the screens),
  which the server boot test runs with three monitors. The TLS client
  can trust a server by its certificate's fingerprint (`Config::pin`).
- FoddiOS Remote Desktop copies (ADR-0063, day 6): a window that is
  dragged, or moved by its program, and content a program says it
  scrolled (the browser does) reach the client as one copy instruction
  when the display server reports the move and at least half of the
  pixels agree; of a changed tile only the rectangle that differs
  travels. In the boot test a dragged window's content typically costs no
  tile bytes; its shadow over the wallpaper still does (about 24 KB a
  frame; about 39 KB in a one-off measurement with copies turned off).
  The plan's target of a few kilobytes per frame is not met yet.
- FoddiOS Remote Desktop codec, first layers (ADR-0063, day 5): only
  tiles that changed travel, as one colour, a small palette with run
  lengths, or our own DEFLATE stream per screen; in the boot test the
  first picture of three 800 x 600 screens (a mostly empty desktop) takes
  about 1.5 % of its raw size; other content will differ.
- FoddiOS Remote Desktop input (ADR-0063, day 4): keys with the layout of
  the client's keyboard, typed text, and windows dragged between the
  client's screens, checked at boot.
- FoddiOS Remote Desktop sign-in (ADR-0063, day 3): the machine's
  administrators (users marked so in `FoddiOS/accounts`, ADR-0067) sign in, wrong passwords pause sign-in, and the server
  keeps its key and certificate so its fingerprint stays the same.
- FoddiOS Remote Desktop, first working server (ADR-0063, day 2):
  `remoted` shares the desktop over TLS with the protocol of
  `docs/abi/frd.md` (crate `foddi-frd`), one screen per monitor of the
  client, with a test account only for now; `tools/frd-check.py` is an
  independent client for the boot tests.
- Remote screens in the display server (ADR-0063, day 1): screens that
  exist only in memory for a remote desktop session, a shared list of
  changed rectangles and absolute pointer input; first draft of the
  FoddiOS Remote Desktop protocol in `docs/abi/frd.md`.
- TCP recovers from lost segments (ADR-0076): segments that arrive early are
  kept and joined, three duplicate acknowledgements resend at once, and the
  retransmission timeout follows the measured round-trip time; the network
  test moves 24 MB through a lossy link.
- Chat and calls between devices, step 1 (A11, ADR-0059): `libc/talk`, the
  FoddiOS Talk protocol library with the Noise XX handshake and transport
  (checked against the Cacophony test vector), message framing, chat
  messages, the 20-digit safety code and the contact list format.
- Updates without a restart (ADR-0053): when an update changes only apps and restartable
  services (`timed`, `healthd`, `securityd`), FoddiOS applies it at once; init restarts the
  services from the new image and Settings > Updates says so. Other changes still wait for a
  restart. `tools/release.py --member` replaces one program in a release.
- Backups to any storage, step 1 (S7, ADR-0058): the host-tested crate
  `libc/backup` (`foddi-backup`) with an encrypted, deduplicated, versioned
  repository format (content-defined chunks, ChaCha20-Poly1305, passphrase
  and recovery code), backup, restore, retention and prune, checks, and
  replication across several destinations with failover.
- `backupd`, the backup service (S7 step 2): plans with a schedule and
  retention, backups to folders on a USB disk or another volume with a
  replica, restore of a snapshot, a folder or one file.
- Settings > Backup (S7 step 2b): set up backups of the disk to a folder
  with an optional second copy, see the recovery code, the destinations and
  the versions, back up now and restore a version.
- Backups to WebDAV and S3-compatible storage (S7 step 3): Nextcloud and
  NAS boxes, Amazon S3, MEGA S4, Backblaze B2, MinIO (S3-compatible), over
  HTTPS; checked in the network boot test against stand-in servers, not yet
  tried against the real services.
- Settings > Backup can set up WebDAV and S3-compatible destinations (S7
  step 3b: address, account, password or keys, region) and has a Forget
  button (a second click confirms) that forgets the plan with its saved
  passphrase and secrets (the backups themselves stay where they are);
  the Claude API key and the web panel key are left out of the backups.
- Backups to SMB shared folders (S7 step 4): meant for a NAS, a Windows PC or
  another FoddiOS, over SMB 3 with signing and, when the server agrees,
  encryption; tested so far only against FoddiOS's own SMB server (network
  boot test).
- Claude can read the state of the backups (S7 step 6, tool `backup_status`,
  read only: it cannot change, run or restore backups).
- The desktop shows a notification when a backup fails (S7 step 6).
- Games (ADR-0079), a new app in the Start menu: chess and Italian
  draughts against the computer at three levels (pick a side, take moves
  back), and Sunset Lap, a calm 3D drive against five other cars on a coast
  road at sunset (arrows to steer, accelerate and reverse, space to brake).
  All game graphics are drawn by FoddiOS, the drive by a new software 3D
  renderer.
  New display event `KeyUp` (14): programs now see key releases.
- Local language models, first step (ADR-0055, milestone A13): `libc/llm`, an
  engine for GGUF model files written from scratch (weight formats F32, F16,
  BF16, Q4_0 to Q8_0, Q4_K, Q5_K, Q6_K; SentencePiece and byte-level BPE
  tokenizers; Llama and Qwen 2 models; chat formats; SSE2 inner loops), checked
  against a Python reference on tiny random models (`tools/llm/mktiny.py`).
- `llmd`, the local model service (ADR-0055): loads GGUF models from
  `FoddiOS/models` and writes answers in short slices, reusing the cache of
  earlier turns (`libfoddi::llm`); a heap for programs that use `alloc`
  (`libfoddi::heap`). llmd also downloads models over HTTPS, resumes broken
  downloads and keeps a file only when its size and SHA-256 match.
- Local models app (`apps/models`, ADR-0055): catalog of three Apache-2.0
  models with pinned SHA-256, download with progress and resume, and a chat
  with the chosen model; a notice that downloads come from Hugging Face.
- AI agents, usage and budgets (ADR-0064, step 1): the Claude section of
  Settings is now "AI agents", with a "Usage and budget" page: tokens and
  estimated cost of each feature (diagnosis, storage optimization, the
  user's chats) and provider for today and this month, and daily and
  monthly limits ($0.25 and $3.00 by default) that stop the system's own
  AI work when reached. Background work uses cheaper models (Claude Haiku
  5.5 for diagnoses, Claude Sonnet 5.5 for the optimization), the prompt
  cache where it pays, and does not ask again about an incident it
  diagnosed in the last week. Costs are estimates from the providers'
  public price lists.
- Calculator app (standard and scientific, memory, history, degrees, radians
  and grads) and Weather app with Open-Meteo data (place search, saved places,
  48-hour and 10-day forecasts, an hour-by-hour list, a world map with wind, temperature, rain,
  cloud and pressure layers), on a new math library (ADR-0057, M34).
- History of automatic repairs (ADR-0061): healthd writes each fix to
  `FoddiOS/actions.log`; Settings > System > Health > History lists them.
- Idle-memory repair (ADR-0061): a desktop program kept out of sight for 15
  minutes while it holds 128 MiB or more is proposed for ending (or ended,
  under the Automatic rule).
- Disguised downloads moved to the quarantine under the new
  `suspicious-file` rule (ADR-0061), with Undo in Settings > System > Health >
  History; every quarantine is logged in the history.
- Unused network services closed under the new `exposed-service` rule
  (ADR-0061): the NFS ports while NFS allows no network, with Undo in the
  History.
- Task Manager Performance view (ADR-0072): live animated charts of the
  processor (per core), memory, each disk, the network, graphics and the
  sensors, with processor speed, temperatures (Intel and AMD), interrupts,
  system calls, transfer rates and up time; new `sys_perf` system call and
  I/O counters in the block drivers, netd and the display server.
- Terminal: a new app in the Start menu with `ls`, `cd`, `pwd`, `cat`,
  `echo`, `ps`, `kill`, `ping`, `uptime` and `clear`, command history and
  paste; `ask` or any sentence goes to Claude, which answers in the
  terminal. Its messages are in English and Italian.
- Notifications: new notices show as a card above the taskbar and stay in
  a list behind the new bell icon (dot for unseen ones, "Clear all"); a
  failed check for updates and an update ready to install are notified,
  as disk alerts already were (ADR-0065).
- Windows programs, day 15: fonts and more common dialogs. Font
  enumeration over the bundled Geist faces, `GetTextExtentExPoint`,
  `GetCharWidth32`, `GetCharABCWidths`, `GetGlyphIndices`, private fonts;
  `ChooseColor`, `ChooseFont`, `PrintDlg` and `PageSetupDlg` (no printer);
  the Common Item Dialog (`IFileOpenDialog`, `IFileSaveDialog`,
  `IShellItem`). Text in Windows programs advances by whole pixels, so
  character widths add up to text extents. xnote.exe has a Format menu.
- Windows programs, day 16: the shell. `ShellExecute(Ex)` opens folders
  and documents in Files and starts programs; `SHFileOperation` copies,
  moves, renames and deletes with wildcards; shell links (`.lnk`) through
  `IShellLink` and `IPersistFile`; item ID lists, `SHGetFileInfo`,
  `SHBrowseForFolder` and `DragQueryFile`. Files can be started for a path
  and then shows only the viewer. xnote.exe opens its file in Files (Ctrl+E).
- Windows programs, day 17: Windows Sockets, part 1 (WS2_32). TCP and UDP
  sockets over netd with blocking and non-blocking calls and `select`,
  `getaddrinfo`/`GetAddrInfoW`, `gethostbyname`, `getnameinfo`, the
  address helpers. netd has UDP sockets for programs (`UDP_OPEN` to
  `UDP_CLOSE`), and Windows programs started from the desktop or by other
  Windows programs reach the network.
- Windows programs, day 18: Windows Sockets, part 2 and iphlpapi.
  `WSAEventSelect` and `WSAWaitForMultipleEvents`, `WSAPoll`,
  `WSASend`/`WSARecv` with buffer arrays, IPv6 listeners that take IPv4
  peers; `GetAdaptersAddresses`, `GetAdaptersInfo`, `GetBestRoute`,
  `GetIfTable2` and `GetNetworkParams` describe the network card. A port
  opened in Settings > Firewall may now be used by programs.
- Windows programs, day 19: HTTP and HTTPS for programs through WinHTTP,
  WinINet and `URLDownloadToFile`, with certificates checked against the
  bundled roots.
- Windows programs, day 20: cryptography through bcrypt (hashes, HMAC, AES,
  PBKDF2, random numbers), the CryptoAPI and crypt32 (certificate stores,
  chain checks, Base64), and DPAPI (experimental and unaudited; its key is
  kept unencrypted in the user's registry hive, so it is only as safe as
  the disk's access rules).
- Windows programs, day 21: the first 32-bit (x86) programs run. The
  kernel offers 32-bit code a segment of its own, and winrun loads PE32
  images below 4 GiB and calls the system for them through thunks
  (ADR-0081).
- Windows programs, day 22: ordinary 32-bit C programs built with
  MinGW-w64 run, with the C runtime, `printf`, `qsort`, `setjmp` and
  thread-local storage. The 32-bit thunks are generated from the
  functions' signatures; the kernel gives each thread an FS base
  (`set_fs_base`) for the 32-bit TEB.
- Windows programs, day 23 (first part): 32-bit programs handle
  exceptions with `__try`/`__except`/`__finally` (the x86 SEH chain and
  `_except_handler3`), including processor exceptions, and run threads.
- Windows programs, day 23 (second part): 32-bit Visual C++ programs
  throw and catch C++ exceptions (`__CxxFrameHandler3` and
  `_CxxThrowException` for x86), with destructors run while unwinding.
- A security log (SEC6, ADR-0078): eventd copies refused connections, wrong passwords,
  refused requests and refused updates to `FoddiOS/security.log`, shown in Settings >
  Security > Security log.

### Changed
- Buttons and segmented controls drawn by the shared toolkit
  (`ui::button`, `ui::segmented`) are pills (ADR-0080, step 2).
- Settings has a layout of its own (ADR-0080): the menu and the window
  share one frame, the page is a rounded sheet set into it, each section
  has a quieter title with one line that says what the page is for, and
  cards are rounder.
- The terminal no longer copies file and folder names to the system log
  (LEG10): the paths given to `cd`, `ls` and `cat` and the names of
  unknown commands are left out of the log, and what `pwd`, `cd`, `ls`,
  `cat` and `ps` print, error messages included, is logged only as counts,
  so none of it can reach a Claude diagnosis of the journal.
- What goes to Claude for a diagnosis or a system tool also loses unquoted
  paths on the user's volumes (`/disk/...`, `/usb/...`, `/vol2/...`) and on
  Windows drives (`C:\...`), spaces included, and paths in double quotes
  (LEG11, ADR-0042), network paths (`\\host\share`), and in the lines of
  the file-sharing and remote-access servers (smbd, nfsd, remoted, webadmin)
  every quoted file, share, account or machine name and the clients'
  addresses, which may be other people's (LEG12). nfsd now quotes the
  folder a client mounts.
- Settings: the user at the foot of the menu is on one line, so it no
  longer sits on the last menu row (Backup), and Home's status line for
  the AI section uses its new name, "AI agents".
- init: with more than 62 services, the end of smbd (sharing off) read as
  a power button press and shut the machine down; services now share
  notification bits and init checks which one really ended.
- Programs get a 128 KiB stack instead of 64 KiB: Settings, with the
  wallpaper preview, the usage page and the repair history, ran out of the
  old one and was killed when it opened.
- The README no longer shows the Settings home page, which is being redesigned.
- A program can be started with up to 32 capabilities (was 16): the shell
  now holds 19, with the backup, virtual machine and local model services
  and the NVIDIA driver (`libfoddi::process::MAX_GRANTS`).

### Fixed
- The virtual machine network test no longer fails now and then on a busy
  build machine, when one test machine starts late: the two NAT machines
  try each other longer, and each keeps answering pings until the other
  has pinged it (at most a minute), instead of for a fixed time.
- The kernel frees an ended thread's memory as soon as another thread has
  waited for it, so the user tests no longer fail now and then with "out
  of memory" right after `hog`.
- `tools/mklinux-guest.sh` moves the Linux test guest's files into place only
  when they are complete, so a failed initramfs build is redone by the next
  `make` instead of leaving a guest that panics.
- The Linux VM test no longer fails when a late kernel message lands in the guest's
  prompt: the guest's init keeps kernel messages off the console.

## [1.0.0] — 2026-12-18

The first public release, with a ready-to-boot ISO on GitHub Releases
(`foddios-1.0.0-x86_64.iso`, ADR-0050). Experimental: try it in a virtual
machine. Installed systems update themselves from the newest GitHub
Release (`docs/RELEASING.md`).

### Added
- Automatic updates from GitHub Releases (ADR-0077): every image checks
  `https://github.com/foddai0/foddios/releases/latest/download` by default,
  and the updater follows HTTPS redirects.
- An updated vision (`VISION.md`: AI inside, not bolted on, and eight principles for AI in
  the system) and a 30-day plan to the public 1.1 launch with twelve scheduled lanes and launch
  drafts (`docs/PLAN-30-DAYS.md`, `docs/launch/`, ADR-0060).
- Bundled apps that update on their own (ADR-0052): the browser lives in
  `apps/browser` with its own version (1.0.0) and package; installed
  systems install newer apps from the release without a system update, the
  shell starts the newest copy, and Settings > Updates lists the apps. New
  system call `proc_spawn_image` (56).
- The app registry (ADR-0054): every app has an `app.txt` (names in
  English and Italian, icon, colour, service, order, pinned); the Start
  menu and the taskbar are built from them, and apps can keep their own
  string catalogs. The Start menu searches as you type, and Ctrl+Escape
  opens it from anywhere. Boot tests open apps with `app:<id>`.
- Settings > Updates: "Restart by itself at night", for servers (off by
  default).
- The power button (ADR-0071): pressing it, or an "ACPI shutdown" from a
  hypervisor, shuts FoddiOS down like Start > Shut down; machines with
  hardware-reduced ACPI can power off through the sleep control register
  (not yet tried on such a machine).
- Linux virtual machines (V3, ADR-0015): the virtual machine monitor boots
  a Linux kernel directly (64-bit boot protocol) and emulates a 16550
  serial console, two 8259 interrupt controllers, an 8254 timer, the CMOS
  clock, a PCI bus, a virtio disk backed by an image file, a virtio
  network card on the virtual switch, both with interrupts, and an
  800x600 framebuffer. The boot test starts a small Linux with BusyBox in
  a VM: it reaches its shell, reads and writes its disk, gets an address
  by DHCP, pings the gateway and draws its console on the screen.
- Internal and NAT virtual switches (V4, ADR-0015): besides the external
  switch, a virtual machine can join an internal network with FoddiOS
  only (192.168.138.0/24) or the NAT network (192.168.137.0/24), where
  FoddiOS gives addresses by DHCP and carries the machines' TCP, UDP and
  ping traffic out from its own address. The boot tests ping between
  machines and FoddiOS on every switch, and the Linux guest reaches a
  server on the host through the NAT switch.
- Security watch: a `security-watch` agent for Claude Code
  (`.claude/agents/security-watch.md`) reads public vulnerability sources
  twice a week, maps them to FoddiOS components and audits the matching
  code; public reports in `docs/security/reports/`, serious findings in
  private advisories (ADR-0074).
- Containers, step 1 (ADR-0056, milestone V7): `foddi-oci` reads OCI image
  references, digests, image indexes, manifests and configurations, registry
  token challenges, and applies tar layers with whiteouts onto a file tree,
  refusing paths that would leave it.
- Disk Manager app and automatic disk optimization with Claude (ADR-0031):
- Users, groups and shared folders (S6, ADR-0067): `FoddiOS/accounts` with
  per-user and per-group read or read-write access; the web panel signs in
  by user name and manages users, groups and shared folders; every user can
  change their password; an "HTTPS only" switch sends HTTP to HTTPS. SMB
  signs in every user and opens only the folders they may use; NFS exports
  the shared folders marked for it; a Linux kernel NFS mount reads and
  writes them (S3 done).
- Server console (S2): the ISO's "FoddiOS Server" entry starts `srvcon`
  instead of the desktop; the screen shows how to reach the web panel, the
  setup code, the shares and the certificate fingerprint.
- Weekly research of Windows user feedback (ADR-0066): first report in
  `docs/research/windows-feedback/`, an index of complaints with the FoddiOS
  answer, and backlog tier W (WF1-WF11).
- Release image (ADR-0050): `make release-iso` builds
  `build/release/foddios-<version>-x86_64.iso` and its SHA-256 sum, the
  file attached to each GitHub release. It starts none of the boot checks
  (`fs-check`, `disk-check`, `sys-check`, the Windows test programs,
  `net-check`), so it leaves the user's disk as it was; `make
  test-release` boots it in BIOS and UEFI and checks that.
- Remote administration and sharing switch on Settings > System
  (ADR-0051): the web panel, SMB and NFS start only when it is on. It is
  off on a fresh disk, so a new machine listens on nothing; a change takes
  effect at the next restart.
- The FoddiOS design system (ADR-0062): Maestrale blue in dark mode is the
  default look; a shared motion module (`foddi_gfx::anim`: durations,
  easing curves, timelines) that follows a new "animations" setting saved
  in `FoddiOS/appearance`; chart series colours (`ui::color::series`).
- Plan for a remote desktop with several screens (ADR-0063, roadmap
  milestone S8): FoddiOS Remote Desktop, a protocol of our own with a
  client for Windows and for FoddiOS, so a FoddiOS machine without a
  monitor is used from a PC, with one FoddiOS screen per monitor of the
  client.
- Disk Manager app and automatic disk optimization with Claude (ADR-0048):
  disk kind, temperature, wear and usage per disk, safe eject, RAID 1
  creation, defragmentation of hard disks and TRIM of SSD/NVMe/virtio
  disks; Settings > Optimization runs it on a schedule, with Claude or
  built-in rules, within the user's rules.
- Legal review: a `legal-reviewer` agent for Claude Code
  (`.claude/agents/legal-reviewer.md`) checks every change before it is
  pushed for licences, copyright, trademarks, privacy and the legal side of
  security (ADR-0043). After its first full audit: `NOTICES.txt` with every
  licence text in the ISO and the update package, `SECURITY.md`, privacy,
  security and trademark sections in the README, a trademark notice in the
  About window and a privacy note on the Claude connect screen.
- `tools/check-private.sh`, run by `tools/pre-push` and `tools/local-gate.sh`:
  a push is refused if a new commit uses any identity other than the GitHub
  noreply address, or the changes hold a key, a token or a personal e-mail
  address (ADR-0043).
- A new roadmap for an AI-native FoddiOS, the A track (ADR-0031): system
  health and self-repair with Claude, a security center, a home network
  manager, activity memory and voice.
- System journal (A1, ADR-0032): the kernel keeps its log in a 64 KiB ring
  (`log_read`, system call 52); the new `eventd` service writes every line to
  `FoddiOS/journal/<date>.log` and the events that matter (crashes,
  restarts, errors, warnings) to `FoddiOS/journal/events.log`, kept 14 days,
  and reports at start what the previous boot recorded. Claude reads them
  with its new `system_events` tool.
- Health monitor (A2, ADR-0033): `healthd` samples processor, memory, disk
  and every program, and reports incidents (memory that only grows, a
  program hogging the processor, low memory, a full disk) to the journal.
  Claude reads it with the `system_health` tool.
- Repair rules (A3 step 1): Off, Ask or Automatic per family in
  `FoddiOS/repair-rules`; with Automatic a leaking program is ended. System
  services are never ended automatically.
- Under "Ask" a card on the desktop offers "End program" or "Ignore"; Settings >
  System > Health shows the processor, memory and disk and sets the rules
  (it replaces the "Power" placeholder row).
- Claude explains incidents (A3 step 3, ADR-0034): an opt-in switch in
  Settings > Health; each incident, the health report and recent warnings go
  to Claude (at most 12 a day) and the explanation is kept in
  `FoddiOS/reports/<date>.txt`.
- Security Center, step 1 (A4, ADR-0035): the firewall recognises port scans
  (10 or more ports from one sender within 10 s) and netd reports each one as
  a warning in the journal.
- Security Center, step 2: the new `securityd` scans downloads folders every
  15 s and the disk every 10 minutes; known malicious files (for now the EICAR
  test file) go to `FoddiOS/quarantine` with an index, disguised programs
  (`fattura.pdf.exe`) and scripts in downloads folders are reported.
- Claude's new `security_status` tool reads the Security Center's report:
  findings, quarantine, the firewall's open ports and recent port scans.
- Home network map, step 1 (A5, ADR-0036): with the user's consent
  (`FoddiOS/network-discovery`), netd asks every address of its own private
  network who is there (ARP) every 10 minutes and remembers the devices with
  their maker; programs read them with `NET_DEVICES`.
- Settings > Network & internet > Devices: a switch to allow network
  discovery and the list of devices found (address, maker, MAC). Claude's
  new `network_devices` tool reads the same list.
- Home network map, step 2: the Security Center tries 12 common ports on
  each device found (Telnet, FTP, SSH, web panels, camera streams...),
  reads their banners and flags risks such as an open Telnet or an old
  camera web server; the map is saved in `FoddiOS/network-map` and Claude
  sees it.
- Security Center: the TCP ports this computer listens on, the service
  behind each (web panel, file sharing) and whether the firewall lets other
  devices reach it, in Claude's security report and on the Security page.
- Settings > Security: a score from 0 to 100 and the Security Center's
  findings (malicious and disguised files, port scans, risks and known
  vulnerabilities on the home network, ports open to anyone), each with
  what to do about it; Claude's security report starts with the same
  score (ADR-0044).
- Security Center: after CISA's catalog it searches the NVD for the makers
  and programs of the home network's devices and warns about critical
  vulnerabilities. This product uses the NVD API but is not endorsed or
  certified by the NVD.
- Security Center: once a day it reads CISA's catalog of known exploited
  vulnerabilities and warns when one is about a device on the home
  network (its maker or the product its banner names).
- Privacy (ADR-0042): before system data goes to Claude, MAC addresses
  are masked (the maker part stays), the user's name and the paths of
  personal files are removed; the Settings switches say what is sent.
- Devices on the home network can be named by asking Claude ("call the
  camera Ingresso"); Settings > Devices shows the names, the open ports and
  the risk of each device.
- Tools: `tools/docker-gate.sh` runs the merge gate in the pinned container
  (Windows with Docker Desktop too), with the parts of `make test` side
  by side (about 20 min instead of 31 on a 12-core PC), and KVM on request
  (`QEMU_ACCEL` in `tools/qemu-test.sh`); see
  docs/LOCAL-GATE.md. The
  Dockerfile now has every package the tests need.
- Dell PowerEdge R710 support (ADR-0037): a MegaRAID driver for the Dell
  PERC 6/i and H700 RAID controllers (LSI SAS1078 and SAS2108), the kernel
  log on COM2 with `com2` (the iDRAC's serial over LAN; the ISO's hardware
  report entry uses it), `make test-r710` on an emulated R710, and an
  installation guide in `docs/hardware/dell-poweredge-r710.md`.
- Date and time: the clock is set automatically from internet time
  servers (SNTP, IPv4 and IPv6, by the new `timed` service, every hour),
  and the CMOS clock is corrected too; 52 time zones with their daylight
  saving rules (Europe/Rome by default); Settings > Date & time shows the
  last sync, syncs now, turns the automatic time off and picks the server
  and the zone; a click on the taskbar clock opens a calendar with a
  button to those settings (ADR-0045).
- Appearance: Settings > Appearance picks light or dark mode and a colour
  theme (Orange, Maestrale, Violet); every app, the taskbar, the wallpaper
  and the window frames follow at once, and the choice is saved
  (ADR-0031). The interface now draws with semantic design tokens built on
  primitive colour ramps, and a host test checks WCAG AA contrast for
  every theme in both modes.
- Windows programs: the 30-day Windows compatibility program
  (`docs/WINDOWS_COMPAT_PLAN.md`, ADR-0040). Day 1: a real console screen
  buffer with text attributes, the console cell functions of kernel32
  (`SetConsoleTextAttribute`, `SetConsoleCursorPosition`,
  `GetConsoleScreenBufferInfo(Ex)`, `Fill/Write/ReadConsoleOutput*`,
  `ScrollConsoleScreenBuffer`, cursor info, titles, `CONOUT$`) and virtual
  terminal sequences (cursor movement, erasing, SGR colours, the title);
  the console window shows the 16 console colours.
- Windows programs, day 2: console input. Key records with virtual keys and
  scan codes (`ReadConsoleInput`, `PeekConsoleInput`, `WriteConsoleInput`,
  `GetNumberOfConsoleInputEvents`, `FlushConsoleInputBuffer`), character and
  line input modes with or without echo, Ctrl+C handlers
  (`SetConsoleCtrlHandler`, `GenerateConsoleCtrlEvent`) and `_getch`,
  `_kbhit` and friends of the C runtimes.
- Windows programs, day 3: the C++ exception tables of Visual C++ 2019 and
  later (`__CxxFrameHandler4` in `vcruntime140_1.dll`), `__fastfail` and
  `RaiseFailFastException` (the way `/GS` failures end a program),
  `setjmp`/`longjmp` with unwinding through C++ destructors, the exception
  state of the C++ library (`__current_exception`, `__uncaught_exceptions`,
  `_set_se_translator`) and the interlocked singly linked lists.
- Keyboard: the Italian layout (`è à ò ù ì`, AltGr for `@ # [ ] { } €`)
  next to US English. The `ENG` / `ITA` indicator next to the clock
  switches the layout with a click and the choice is kept on the disk
  (ADR-0041, backlog item D3). Keyboard drivers now report key positions
  and the display server applies the layout.
- Desktop: windows that can be maximized can also be resized by dragging
  their edges and corners, with double-arrow pointers over them; programs
  keep their own minimum size (backlog item UI2).
- Network: a manual IPv4 address (address and prefix, gateway, DNS server)
  in Settings > Network & internet > Connection, next to Automatic
  (DHCP). netd keeps it on the disk and uses it from the next start;
  Settings pings the gateway after saving (backlog item NET5).
- Windows programs, day 4: environment variables (the variables of a
  Windows session, `GetEnvironmentVariable`, `SetEnvironmentVariable`,
  `GetEnvironmentStrings`, `ExpandEnvironmentStrings`, `getenv`, `_putenv`),
  environment blocks and `STARTUPINFO` passed to child processes, child
  processes writing into their parent's console, files as inherited
  standard handles, `GetStartupInfo`, `CommandLineToArgvW`, temporary files
  (`GetTempPath`, `GetTempFileName`), `SearchPath`, `GetUserName` and
  `GetComputerName`.
- Windows programs, day 5: sharing modes (`ERROR_SHARING_VIOLATION`, kept
  by the FAT server's new `FS_SHARE` request), byte-range locks
  (`LockFile(Ex)`, `UnlockFile(Ex)`, `FS_LOCK`), file mappings of files and
  of memory (`CreateFileMapping`, `OpenFileMapping`, `MapViewOfFile`,
  copy-on-write views, `FlushViewOfFile`, coherence with `ReadFile` and
  `WriteFile`), `FILE_FLAG_DELETE_ON_CLOSE`, `GetFileInformationByHandle(Ex)`,
  `SetFileInformationByHandle` (rename, delete, end of file),
  `GetFinalPathNameByHandle`, `GetFileAttributesEx`, `FindFirstFileEx`,
  `CopyFileEx`, `GetDiskFreeSpace(Ex)`, `GetVolumeInformation`, drive types.
- Windows programs, day 6: named events, mutexes, semaphores and file
  mappings are shared by all Windows programs through the new `winobj`
  server (single-instance programs see `ERROR_ALREADY_EXISTS`), with
  `OpenEvent`, `OpenMutex`, `OpenSemaphore`, the `Create*Ex` functions and
  `WAIT_ABANDONED` for mutexes left by an ended thread or process.
- Windows programs, day 7: FoddiOS reports Windows 10 22H2 (10.0.19045)
  through `RtlGetVersion`, `GetVersionEx`, `GetVersion`, `VerifyVersionInfo`
  and the registry, following the manifest rules of Windows; VERSION.dll
  reads version resources (`GetFileVersionInfo`, `VerQueryValue`); ntdll
  gains counted strings, heap and memory functions, `RtlNtStatusToDosError`
  and the process, system and object queries.
- Windows programs, day 8: English and Italian locales following the
  FoddiOS language, with dates, times, numbers and currency formatted as on
  Windows (`GetDateFormatEx`, `GetNumberFormatEx`, ...), locale-aware
  string comparison and case mapping, the code pages 1252, 437 and 850,
  and `setlocale`/`localeconv` in the C runtimes.
- Task Manager: letters typed in quick succession select the first
  process whose name starts with all of them, as in Windows lists.
- Windows programs, day 9: local time and the Central European time zone
  with daylight saving (`GetLocalTime`, `GetTimeZoneInformation`,
  `SystemTimeToTzSpecificLocalTime`), the C runtime's `localtime`, `mktime`
  and `strftime`, the real processor count, caches and memory
  (`GetLogicalProcessorInformation`, `GlobalMemoryStatusEx`), and the user
  profile folders (`SHGetKnownFolderPath`, `SHGetFolderPath`).
- Windows programs, day 10: the COM runtime (`CoInitializeEx`,
  `CoCreateInstance` with in-process servers registered under
  `HKCR\CLSID`, `CoRegisterClassObject`, IMalloc, the global interface
  table, GUID strings and ProgIDs) and Automation basics: BSTR, VARIANT
  (copies and type conversions) and SAFEARRAY.
- Windows programs, day 11: the common controls of COMCTL32, part 1:
  image lists, the toolbar (images, text, check buttons, drop-downs,
  tooltips), the status bar, tooltips, the progress bar, the trackbar and
  the up-down control, `SetWindowSubclass` and `TrackMouseEvent`.
- Windows programs, day 12: the common controls of COMCTL32, part 2:
  the list view (all four views, columns, callbacks, sorting, selection,
  owner data, check boxes, custom draw), the tree view, the tab control
  and the header control.
- Windows programs, day 13: window management: `SetWindowPos` and its
  messages, tracking sizes, minimizing, maximizing and restoring, window
  placement, deferred positions, the z order of child and top-level
  windows, windows under a point, the monitor, DPI awareness, DWMAPI
  and UXTHEME basics.
- Windows programs, day 14: icons, cursors and bitmap images. `LoadIcon`,
  `LoadCursor`, `LoadImage` and `LoadBitmap` read group resources (8-bit,
  32-bit with alpha and PNG pictures), `.ico`, `.cur` and `.bmp` files;
  `CreateIconIndirect`, `CreateIcon`, `CreateCursor`, `CopyImage`,
  `GetIconInfo` and `DrawIconEx`; the cursor is chosen through
  `WM_SETCURSOR` and shown by the display server, which has new pointer
  shapes (text, wait, cross, hand, move, not allowed) that programs pick
  per window (`SURFACE_CURSOR`).

### Fixed
- The setup screen shows the real version (it said "0.1 preview"), and
  the welcome window says windows close with the X at the top right, not
  a red dot. Files names types the English way ("TXT File"; "File TXT"
  in Italian), and the browser's home page no longer says pictures and
  forms are missing.
- The update test could fail when the installed system restarted into the
  update within a second of printing its last expected line;
  `tools/qemu-test.sh` now accepts a system that ends by itself once every
  expected line is in its log.
- The registry's lock between Windows programs never locked when its
  mutex was the first named object (id 0 was taken for "none"), and the
  named-object server let only 32 processes hold one object; with more
  Windows programs at boot, registry writes were lost.
- The boot test's check that `mem_unmap` gives memory back measures the
  test program's own memory instead of the system's free memory, which
  dozens of Windows test programs change at the same time.
- Windows programs can no longer read FoddiOS's system folder (the API key,
  password hashes and the panel's private key); only `C:\FoddiOS\Registry`
  stays visible to them.
- The boot tests ran out of memory under UEFI with all the Windows test
  programs starting at once: the test machines now have 512 MiB (the
  health test keeps 256 MiB and starts no Windows programs), and the
  crash test types its sign-in keys once the lock screen is up.
- With the new services and Windows test programs starting together at
  boot, a filesystem server could run out of its 32 client slots and
  refuse a client; servers now take 64.
- Many programs starting at once could find a filesystem server with no
  free client slot, and a Windows program then failed to start: winrun
  now waits for a slot, and a refused connection no longer leaves its
  buffer mapped.
- Two Windows programs changing the registry at the same time could lose
  one of the changes: the hives are now changed in turn, under a named
  mutex shared by all Windows programs.
- Filesystem servers ran out of client slots after 32 programs had used
  them (for example after many Windows programs): the new `FS_DETACH`
  request frees a client's slot and closes its files, and winrun sends it
  when a program ends.

### Changed
- The README shows FoddiOS 1.0.0 in English with its default Maestrale dark
  look, links an English demo video (`docs/media/`), and describes the AI
  assistant without tying it to one provider (Claude models through the
  user's API key today, local models in development).
- Milestone M25 aims at Chromium and open-source Electron sample apps; the
  official Claude Desktop app is no longer the benchmark (ADR-0013 update).
- The default time server is now `time.cloudflare.com`, with `time.google.com` when it does not answer, instead of `pool.ntp.org`, which the NTP Pool asks systems not to use as a default; a saved `pool.ntp.org` counts as the default (use `0.pool.ntp.org` to keep the pool) (ADR-0046).
- The taskbar calendar works like the calendar flyouts of desktop systems: today's date as the header (a click comes back to today), up and down arrows and the mouse wheel to page, a click on the title zooms out to the year and the decade and a click on a month or year zooms back in, the day clicked is ringed and days of the months around are dimmed.
- The Claude app's mark uses its own indigo instead of a colour close to
  Anthropic's brand; the test API key no longer looks like a real key.
- The frame allocator keeps memory below 4 GiB for DMA buffers on machines
  with more memory.
- Dark mode buttons and accent fills have dark text on the accent (white
  on the orange was below AA contrast).
- `CLAUDE.md` keeps only the technical rules for contributors; personal
  working preferences moved out of the repository.
- `ROADMAP.md` marks S1 (disks) and S4 (NAS disks) as done; `CLAUDE.md`
  asks to keep the website's roadmap page in line with it.
- FoddiOS no longer restarts into an update by itself at night: it waits
  for the user to restart from Settings > Updates, unless the new switch
  is on (ADR-0077).
## [0.2.1] — 2026-12-16

### Changed
- No keys in the repository: the TLS test certificates and the test update
  key are made on each machine by `tools/mktestkeys.sh` into
  `build/test-keys` (ADR-0030).

## [0.2.0] — 2026-12-16

### Added
- Open source release preparation: a short README with screenshots and a
  no-warranty disclaimer, the MIT `LICENSE`, and contributing guidelines.
- Networking: IPv6 (SLAAC, router and neighbour discovery, DHCPv6, ICMPv6
  echo, TCP and DNS over IPv6), AAAA lookups, DHCPv4 lease renewal, and
  network cards without MSI (VirtualBox's default chipset) through their
  INTx line or polling (ADR-0029). Settings shows the connection in detail.
- Files: cut, copy and paste of files and folders (Ctrl+X, Ctrl+C, Ctrl+V),
  also between the disk, USB drives and other volumes. New folder, rename
  and delete now act on the volume being shown, not always the disk.
- Browser: tables with automatic column widths, flexbox rows and columns,
  and floats side by side.
- TLS: AES-256-GCM with SHA-384 (TLS 1.3 and TLS 1.2).
- Browser: forms (text fields, check boxes, radio buttons, selects, GET and
  POST) and cookies kept in memory (RFC 6265).
- TLS 1.2 for servers without TLS 1.3: ECDHE with ECDSA or RSA, AES-128-GCM
  or ChaCha20-Poly1305, extended master secret, downgrade detection.
- Versioning: the `VERSION` file, this changelog, the `develop` branch for
  day-to-day work and `main` for releases (ADR-0022).
- Server and NAS features (ADR-0020): a web administration panel on port
  80 (sign-in, overview, file browsing, uploads and downloads), SMB file
  sharing (SMB 2.0.2 to 3.1.1, NTLMv2, signing, AES-CCM and AES-GCM
  encryption) and NFSv3 sharing limited to the local network; the
  `foddi-http` and `foddi-smb` libraries; CMAC and CCM in `foddi-crypto`.
- Disk management (ADR-0024): `storaged` lists disks and partitions (GPT
  and MBR), creates, formats and removes FAT32 partitions and mounts them
  at run time as `/volN`; Settings > System > Storage, volumes in Files,
  each volume shared over SMB and NFS and listed in the web panel.
- Disk health from S.M.A.R.T. (temperature, hours on, reallocated sectors)
  in Settings and the web panel.
- Mirrored volumes (RAID1, ADR-0025): a `mirror` server keeps two
  partitions on different disks identical, fills a new member in the
  background, keeps working when a member is taken out or fails, and
  repairs it from Settings.
- Disk health alerts (ADR-0026): storaged reads every disk's S.M.A.R.T.
  report every 6 hours and the desktop shows a notification when a disk
  starts failing or needs attention.
- USB disks show up in Settings > Storage when they are plugged in and
  disappear when they are pulled out.
- HTTPS for the web panel on port 443 (ADR-0027): a TLS 1.3 server in
  `foddi-tls`, ECDSA P-256 signing (RFC 6979) in `foddi-crypto`, and a
  self-signed certificate whose fingerprint the panel shows.
- The merge gate is local: `tools/local-gate.sh` runs `make lint` and the
  full `make test` (BIOS and UEFI); GitHub Actions runs only by hand
  (CONTRIBUTING.md).
- Windows programs (winrun): the registry (M20); windows, messages and GDI
  drawing, resources, dialogs and the standard controls (BUTTON, STATIC,
  EDIT, LISTBOX, COMBOBOX, SCROLLBAR), menus and accelerators, scroll bars,
  word wrap in multi-line edits, and the Open and Save As dialogs of COMDLG32 (M21, ADR-0020).
- A system clipboard kept by the display server; Windows programs copy and
  paste text through it (M21).
- Shift and Ctrl now reach programs together with the arrows, Home, End,
  Page Up/Down, Delete and F2 (selection and word moves in Windows edits).
- Ctrl+V pastes into Claude's key and message fields, the rename field of
  Files and the browser's address bar.
- SMEP, SMAP and UMIP are turned on when the processor has them; the Local
  APIC driver works in x2APIC mode (system audit K3, K5).
- Browser: PNG, JPEG (baseline and progressive) and GIF pictures and
  gzip-compressed pages, with the new `foddi-image` crate (ADR-0023).
- TLS: the secp256r1 (P-256) key exchange next to X25519, so TLS 1.3
  servers without X25519 work.
- Installation and updates (M19, ADR-0018): the ISO boots from a USB stick
  in BIOS and UEFI mode and has an installer (choose the disk, GPT, FAT32,
  Limine) and a text-mode hardware report; installed systems keep two
  system slots and install Ed25519-signed updates from a configurable
  server, with a trial boot and rollback (`make release`,
  `docs/RELEASING.md`); Settings > Updates. New drivers: NVMe, Intel
  e1000/e1000e/igb, Realtek RTL8169/8168/8111 (untested on hardware), and
  several disks at once.
- Virtual machines get their own IP address: the first virtual machine
  monitor (`vmm`: ELF direct boot, serial port, PCI, virtio-net) and an
  external virtual switch in netd (`PORT_OPEN/SEND/RECV`), tested by the
  `vmnettest` boot image with two VMs (ADR-0015).
- Firewall in `netd` (ADR-0021): inbound traffic is blocked unless a rule
  allows its port (local network or anyone), silent drops, a ping policy,
  a log of blocked senders; rules saved in `FoddiOS/firewall.conf` and
  edited in Settings > Network & internet > Firewall, which also shows the
  connection. Network hardening: random DNS ids and ports with answers
  checked against the asked server, stricter DHCP and ARP, UDP checksums,
  random TCP ports and initial sequence numbers.

### Fixed
- Kernel: a call to an endpoint nobody can receive on any more (its server
  ended) fails with `EPIPE` instead of waiting forever (ADR-0028).
- Desktop boot tests: the test tool sends a step's mouse motion and clicks
  again when the line the step waits for does not appear (QEMU's emulated
  PS/2 mouse sometimes loses motion or a button change), and moves the
  pointer in smaller steps. The desktop boot test may take up to 6 minutes
  (it ends as soon as every expected line appeared).
- Title bar double clicks are timed from when the mouse driver read them,
  so a busy display server no longer turns them into two single clicks
  (the intermittent UEFI desktop test failure).

### Changed
- The browser's decision record is now ADR-0023 (it shared number 0015
  with the virtual machines ADR).

## [0.1.0] — 2026-12-12

Everything up to the merge of the system audit (PR 33) and the work merged
before it: the microkernel with capabilities and IPC, the desktop (display
server, taskbar, Start menu, Files, Settings, Claude, Browser, Task
Manager), storage (virtio-blk, AHCI, FAT), networking (virtio-net, DHCP,
DNS, TCP, TLS 1.3), USB (xHCI, HID, storage), the first Windows programs
(winrun, M18), virtual machines on AMD-V (V1), ACPI power off and restart.
See `docs/STATUS.md` for the milestone history.
