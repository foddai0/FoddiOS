# ADR-0033: Health monitor and repair rules (A2, A3 step 1)

- Status: accepted (2026-12-17, A track, ADR-0031)

## Context
The journal (ADR-0032) records what programs say. Many problems are never said: a program that
slowly takes all the memory, one that keeps the processor busy, a disk that fills up. Valerio wants
a system that notices such problems and repairs them with Claude, within rules he sets.

## Decision
- **`healthd` samples the system every 2 seconds**: processor use (idle time from `sys_info`),
  free memory, the disk's free space (`FS_STATFS`) and every process's memory and processor time
  (`proc_list`, so it holds the system control capability).
- **The judgement is plain code** in `foddi-health` (host-tested): a process whose memory never
  went down over the last 6 samples and grew by 8 MiB or more, after a warm-up of 20 s from when it was first seen (a desktop program maps its windows at start); a process above 90% of the
  processor for 30 seconds; less than 8% of memory or 5% of the disk free (with hysteresis: fine
  again at twice the limit). Each incident is reported once when it starts and once when it ends,
  as tagged lines (`healthd: warning: incident memory-growth: ...`), so eventd journals them.
- **Repair rules per family** (`memory-growth`, `cpu-hog`, `low-memory`, `low-disk`): Off, Ask or
  Automatic, saved as `family=mode` lines in `FoddiOS/repair-rules` and read again every 30 s.
  The default is Ask for everything. The only repair of this step is ending the program
  (`proc_kill`), for memory growth and processor hogs. **System services are never ended
  automatically**, whatever the rule (`foddi_health::protected`): only a proposal is made, because
  ending the display, the disk or the network server could take the desktop with it.
- **Claude reads the monitor** with the `system_health` tool (read class): `claude-d` attaches an
  8 KiB buffer to healthd (`libfoddi::health`, `HEALTH_ATTACH`/`HEALTH_REPORT`) and gets an
  English report: the numbers, the largest programs, incidents now and the last 8 incidents.
  Settings gets its own badge for `HEALTH_STATUS` (the numbers of the moment).

## Alternatives
- **Letting Claude decide every repair.** Slower, costs tokens for every incident and needs the
  network. The rules decide; Claude explains, and in the next step proposes repairs that have no
  rule (a full disk).
- **Thresholds set per program.** Possible later; one set of limits keeps the first version
  understandable.

## Consequences
- Proposals under Ask are kept by healthd (at most 4) and shown on the desktop as a card with
  "End program" and "Ignore"; Settings > System > Health shows the numbers and sets the rules,
  which healthd saves (only Settings' badge may change them).
- Shared memory counts in full for every process that maps it, so a program that maps a growing
  shared buffer can look like a leak.
- A test image `healthtest` starts `leak`, a program that takes 1 MiB every second; with
  `memory-growth=auto` on the disk the boot test checks that healthd finds it and ends it before
  it reaches 64 MiB.
- **Incidents without a repair (2026-12-21).** healthd also reads the kernel's log ring for signs
  that numbers do not show (`foddi_health::signs`, host-tested): `restart-loop`, a service that
  init restarted three times in five minutes or gave up on, and `network-down`, no link or no
  address for 30 seconds on a computer that had one. They are reported, journaled and explained
  like the others; init already restarts services and netd already renews the network, so there is
  no rule to set. An outage is explained once it is over, since the AI agent is reached through
  the network. Still open: a server that runs but no longer answers (docs/BACKLOG.md).
