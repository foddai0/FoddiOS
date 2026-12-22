# ADR-0098: ntdll, part 1: the query functions and their information classes

- Status: accepted (2026-12-22)

## Context
Day 41 of the Windows plan (ADR-0040). Runtimes, sandboxes and browsers
(Chromium's base and sandbox libraries among them) ask ntdll directly for
facts that kernel32 does not offer, or offers more slowly:
- `NtQueryInformationProcess`, `NtQueryInformationThread`,
  `NtQuerySystemInformation` and `NtQueryObject`;
- each with a number, the information class, that says what to return.

winrun had a few classes since day 7. A program that asks for another
class and does not get it often fails with no clear reason: it does not
call a missing function, so the missing-function report (ADR-0087,
ADR-0097) cannot name it.

Sources: Microsoft's documentation of the four functions and of
`winternl.h`, and the MinGW-w64 `winternl.h` for structure layouts. The
classes that neither names follow published reference descriptions of
the native API, as prose and tables, not source code:
- the process cookie (36) and subsystem (75) classes;
- the "am I the last thread" thread class (12);
- the entry layout of the handle list;
- the kernel debugger (35), kernel range start (50) and code integrity
  options (103) system classes.

No Wine, ReactOS or Process Hacker (phnt) source was read.

## Decision
- **Processes.** For this process, `NtQueryInformationProcess` answers:
  - basic information, with the processors in the affinity mask;
  - I/O and memory counters (`VM_COUNTERS`, or `VM_COUNTERS_EX` when the
    buffer is big enough). Memory is the image and the reserved ranges.
    Reads and writes are not counted, so those are 0;
  - times: the creation time. Processor time is not measured per process,
    so kernel and user time are 0;
  - the debugging classes (no debugger), the handle count, the session, the
    break-on-termination flag, the I/O priority and a cookie fixed for the
    process's life;
  - the image name, as an NT path and as a Win32 path;
  - the subsystem (Win32).
- **Child processes.** For a child, only basic information is answered,
  with its exit status and id. Other classes give `STATUS_ACCESS_DENIED`,
  which programs handle as they would on Windows.
- **Threads.** A new function, `NtQueryInformationThread`, answers:
  - basic information, with the TEB, the client id and the exit status;
  - times;
  - the start address (the entry point for the first thread);
  - whether the caller is the last thread;
  - pending I/O (none).
- **Session 1 everywhere.** Every Windows program runs in session 1, the
  signed-in user's. Session 0 is for services on Windows. The new
  `ProcessIdToSessionId` and `WTSGetActiveConsoleSessionId` say the same.
- **The system.** `NtQuerySystemInformation` adds:
  - performance (idle time, memory pages, context switches, system calls);
  - the process list. It has one entry, this process with its threads.
    FoddiOS's own services are not Windows processes, and a program has
    no business with them;
  - per-processor times. Kernel time includes idle time, as on Windows;
  - this process's handles, with a type index for each kind of object;
  - the kernel debugger (none), the start of the kernel address range,
    the logical processors and code integrity (on).
- **Objects.** `NtQueryObject` adds:
  - names: a file's NT path, or a named section's place under
    `\Sessions\1\BaseNamedObjects`. Other objects get an empty name, as
    unnamed objects do on Windows;
  - the handle flags. winrun keeps neither flag, so both are 0;
  - the type index in the type information.
- **Sizes first.** Every class reports the size it needs, and a buffer
  that is too small gives `STATUS_INFO_LENGTH_MISMATCH`, as callers that
  ask twice expect. An unknown class gives `STATUS_INVALID_INFO_CLASS`.

## Consequences
- `ntquery.exe` queries every class at each boot and checks the answers.
  It covers sizes, a thread's TEB and start address, the process list,
  the handle list and object names.
- Values FoddiOS does not measure (per-process processor and I/O time) are
  0 rather than made up. A program that shows them shows 0.
- Sections shared across processes, `NtDuplicateObject` and handle
  inheritance lists are day 42.
