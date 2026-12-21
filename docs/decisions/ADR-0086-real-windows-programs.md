# ADR-0086: Real open-source Windows programs in the tests

- Status: accepted (2026-12-21)

## Context
Day 29 of the Windows plan (ADR-0040). Until now every Windows program
that winrun ran in the tests was written for FoddiOS (the fixtures in
`userland/win/fixtures`), so each tested what its author expected
winrun to do. Real programs use the C runtime and Win32 in ways no
fixture planned for. The plan asks for at least three real, unmodified
programs that pass their own tests in winrun.

## Decision
- **Three programs with their own tests, all under permissive licences**:
  Lua 5.4.7 (MIT), with the test files of its `testes` folder; zlib 1.3.1
  (zlib licence), with its test program `example` and its gzip program
  `minigzip`; and bzip2 1.0.8 (bzip2's BSD-style licence), with the six
  steps of its own `make test`. They cover an interpreter (memory, error
  handling with `setjmp`/`longjmp`, floating point, string formatting),
  file I/O through descriptors, and binary standard input and output.
- **Fetched and built at build time, never stored or shipped**:
  `tools/win-apps.sh` clones each at its release tag with `git`, checks
  the commit against the one pinned in the script (so a moved tag stops
  the build), and builds it unmodified with MinGW-w64 into
  `build/win-apps`. Nothing from them goes into the repository, the ISO or
  an update package: `make test-winapps` copies the programs and their
  test data onto a copy of the test disk only, as the Linux test guest
  is (ADR-0015). `docs/THIRD_PARTY.md` lists them.
- **A boot of their own**: the kernel flag `winappstest` (start argument
  bit 49) makes init run only the runner among the Windows test programs.
  The runner, `winapps.exe` (our own code, in the image like the other
  fixtures), starts each program with `CreateProcess`, redirected standard
  handles and a working folder, as their own makefiles do, and compares
  the files they write. Their output goes to winrun's log, where
  `make test-winapps` checks it, BIOS and UEFI.
- **What broke, fixed in winrun**:
  - the C runtime's descriptor layer (`api/crtio.rs`): `_open`, `_wopen`,
    `_close`, `_read`, `_write`, `_lseek(i64)`, `_fileno`, `_fdopen`,
    `_setmode` (binary standard input is read byte for byte), `_isatty`,
    `_unlink` and `_stat64`; and on streams `ungetc`, `setvbuf`,
    `clearerr` and `freopen`; `perror`, `strcoll`, `wcstombs`, the
    missing `ctype` classes, and `acos`, `asin`, `tan` and `log10`
    (through assembly entries, as winrun has no SSE);
  - the heap (`memory.rs`): one address-ordered first-fit list made each
    allocation and free walk every free block, so Lua's stack-overflow
    test, which allocates and frees hundreds of thousands of call frames,
    ran for minutes. Freed blocks of up to 1 KiB now go on one list per
    size and are reused first, and `realloc` keeps a block in place when
    it still fits.
- `tmpfile`, `tmpnam`, `_popen` and `system` fail as the C runtime
  reports it (no temporary folder and no command processor yet), so the
  Lua tests that need them (`files.lua`, `main.lua`) are not run yet.
  `docs/WINDOWS-APPS.md` keeps the list of what runs and what is missing.

## Consequences
- `make test` needs network access to GitHub and GitLab the first time
  (later runs reuse `build/win-apps/src`).
- A new release of one of the programs is a deliberate change: new tag
  and commit in `tools/win-apps.sh`.
- SQLite's shell, named as an example in the plan, is not among them: its
  sources are generated with Tcl, which the build does not need
  otherwise. It and a GUI program are in the backlog (APPS1).
