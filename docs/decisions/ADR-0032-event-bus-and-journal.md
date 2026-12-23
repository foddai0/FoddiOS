# ADR-0032: The system journal and its events (A1)

- Status: accepted (2026-12-17, first step of the A track, ADR-0031)

## Context
Every part of FoddiOS already reports what it does: the kernel and every program print lines
(`[kernel] process 3 (ps2) killed: ...`, `init: restarted ps2`, `netd: DHCP lease ...`). Those lines
went to the serial port only. Once the desktop was up nothing on the machine kept them, so a crash
was lost at the next restart, and neither the user nor Claude could look back at what went wrong.
The audit (`docs/AUDIT-2026-12.md`) listed the missing persistent log as one of the biggest gaps.
The A track needs one place where the system's problems are recorded, because health monitoring,
self-repair and the security center (A2–A4) all start from it.

## Decision
- **The kernel keeps its log in a ring.** Every byte written to the serial port, the kernel's own
  lines and every program's `debug_write`, also goes into a 256 KiB ring inside the serial driver's
  lock. Positions count bytes since boot, so a reader knows when it fell behind and how much it
  lost. A new system call, `log_read` (52), copies from a position; it needs the system control
  capability, because the log shows what every program does.
- **Lines are the event bus.** Programs do not need a new interface to report: what they print is
  read, classified and kept. `foddi-events` (a host-tested crate) turns a line into an event: the
  source is the word before the first `": "` (`kernel` for kernel lines), and the severity comes
  from a small set of rules: a crash of a service that should keep running (init's `exited with
  code N`, N not 0) or a program killed by the kernel is an error, a restart a warning, giving up
  on a service or a kernel panic critical; otherwise keywords (`failed`, `cannot`, `error`, then
  `refused`, `timed out`). A program that wants an exact severity starts its text with `error:`,
  `warning:`, `notice:` or `critical:`. The output of Windows programs and of the boot-test
  programs (`*.exe`, `*-check`) is their own, not the system's health, and stays informational.
- **`eventd` keeps the journal.** A new service, started by init with the system control capability
  and the file system. Once a second it reads the ring and writes:
  - every line, with the local time, to `FoddiOS/journal/YYYY-MM-DD.log` (kept 14 days);
  - the events of severity notice and above to `FoddiOS/journal/events.log`
    (`YYYY-MM-DD HH:MM:SS severity source: text`), which moves to `events.old.log` past 256 KiB;
  - a mark `notice eventd: boot` at each start. Before writing it, eventd counts the events after
    the previous mark and prints them (`eventd: previous boot recorded 0 critical, 7 errors, 3
    warnings`), so the next layer (A2) and the user can see that the last session went wrong.
  Until the disk can be reached, lines wait in memory (64 KiB; the ring itself keeps the first
  256 KiB of a boot). eventd prints `eventd: recorded error from <source>: <text>` for errors and
  critical events and never classifies its own lines, so it cannot feed itself. The events are
  written before the day file, and the day file in parts of 16 KiB: on a slow disk a long log
  must not hold the errors back.
- **Claude reads the journal through a tool.** `system_events` in `claude-d` returns the latest
  lines of `events.log` (from its last 24 KiB) at a chosen severity or above, optionally only those
  containing a word, with the boot marks. It is a read tool: it runs without asking and is not
  written to the activity log. The system prompt tells Claude to use it for questions about
  problems and the computer's health. The journal stays inside the `FoddiOS` folder, which the file
  tools still cannot touch.

## Alternatives
- **A structured event protocol (IPC) that every service calls.** Cleaner data, but every program
  would need a new capability and code, and nothing would be recorded from programs that crash
  before they report. Lines are already there; a structured `post` for programs that need it
  (counters, health samples) was planned with `healthd` in A2. It
  turned out not to be needed (2026-12-21): a line that starts with a severity (`warning:`,
  `notice:`) already says everything the journal keeps, and the incidents, fixes and security
  events of healthd, securityd and netd use it.
- **Writing the journal from the kernel.** The kernel has no file system and should not get one;
  a user-space service fits the microkernel design (ADR-0003).
- **Keeping only the events, not every line.** The full day file costs little (tens of KiB per
  boot) and is what a person or Claude needs to understand an event in context.

## Consequences
- A crash is now visible after a restart, and Claude can explain it when asked.
- Times in the journal are when eventd read the line (up to a second late); lines from before the
  disk was reached carry the time they were read.
- A kernel panic is kept in memory for the next start, which records it (ADR-0088).
- **Settings > System > Health > Events** shows the events newest first, and the daily reports
  (ADR-0034) beside them. It reads the files; nothing leaves the computer.
- The rules are heuristics: a program whose normal output contains "error" is recorded as an error.
  They are meant to be refined as A2 adds structured health data; the boot tests check the cases
  that matter (a crashed driver, a restart).
- `make test` boots the crash test twice on one disk: the first boot must record the crashed PS/2
  driver as an error and the restart; the second must report the previous boot's counts, and the
  host checks both boot marks and the error lines in `events.log`. The desktop test's stand-in
  agent calls `system_events` and refuses an answer without the boot mark.
