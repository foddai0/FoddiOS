# Real Windows programs in winrun

Open-source Windows programs that run unmodified in winrun, checked by
`make test-winapps` (ADR-0086). `tools/win-apps.sh` fetches each at a
pinned commit and builds it with MinGW-w64 (x86-64, `msvcrt.dll`). The
programs are not part of FoddiOS: they go only onto the test disk.

## Downloaded programs: the targets (Valerio, 2026-12-24)

The measure of Windows compatibility is real programs, downloaded from
their makers and run unmodified. Their files are never committed, put on
the FoddiOS image or redistributed: a test will fetch the official
installer, check it against a pinned SHA-256 and put it on the test disk
(planned: ADR-0140, to be written with the harness). Tests observe the programs from
outside only: no patching, disassembling or circumventing of DRM or ads,
no real accounts in automated tests.

Each program goes through four steps: **downloaded** (the installer is
fetched in a FoddiOS VM), **installed** (the installer runs and leaves
the program's files and shortcuts), **started** (its window appears),
**usable** (its main use works: browsing, playing music, editing code).

| Program | Built on | Downloaded | Installed | Started | Usable | Next step |
|---------|----------|------------|-----------|---------|--------|-----------|
| Chromium content_shell r1781464 (engine only, zip) | Chromium | yes (test disk) | not needed | loads a local page and runs its script, in its multi-process mode (day 47); opens on the desktop from the Start menu (day 48) and draws the page, with its text, and takes a click in one process (days 48b–48c); loads a page over HTTPS from the test server (day 49) | no | the real Chrome |
| Chromium browser (chrome.exe) r1781464 (zip) | Chromium | yes (test disk) | not needed | loads the local test page headless and runs its script, in one process (day 50); opens its window on the desktop from the Start menu and usually runs the page's script (day 51) | no | drawing the page in its window; children sharing chrome.dll |
| Google Chrome (offline installer, x64) | Chromium | planned (ADR-0140) | no | no | no | days 50–52 |
| Spotify (`SpotifySetup.exe`) | Chromium Embedded Framework | planned (ADR-0140) | no | no | no | days 53–55; signing in is Valerio's |
| Microsoft Edge | Chromium, installed through Windows Installer (MSI) | no | no | no | no | after the MSI engine (day 56) |
| Visual Studio 2022 Community | .NET Framework 4.8, WPF, its own Electron installer | no | no | no | no | the .NET track (months, see the plan) |

What may stay out of reach: programs whose protection depends on a
kernel driver of their own (some games' anti-cheat) or on hardware
FoddiOS does not have; protected video in browsers (Widevine) needs the
module Google ships inside Chrome, which must run as it does on Windows,
and if it checks for a real Windows it will not play. On the Dell R710
(Xeon 5500/5600: SSE4.2, no AVX; a 2D-only Matrox video chip) every
program draws in software through winrun's Direct3D 11, which works but
is slower than on a recent PC.

## What runs (built from source)

| Program | Version (commit) | Licence | Test in winrun | Result |
|---------|------------------|---------|----------------|--------|
| [Lua](https://github.com/lua/lua) interpreter `lua.exe` | 5.4.7 (`1ab3208a`) | MIT | 19 files of Lua's own test suite (`testes/`), each in its own `lua.exe` with `_port` and `_soft` set as `all.lua` does: bitwise, calls, closure, constructs, coroutine, events, goto, literals, math, nextvar, pm, sort, strings, tpack, utf8, vararg, db, errors, locals | all pass |
| [zlib](https://github.com/madler/zlib) test program `example.exe` | 1.3.1 (`51b7f2ab`) | zlib | zlib's own test: compress, uncompress, gzip files (`gzopen`, `gzseek`, `gzgets`), inflate, large buffers, sync, dictionaries | passes |
| zlib's `minigzip.exe` | 1.3.1 | zlib | compresses a file from standard input to standard output and back | the file comes back identical |
| [bzip2](https://gitlab.com/bzip2/bzip2) `bzip2.exe` | 1.0.8 (`6a8690fc`) | bzip2 (BSD-style) | bzip2's own `make test`: three compressions (`-1`, `-2`, `-3`) and three decompressions, compared with its reference files | passes |

## What is missing

| Missing | Needed by | Backlog |
|---------|-----------|---------|
| `tmpfile`, `tmpnam` (no temporary folder yet) | Lua's `files.lua` (`io.tmpfile`, `os.tmpname`) | APPS1 |
| `_popen`, `system` (no command processor yet) | Lua's `files.lua` and `main.lua` (`io.popen`, `os.execute`) | APPS1 |
| Lua's C test library (`ltests.c`, a special build) | Lua's `api.lua`, `code.lua` and the parts of other files that need `T` | not planned |
| SQLite's shell: its sources are generated with Tcl, which the build does not have | SQLite | APPS1 |
| A real Win32 GUI program | | APPS1 |
| Direct3D 11 beyond clearing (buffers, shaders, drawing) | games, ANGLE, Chromium | days 32–34 of the plan |
| Process mitigation policies and sandbox restrictions: accepted but not enforced, so do not rely on them for isolation (ADR-0129); job objects enforce only some of their limits (ADR-0130), and tokens only "no write up" for files (ADR-0131) | Chromium's sandbox | not planned yet |

## When a program needs a missing function

A program that calls a function FoddiOS does not provide yet ends with a
dialog that names the function (ADR-0087). Each such call is added to
`C:\FoddiOS\winrun-missing.log` (open it in Files, in the disk's FoddiOS
folder): its lines are the best list of what to add next.

## Adding a program

1. Add a `fetch` line (name, repository, tag, commit) and its build
   commands to `tools/win-apps.sh`, and the program to `WIN_APPS` in the
   `Makefile`.
2. Copy it and its test data onto the test disk in `test-winapps`, and
   run its own test from `userland/win/fixtures/mingw/winapps/runner.c`.
3. Add a row to the tables above and to `docs/THIRD_PARTY.md`.
4. Check its licence first. Prefer permissive licences. A GPL program may
   only be a separate program that winrun runs, never linked into FoddiOS
   code, and its `docs/THIRD_PARTY.md` row must say how anyone who passes
   the test disk on can get its source. Copy its licence file onto the
   test disk with it.
