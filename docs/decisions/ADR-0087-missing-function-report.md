# ADR-0087: Missing-function report, start-up time, and the next 30 days

- Status: accepted (2026-12-21)

## Context
Day 30, the last day of the Windows plan (ADR-0040). winrun lets a
program start even when it imports functions FoddiOS does not provide.
That is how Windows behaves for delay-loaded imports, and it lets many
programs run whose missing imports are never called. When the program
does call one, winrun ends it with `STATUS_ENTRYPOINT_NOT_FOUND`. Until
now that showed up only in the log, where a user on the desktop never sees
it. Nothing kept a record of which functions real programs need. The plan
also asks for start-up time to be measured and improved, and for the plan
of the next 30 days.

## Decision
- **A dialog on the desktop.** When a program started from the desktop
  calls a missing function, winrun shows a message box in the user's
  language (EN/IT, `winrun.missing.*` in `locale/`). The box names the
  program and the function (`DLL!name`), says the program has to close,
  and says where the report is kept. The program ends when the user
  closes the box. Programs started without a display (by init, in tests)
  only write the log.
- **The report**: one line per call, appended to
  `C:\FoddiOS\winrun-missing.log`. The line holds the local time, the
  program's file name, the function it called, and the program's other
  missing imports (at most 16 named). It holds no paths, arguments or
  file contents. Past 64 KiB the log starts over, so it cannot fill the
  disk. winrun writes it straight to the disk mount: Windows programs
  still cannot open anything in `C:\FoddiOS` except the registry hives
  (`files::resolve`), and that includes this log. The user reads the log
  in Files. Claude reads it through a tool, planned for day 40.
- **Typing a name in Files selects it** (type-ahead, as in desktop
  explorers: letters typed within a second of each other build the name).
  The desktop test uses it to open `missing.exe` from the system folder
  by name rather than by position.
- **Start-up time is measured**: winrun prints `NAME started in N ms`
  with the time for set-up, reading the file, loading it (mapping,
  relocations, imports) and the rest, up to the entry point. The
  measurements showed that reading the file took most of the time. The
  FAT server read files one cluster per request to the disk driver: 560
  requests for `lua.exe` on the test disk's 512-byte clusters. It now
  reads clusters that follow each other on the disk with one request, up
  to its 64 KiB buffer. `lua.exe` (280 KB) starts in about 40 ms instead
  of 100 ms in the real-programs test. The change helps every program
  that reads files from the disk.
- **The next 30 days** (days 31–60) are planned in
  `docs/WINDOWS_COMPAT_PLAN.md`: DXGI, Direct3D 11 in software and
  Direct2D; DirectWrite, Uniscribe and input methods; the ntdll calls and
  kernel objects of Chromium's sandbox (sections, jobs, tokens, named
  pipes with completion ports); Chromium's content_shell; Electron; and
  last Claude Desktop. **Claude Desktop is run only as Anthropic ships
  it.** The user installs it from Anthropic, it is never modified or
  redistributed, and it signs in through its own normal flow. Any step
  that would need more stops for Valerio's decision.

## Consequences
- Users see why a program closed, and the log builds a list of the
  functions real programs need. That list shapes the next plan.
- The log names the programs the user ran. It stays on their disk in the
  system folder and is sent nowhere. Claude's tool (day 40) will read it
  only when the user asks.
