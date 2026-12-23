# ADR-0130: Job objects and I/O completion ports

- Status: accepted (2026-12-23)

## Context
Day 43 of the Windows plan (ADR-0040). Chromium's sandbox, and many
installers and build tools, put their children in a job object: the job
limits what the children may do, ends them when the parent goes away
(kill on job close), and reports their start and end to an I/O
completion port. Day 45 needs completion ports for named pipes as well.

Sources: Microsoft's public documentation of `CreateJobObject`,
`AssignProcessToJobObject`, `SetInformationJobObject`,
`QueryInformationJobObject`, `TerminateJobObject`, `IsProcessInJob`,
the `JOBOBJECT_*` structures and `JOB_OBJECT_MSG_*` messages,
`CreateIoCompletionPort`, `GetQueuedCompletionStatus(Ex)` and
`PostQueuedCompletionStatus` on learn.microsoft.com (accessed
2026-12-23). The MinGW-w64 headers served only to check structure
offsets; no header text was copied.

## Decision
- A job is an object of the process that created it (`winrun/src/jobs.rs`,
  `api/jobapi.rs`). Its members are children given to it, or the process
  itself. Job names are not kept.
- What a job enforces:
  - the active process limit, when a process is assigned
    (`ERROR_NOT_ENOUGH_QUOTA` and `JOB_OBJECT_MSG_ACTIVE_PROCESS_LIMIT`);
  - kill on job close, when the job's last handle closes (the children
    end with exit code 0);
  - `TerminateJobObject`;
  - the per-process committed memory limit (`VirtualAlloc` fails with
    `ERROR_COMMITMENT_LIMIT`), and the clipboard read and write
    restrictions. The member carries these out itself: a child still
    waiting at its set-up gate (ADR-0129) gets them through the set-up
    channel's new `OP_LIMITS` request. A child that is already running
    when it joins does not get them, and winrun says so in the log.
- The other limits (time, working set, affinity, priority, scheduling,
  the job-wide memory limit, the other UI restrictions, breakaway) are
  stored and read back but not enforced. Processes that members start
  are not added to the job. Do not rely on a job for isolation.
- A completion port keeps a queue of packets. Jobs post
  `NEW_PROCESS`, `EXIT_PROCESS`, `ABNORMAL_EXIT_PROCESS` (exit codes in
  the NTSTATUS error range), `ACTIVE_PROCESS_ZERO` and
  `ACTIVE_PROCESS_LIMIT`. Child processes end without telling the
  parent, so a wait on a port looks at the jobs' children every 10 ms
  while any runs, as waits on process handles already do.
- Files can be associated with a port, but their I/O does not post there
  until day 45.
- Job objects are never signaled: only the end-of-job time limit, which
  winrun does not enforce, signals one.

## Consequences
- `jobs.exe` checks the port functions, the limits a child sees, the
  active process limit, `TerminateJobObject`, a crash reported as an
  abnormal exit and kill on job close, at every boot.
- A sandbox can set up its job the way it does on Windows, but the job
  is not a security boundary in FoddiOS.
