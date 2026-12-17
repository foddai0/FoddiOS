# ADR-0040: A 30-day program for Windows compatibility

- Status: accepted (2026-12-17)
- Number: 0040 was taken to stay clear of the ADR-0031–0033 numbers used by open pull requests (see `docs/BACKLOG.md`, "ADR numbers").

## Context
The Windows subsystem (`winrun`, ADR-0013 and ADR-0020) reached GUI programs on 2026-12-12 (PR 45: menus, dialogs, controls, a notepad-like editor on the desktop). Work then moved to the items Valerio put first that day (Tier 0 in `docs/BACKLOG.md`: window buttons, networking, firewall), then to the server and NAS features, the browser, disks and the open source release. The Windows track was never stopped on purpose; it just had no session working on it.

On 2026-12-17 Valerio asked to resume it with a clear direction: a Wine-like layer, inside FoddiOS, that opens most of the Windows programs people use today, built a substantial piece at a time, one task a day for 30 days, without him having to say "continue".

## Decision
- **The plan lives in `docs/WINDOWS_COMPAT_PLAN.md`**: 30 tasks in six weeks (console and runtime, system services, desktop programs, network and security, 32-bit programs, installers, sound and real programs). Each has a "done when" check that runs in `make test`. The order puts first what the largest number of programs touch at start-up, and keeps each day testable with the compilers the build already has (MinGW-w64 GCC/G++ and clang for the MSVC target; the i686 MinGW compiler is added on day 22).
- **A daily scheduled session** takes the next `todo` task, follows the project's git workflow (branch from `develop`, local gate with `make lint` and the full BIOS + UEFI `make test`, pull request, merge), updates the plan, `docs/STATUS.md` and `CHANGELOG.md`, and sends Valerio a short summary in Italian. Heavy test runs go to Valerio's PC through Remote Control when it is online (from 2026-12-18), otherwise they run in the cloud.
- **Clean room, as before.** Only public documentation is used: Microsoft Learn, the PE/COFF specification, the x64 software conventions, published descriptions of data formats. Wine's and ReactOS's source code is neither copied nor read; the repository stays MIT-licensed.
- **32-bit programs come in.** ADR-0013 left 32-bit programs out of scope. Many installers and older programs are 32-bit only, so "most programs" needs them: week 5 runs them in the processor's compatibility mode, as 64-bit Windows does, with winrun's 64-bit code reached through generated thunks. The details get their own ADR on day 21.
- **Real programs as tests.** Day 29 builds real open-source Windows programs from pinned upstream sources at build time (nothing third-party is committed) and runs them in `make test`.

## Consequences
- The Windows track moves forward every day without waiting for Valerio; the other tracks (AI-native roadmap, server features) continue in their own threads. When a day's work touches shared code (display server, netd, the shell), its pull request is merged after the gate on top of the current `develop`, like any other.
- `make test` grows by one or two Windows test programs a day; boot test time grows with them. If it grows too much, the Windows checks move into a dedicated test boot.
- Days that turn out larger than planned are split rather than rushed; the plan file records it, so the program may end a few days late but each step is finished and tested.
