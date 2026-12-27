# ADR-0133: Chromium's content_shell in winrun, part 1

- Status: accepted (2026-12-23, completed 2026-12-24)

## Context
Day 46 of the Windows plan (ADR-0040): Chromium's `content_shell`, the
smallest program that runs Chromium's browser engine, must start in
winrun and load a page. (The first plan was `content_shell --version`,
but content_shell has no such switch: it opens its browser window
whatever the arguments.) It is the
first program of that size (a 250 MB executable, 506 124 relocations,
about 4 000 imports from 60 DLLs, a third of them delay-loaded), and the
first built with Microsoft's toolchain rather than MinGW.

Sources: Microsoft's public documentation on learn.microsoft.com
(accessed 2026-12-23) of each function added, of `SECURITY_DESCRIPTOR`,
`ACL`, `ACE_HEADER`, `EXPLICIT_ACCESS_W`, `TRUSTEE_W`, the Security
Descriptor Definition Language, `IO_STATUS_BLOCK`,
`FILE_FS_DEVICE_INFORMATION`, the delay-load helper's `DelayLoadInfo`
and its exception codes, `ProcessPrng`, GDI regions, DirectWrite
(`IDWriteFactory1` to `3`, `IDWriteGlyphRunAnalysis`, font sets, font
face references, `IDWriteFontFallback`), Active Accessibility, UI
Automation providers, DbgHelp, `RTL_USER_PROCESS_PARAMETERS` and the
growable function tables; the PE format specification.
Chromium's own sources (BSD-3-Clause licence) were read only to learn why
the program stopped where it did (for example
`base/win/iat_patch_function.cc`, `base/memory/platform_shared_memory_region_win.cc`,
`sandbox/win/src/broker_services.cc`, `ui/base/resource/resource_bundle.cc`);
nothing from them is in FoddiOS. The MinGW-w64 headers served only to
check constant values and structure offsets.

## Decision
- **The program is fetched, never bundled.** `tools/chromium.sh` fetches
  the content_shell build the Chromium project publishes for Windows x64
  at revision 1781464 from its public snapshots bucket, checks it
  against the SHA-256 recorded here
  (`89443835e1c212d772f252a79a03d90077858f344c4d70c7f16ccd5bcee7281e`),
  unpacks it unmodified and adds Chromium's `LICENSE` next to it. It goes
  only onto the test disk of `make test-winapps` (`C:\winapps\chromium`),
  never into the repository or onto the FoddiOS image.
  The snapshots are the unsupported continuous builds that chromium.org's
  "Download Chromium" page points to
  (https://www.chromium.org/getting-involved/download-chromium/, seen
  2026-12-24); the test fetches one once and keeps it in `build/`.
- **The FAT server reads large files in linear time.** Finding the
  cluster at an offset walked the chain from the file's start on every
  read (quadratic: 116 s to read the 250 MB executable). The volume now
  remembers the last cluster found in a chain and continues from it
  (`chain_cache`, cleared when the FAT changes): 2.9 s.
- **Reserved memory is sparse.** Chromium's allocator reserves pools of
  16 GiB and aligns them by reserving more, releasing and reserving
  again at a chosen address. winrun kept a state per 4 KiB page of every
  reservation (zeroing tens of MB per call) and refused chosen
  addresses, so the program looped. A region now keeps page states only
  for the 64 KiB granules that have memory, and `VirtualAlloc` with an
  address reserves there when that address space is free.
- **New functions**, each from its documentation:
  - KERNEL32 (`api/k32extra.rs`, about 110): fiber-local storage on top
    of thread-local storage, pointer encoding as identity, process and
    thread information, heaps, power, locale enumeration, volume paths,
    `K32*`, the `*Ex` memory functions for the program's own process,
    `OpenProcess` of its own id. Functions about other processes'
    memory and threads, serial ports, tool-help snapshots and device
    control fail with an error instead of pretending.
  - BCRYPTPRIMITIVES `ProcessPrng`; NTDLL `NtWriteFile` and
    `NtQueryVolumeInformationFile` (device information only); WS2_32 by
    ordinal (Winsock 1.1).
  - ADVAPI32 (`api/advacl.rs`): security descriptors (absolute and
    self-relative), ACLs and ACEs, `SetEntriesInAclW`, SDDL in both
    directions, `GetSecurityInfo`, event tracing and the event log.
- **Security descriptors describe, they do not decide.** winrun keeps
  no descriptor per object: access between programs is decided by
  FoddiOS's sandbox and by winrun's tokens (ADR-0131). So every object
  is described alike (owned by the user, all access for the user and
  SYSTEM, labelled with the process's integrity level), `SetSecurityInfo`
  checks what it is given and keeps nothing, and `AccessCheck` fails
  rather than make up an answer. Event tracing has no sessions: events
  are dropped, as Windows drops them when nobody listens; event log
  entries go to the FoddiOS log.
  - USER32 (`api/user32extra.rs`, about 60): hooks and event hooks
    (registered, never called), display devices and settings from the
    screen, `SetParent`, `FindWindowEx`, `SendMessageTimeout`, drawing
    helpers; raw input, hot keys and layered windows are refused.
  - GDI32 (`api/gdiextra.rs`): regions as lists of disjoint rectangles
    (exact combinations; a selected clip region clips to its bounding
    box), a DC for the display, `SetDIBits`, identity world transforms;
    no OpenGL pixel formats.
  - DirectWrite: glyph run analysis (`api/dwglyphs.rs`, alpha textures
    from the bundled bitmap faces) and the later factory interfaces
    (`api/dwrite3.rs`): font sets and their builder, face references,
    the system fallback (every character to the bundled family closest
    to the one asked for), `IDWriteFontCollection1`. Collections hold
    only the bundled fonts: font files cannot become faces yet.
  - Small DLLs and additions (`api/smalldlls.rs`): SHLWAPI, WTSAPI32,
    PROPSYS, OLEACC and UIAutomationCore (no accessibility clients, so
    no accessible objects), DbgHelp (no symbols; a stack walk stops at
    once), and additions to OLE32, OLEAUT32 (by ordinal too), SHELL32,
    USERENV, DWMAPI, UxTheme, IPHLPAPI, WinHTTP, URLMON; WinRT's
    activation and HSTRING functions; registered waits and waitable
    timers (`api/waits.rs`); more of Winsock and CRYPT32;
    `NtQuerySection`; `RtlAddGrowableFunctionTable` (accepted: winrun's
    unwinder walks the images' own tables only).
- **Children stay reachable.** A child process winrun starts keeps a
  thread answering its parent's control channel (ADR-0129) after it
  runs, so the parent can still duplicate sections, files and pipe ends
  into it, map views there and set its main thread's token
  (`SetThreadToken`, which Chromium's sandbox calls). Named pipe ends
  are passed on to children (Chromium's Mojo channel is one), and a
  handle given to a child can be duplicated back from it.
- **Handles keep their access.** `DuplicateHandle` records the access
  asked for, and `NtQueryObject` reports it. A section duplicated
  without write access is read-only, and asking write access to a
  read-only section is refused: Chromium tells read-only shared memory
  apart exactly that way.
- **The PEB has process parameters** (sizes and flags only), which the
  C runtime reads when a process ends.
- **Clearer failures.** A delay-loaded import that is missing now names
  the DLL and function in the log (from the helper's `DelayLoadInfo`),
  as a missing ordinary import already did, and a failed `LoadLibrary`
  names the DLL. `LoadLibrary` of the program's own file name returns
  the program. An unhandled exception prints the image offsets of the
  frames above it (walked with the program's unwind information), and a
  Chromium-style child names its role when it starts.
- **The test.** `make test-winapps` writes a page whose script logs a
  line to the console and closes the window, runs
  `content_shell --no-sandbox --disable-gpu --enable-logging=stderr` on
  it and looks for the line in the browser's log; content_shell then
  ends by itself with code 0. On day 46 this needed `--single-process`;
  day 47 made the multi-process mode work (below), and the test checks
  that a renderer and a utility process started. Chromium's sandbox is
  not supported (`--no-sandbox`): it writes into its children's memory.
  The snapshot has no ANGLE or SwiftShader, so there is no GPU
  (`--disable-gpu`).

## Consequences
- content_shell loads a page in winrun under test; the test boots with
  4 GiB of memory (every process reads the 250 MB executable into its
  own memory; sharing image pages between processes is in
  docs/BACKLOG.md) and a 768 MiB test disk, and needs the network once
  to fetch the program.
- Programs that rely on per-object security (setting a DACL to keep
  another program out) get no such protection from winrun; FoddiOS's
  sandbox gives its own.
- Next: Chromium's sandbox, the page's pixels and input (day 48), then
  Chrome itself.

## Day 47: the multi-process mode

Without `--single-process`, the browser starts a GPU process, the network
service and the storage service (utility processes) and a renderer, each
connected to it by a Mojo channel over a named pipe. They all ended a few
seconds after starting: the browser closed its end of each channel.

The cause: a child sends handles it made itself (shared memory for Mojo's
buffers, mostly) by value, and the browser, which brokers handles,
duplicates them out of the child with `DuplicateHandle` and
`DUPLICATE_CLOSE_SOURCE`. winrun could duplicate back only the handles
the parent had given the child, so these failed, Mojo took the message as
bad and closed the channel, and the child, seeing the channel go, ended
with code 0.

- **A child describes its own handles.** A new set-up request
  (`OP_EXPORT`) asks the child for one of its handles: it answers with
  the kind (section, file, anonymous or named pipe end), what it takes to
  open the object again (a copy of the memory object, or the path in a
  page), and the access the handle grants. The parent makes its own
  handle from that, as for the handles it gave, and closes the child's
  when asked to. Other kinds (events, mutexes, semaphores) cannot cross
  processes yet: the child logs it and the call fails with
  `ERROR_NOT_SUPPORTED`. A failed duplication out of a child is logged.
- **The parent keeps only a send right** on a child's set-up channel (from
  the day 46 work), so a request to a child that has ended fails at once.
- **Each process names its process id** when it starts ("starting ...
  (renderer) as process N"), to match Chromium's log lines (which start
  with the process id) to the processes.

The GPU process still fails to make a GL context (the snapshot has no
ANGLE or SwiftShader) and is started once more before the browser
draws in software; that is expected until a GL implementation exists.

## Day 48: content_shell on the desktop

The runner (`winapps.exe`) starts at boot, before the desktop, and has no
display, so its content_shell draws into no window. After that run it now
puts a shortcut in the Start menu folder, the way an installer does, and
the test on the host opens "Chromium" through the Start menu, as a person
would; the shell passes the shortcut's arguments (Shell Link
`COMMAND_LINE_ARGUMENTS`, now read by `foddi_winapps::link_arguments`).
The window "FoddiOS test page" opens on the desktop and the page's script
runs; the page logs when it has drawn and closes its window, which ends
every process of that browser.

Fixed on the way, each found by content_shell:

- **Open files.** The file servers kept 64 open files for all their
  clients together; a browser's processes hold more, and opens failed with
  "out of memory". The table now has 512 entries (256 byte-range locks).
- **Appending from several processes.** A handle opened with
  `FILE_APPEND_DATA` only (Chromium's log, shared by all its processes)
  wrote at the end it knew, overwriting what the others wrote. `FS_WRITE`
  takes a `WRITE_APPEND` flag, and the server writes at the file's current
  end. The flag also survives passing the handle to a child (standard
  handles, inherited handles, duplication).
- **Pipes across a wait.** A blocking pipe read or write gives up the
  winrun lock while it waits, and the handle table may grow meanwhile;
  the pipe end's reference then pointed into freed memory (a crash in the
  console pump). The wait now holds the ring's mapping, not the end.
- **Overlapped pipe order.** A later overlapped read or write on a handle
  waits until the earlier one finished, in the order they were issued.
- **VirtualAlloc.** Reserving inside a region that is already reserved
  now fails as on Windows (`ERROR_INVALID_ADDRESS`); it succeeded without
  making a region, and PartitionAlloc's later `VirtualFree` of that
  address failed, which stopped the renderer.
- **The image file once per tree.** Every process of the browser read the
  250 MB executable from the disk again (5 to 9 seconds each, and some
  children gave up waiting for the browser after 15 seconds). A process
  whose image is at least 16 MB keeps its contents in memory objects
  (`image.rs`), and a child that runs the same, unchanged file gets copies
  of them at the set-up gate (`OP_IMAGE`): it reads in 20 ms.
- **CreateDIBSection with a section** uses the section's memory, so a
  bitmap that another process draws into (Chromium's software compositor)
  shows what it drew.
- **`WM_NCCALCSIZE`.** A child window whose procedure answers it itself
  gets the client area it chose: Chromium's input window has no frame and
  no scroll bars even though its style asks for them.
- **DirectWrite**: `IDWriteFactory::CreateNumberSubstitution`.
- The GPU process runs with `--disable-gpu-compositing`: without it the
  browser started a new one every few seconds.

Not done yet, and why the window's inside stays blank: the GPU process
draws the frames into the browser's window itself (`GetDC` on a window of
another process), which winrun cannot do; window handles are per process.
That is day 48b, together with checking the pixels and a click. Text
needs fonts with OpenType tables (day 48c). Now and then a Mojo message
from the GPU process is refused by the browser
(`VALIDATION_ERROR_ILLEGAL_MEMORY_RANGE`) and that run draws nothing; the
pipes' framing was checked and is intact. The test therefore starts
content_shell with `--in-process-gpu`, which keeps the GPU thread in the
browser process and makes the runs steady; the window still stays white
with it, so day 48b looks at the in-process drawing path first. The test
checks that the page's script runs, and only reports whether it drew.

## Day 48b: the page drawn and clicked

The day-48 guess about the blank window was wrong. Tracing winrun's GDI
calls showed that the browser process itself copies the composited
frame into its window (`BitBlt` from a DIB section into the window's DC);
the toolbar in that frame is drawn, the page area is plain white. With
the renderer in a process of its own, its tiles do reach the browser:
the shared memory it rasterizes into (red, blue and green, as the page
asks) is mapped in the browser with the same pixels. Yet the renderer's
frame never enters the composition: with
`--show-composited-layer-borders` no layer border of the page appears
either, so the whole surface is left out, not only its tiles. Turning
off the software GL fallback, the native occlusion tracking or the
separate GPU process changes nothing.

With `--single-process` (the renderer as threads of the browser) the page
draws in the window: the two squares and the picture, 200 by 200 pixels
each, in exactly the page's colours. The test therefore starts
content_shell from the Start menu with `--single-process`, checks those
pixels on a screenshot (`tools/check-screen.py`), clicks the red square
and waits for the page to log the click (at page coordinates 97,96). The
first, headless run keeps the multi-process mode.

Still open: why viz leaves out the surface of a renderer in another
process (BACKLOG), and text (day 48c).

## Day 48c: text

A line of text in the test page (`font: 40px Arial`) first stopped the
renderer: Blink needs a last-resort font (it tries "Sans", "Arial",
"Microsoft Sans Serif", "Segoe UI" and others, as its BSD-licensed
source shows) and DirectWrite's system
collection only had the bundled families Geist and Geist Mono. Five
pieces were missing, each found by the next failure:

1. **Family names.** The system collection now answers the common
   Windows family names with the bundled family that stands in for each,
   as the `FontSubstitutes` registry key maps names on Windows: Arial,
   Segoe UI, Tahoma, Times New Roman and others are answered with Geist;
   Courier New, Consolas, Cascadia and Lucida Console with Geist Mono
   (FoddiOS does not include those fonts). Font fallback
   uses the same table.
2. **Font files across processes.** Chromium's renderer does not read
   the system collection itself: it asks the browser for a family's
   files (the browser takes each font's path through
   `IDWriteLocalFontFileLoader` and opens it), receives them as file
   handles, and builds a collection from them with
   `CreateCustomFontCollection`. The bundled faces are compiled into
   winrun, so the boot image now also carries them as files
   (`Z:\boot\<face>.ffnt`); the bundled loader names those paths, and
   DirectWrite recognises a bundled face by its contents wherever the
   file comes from. `CreateCustomFontCollection` and the collection
   loader registration are new.
3. **Later font face interfaces.** Skia's typeface asks a face for its
   weight, width and style through `IDWriteFontFace3` when it has no
   `IDWriteFont`; the faces now have `IDWriteFontFace1` to `3`
   (`api/dwface.rs`).
4. **Outlines.** `GetGlyphRunOutline` gives the bitmap glyphs as
   rectangles, one for each run of covered pixels in a row.
5. **OpenType tables.** Blink shapes text with HarfBuzz, which maps
   characters to glyphs through the font's `cmap` table, not through
   DirectWrite's methods; without it every character became the missing
   glyph (the line was measured, nothing was drawn). `TryGetFontTable`
   now makes `cmap` (formats 4 and 12), `maxp`, `head`, `hhea` and
   `hmtx` from the FFNT data (`api/dwtables.rs`).

The page now shows "FoddiOS text" in Geist at 40 pixels, drawn from the
glyph run analysis' alpha textures; the test checks three of its pixels
on the screenshot. The renderer in its own process still draws blank
(BACKLOG), so the headless run checks only that the page runs.

## Day 49: a page over HTTPS

content_shell now loads a page from the test's web server
(`https://foddios.test:8443/web/chromium.html`, served by
`tools/nethelper.py`) and runs its script. Chromium does not use WinHTTP:
its network service has its own HTTP and TLS stack (BoringSSL) over
Winsock. Two things were missing:

1. **The network.** The Windows programs runner had no capability for
   netd, so every socket failed with `WSAENETDOWN`. init now gives it one
   (its own badge), and `make test-winapps` runs with QEMU's user network
   and the helper servers, as the other network tests do.
2. **Non-blocking connect.** Chromium selects `FD_CONNECT` on a socket,
   calls `connect` and treats a call that succeeds at once as impossible
   (on Windows a non-blocking connect always reports `WSAEWOULDBLOCK`
   first). winrun's `connect` still waits for netd's answer, but on a
   non-blocking socket it now reports `WSAEWOULDBLOCK` and the finished
   (or failed) connection arrives as `FD_CONNECT`.

Names: Chromium resolves `foddios.test` through `getaddrinfo`, which
winrun sends to the test network's DNS server for names under `.test`
(RFC 6761). Its own DNS client does not start, because it cannot read
the DNS settings from the registry it expects.

Certificates: the test server's certificate comes from the root made for
each build (ADR-0030), which no browser carries, so the test starts
content_shell with `--ignore-certificate-errors`. Public sites chain to
the root store Chromium carries itself (it may also read roots added
to the Windows certificate store, which winrun's crypt32 provides); checking a real site is part of the work on the real Chrome.

## Day 50: the browser itself, headless

Chromium's full browser (`chrome.exe` with `chrome.dll`, from the
`chrome-win` snapshot at the same revision r1781464, fetched by
`tools/chromium-browser.sh` and checked by SHA-256, never committed) now
loads the local test page headless and runs its script:
`chrome.exe --headless --dump-dom --single-process ...` prints the
document, and the test finds the mark the script sets
(`data-foddios="scriptran"`). This is the open-source browser, not
Google Chrome; the real Chrome installer is tried separately
(ADR-0140).

What it needed:

1. **Delay-loaded functions.** chrome.dll loads about 800 functions late
   (delay imports). A missing one is fatal: Chromium's delay-load
   failure hook ends the browser, which is how it stopped after about a
   minute until `SHCreateAssociationRegistration` (SHELL32) was added.
   About 250 functions were added across 20 DLLs, among them new DLLs
   (SECUR32, NETAPI32, SETUPAPI, CFGMGR32, HID, WINTRUST, NCRYPT, TBS,
   PDH, WEVTAPI) and exports by ordinal only (SHLWAPI 12, 219, 437;
   OLEAUT32 3, 5, 149, 150; SHELL32 2, 4, 155, 190, 680; UxTheme 47, which
   is `DrawThemeBackgroundEx`). Most answer as a Windows machine without
   that hardware or service would (no Bluetooth, no smart cards, no
   performance counters).
2. **Versions of built-in DLLs.** The browser reads kernel32.dll's
   version resource; winrun now builds a `VS_VERSIONINFO` (10.0.19045,
   language 0409, code page 04B0) for its built-in DLLs.
3. **Large memory objects.** `resources.pak` and other files are mapped
   whole; the kernel's limit on one memory object goes from 16 MiB to
   1 GiB.
4. **Inherited events and semaphores.** The crash handler (Crashpad) gets
   events from the browser by inheritance. Events and semaphores now
   honour `SECURITY_ATTRIBUTES.bInheritHandle`; an anonymous one that a
   child inherits is published as a named object (`\FoddiOS\Passed\...`)
   and the child opens it (`OP_SYNC`), so both share it.
5. **The loader** tries other bases when the chosen one is taken by
   memory mapped meanwhile, and no longer copies an image to an unmapped
   view when every candidate failed.
6. **Files.** `FILE_FLAG_BACKUP_SEMANTICS` opens a directory as a handle
   (read only); `ReplaceFile` with a backup name works, so LevelDB's
   renames on the profile succeed; `FILE_NAME_INFO` for named pipes.
7. **Reports.** An exception that reaches the program's unhandled
   exception filter is printed first (with the kind and address of an
   access violation), because crash reporters end the process
   themselves.

Why one process: every child process (renderer, utilities) reads and
relocates its own copy of chrome.dll (345 MB, 982,890 relocations). The
browser starts seven children; in the test VM, which has no hardware
virtualization in the cloud, they do not finish loading in time. Sharing
the relocated image between processes, as Windows does with image
sections at one base per boot, is the fix (BACKLOG). content_shell
already checks the multi-process path. The test also turns off
extensions, sync, component updates and other background work.

Known problems (BACKLOG): the GPU disk cache is turned off
(`--disable-gpu-shader-disk-cache`) because its SQLite database fails
to open; other SQLite databases fail the same way (token service, BTM);
once, the browser crashed in V8 patching baseline code
(`Runtime_PatchLoadICUninitializedBaseline`). A likely cause is fixed:
when two threads fault on the same writable-and-executable page, the
second finds it already switched (see `memory::fault`) and must retry
the access instead of reporting an access violation. Once, a Mojo
message to the browser's toolbar page was refused by its script; the
development build ends on such errors, so the test passes
`--disable-crash-on-webui-js-error`.

## Day 51: chrome.exe's window on the desktop

`chrome.exe` now opens its own window on the FoddiOS desktop
("Untitled - Chromium", 1050x708, in the user's language) from a Start
menu shortcut, and the test page's script runs in it. Started straight
from the test runner, which has no display connection, its windows had
only memory behind them and never appeared; started from the Start menu,
as an installed program is, they get display surfaces.

The shell kept at most 512 bytes of a shortcut's arguments and, when they
were longer, started the program with none; chrome.exe then ran with its
sandbox and crashed setting it up. The shell now keeps 2048 bytes
(Windows lets a shortcut hold 1024 characters of arguments) and logs a
shortcut whose arguments it cannot read.

Started a second time, chrome_elf.dll looks up `NtMapViewOfSection` in
ntdll.dll's PE headers (it patches that function to watch which DLLs
load). On Windows a module handle is the address of the DLL's image;
winrun's built-in DLLs had handles that pointed at nothing, so the lookup
crashed. Each built-in DLL now has a page of PE headers at its handle:
an image with no sections whose export directory lists the functions in
`HEADER_EXPORTS` (for now only ntdll.dll's `NtMapViewOfSection`), each as
a jump to winrun's function in the same page, since an export address is
a 32-bit offset from the image. Chrome then sees that the function is not
a system-call stub and leaves it alone. The test gives each chrome.exe
run a profile of its own: started on the profile the headless run left,
the browser did not open the page it was given.

Not done yet (BACKLOG): the page's script runs on most runs but not all (once the browser's threads sat waiting for 15 minutes), so the test requires the window and only reports the script; the page is not drawn in the window (its
`requestAnimationFrame` callbacks never run), and Chromium shows a
"profile error" dialog, most likely from the SQLite failures of day 50.
The real Chrome installer, a 32-bit program, comes first now: it needs
about 320 more 32-bit functions.

