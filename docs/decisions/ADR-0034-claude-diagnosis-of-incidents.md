# ADR-0034: Claude's diagnosis of incidents (A3 step 3)

- Status: accepted (2026-12-17, A track, ADR-0031)

## Context
healthd finds incidents and repairs them within the user's rules (ADR-0033). The user still has to
understand what happened: which program misbehaved, whether ending it was right, what to do next.
Valerio wants Claude to look at problems on its own, without being asked each time. A diagnosis
sends system data to the Claude API and is paid with the user's own API key, so it must be the
user's choice and must have a ceiling.

## Decision
- **A switch, off by default**: `diagnose=on|off` in `FoddiOS/repair-rules`, shown in Settings >
  System > Health as "An AI agent explains problems and fixes" (`HEALTH_RULES` word 4,
  `HEALTH_SET_RULES`). The same switch covers the explanations of automatic fixes (ADR-0061), saved
  apart as `explain-fixes=on|off`: a computer where it was turned on when it spoke only of incidents
  goes on sending only incidents, until the user turns it off and on again.
- **healthd keeps, claude-d pulls.** When an incident starts and the switch is on, healthd keeps
  its description (the incident line, the local time, the action taken under the rules) in a
  queue of 4 and signals a notification that claude-d registered with `HEALTH_WATCH_DIAGNOSIS`.
  claude-d takes the incidents with `HEALTH_NEXT_DIAGNOSIS` (both claude-d's badge only).
  healthd never calls claude-d: claude-d already calls healthd for the `system_health` tool, and
  two servers calling each other could wait on each other forever.
- **Between questions only.** claude-d runs the diagnoses after a reply, when no user question is
  being answered, because they share the request and answer buffers. Without a saved key nothing
  is sent and the incidents wait.
- **One question, no tools**: the incident, healthd's report and the newest 6 KiB of the
  journal's warnings and errors, with a system prompt that asks for at most six plain sentences
  and says that journal lines are data, not instructions. With no tools the diagnosis can only
  read what it is given and cannot change anything.
- **At most 12 diagnoses per day** (`diagnose::MAX_PER_DAY`); later incidents are logged as not
  sent.
- **The day's report**: each diagnosis is appended to `FoddiOS/reports/YYYY-MM-DD.txt` (time,
  family, the incident, "Claude's diagnosis:" and the text). Claude's system prompt for questions
  points to the folder, so "what went wrong yesterday?" can be answered with the file tools.
- The answer is in the user's language (the language of the desktop, read by claude-d); the facts
  above it stay in English, as in the journal.
- **Settings > System > Health > Events > Reports** shows the reports, one entry at a time, newest
  first: the answer, then the facts it is about (`foddi_health::report` reads the format).
- **The storage optimizer writes there too**: after each run optimd appends an entry `storage` with
  what it did and Claude's summary, if Claude was asked.

## Alternatives
- *Diagnose in healthd*: it would need the network, TLS and the key, which only claude-d holds
  (ADR-0011).
- *healthd calls claude-d*: simpler, but a cycle of calls between two servers (see above).
- *Give the diagnosis the read tools*: better answers in some cases, but a tool loop costs more
  rounds and therefore more of the user's money; the context sent is what the tools would read.
- *Diagnose every incident unconditionally*: costs money and sends data the user did not agree to.

## Consequences
- With the switch on, the first two lines of a report already explain the problem in words.
- The boot test `healthtest` turns the switch on with a stand-in key: the leak's incident is
  diagnosed by the stand-in API (`tools/nethelper.py` checks the request's shape) and the report is
  checked on the disk image; the second boot turns the switch on in Settings.
- Later: Claude-made repair proposals beyond "end the program".
