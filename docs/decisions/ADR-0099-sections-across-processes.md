# ADR-0099: ntdll, part 2: sections across processes and inherited handles

- Status: accepted (2026-12-23)

## Context
Day 42 of the Windows plan (ADR-0040). Sandboxes and multi-process
programs, Chromium first, start their children like this:
1. create the child suspended (`CREATE_SUSPENDED`);
2. give it only the handles it needs, through a handle list
   (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST` in a `STARTUPINFOEX`);
3. map shared memory into it (`NtMapViewOfSection` with the child's
   process handle) and duplicate handles into it (`DuplicateHandle`,
   `NtDuplicateObject`);
4. resume it.

The FoddiOS kernel cannot map memory into another process or change
another process's handle table. Only the process itself can, and each
Windows program is its own winrun process.

Sources: Microsoft's documentation of `CreateProcess`, `STARTUPINFOEX`,
`InitializeProcThreadAttributeList`, `UpdateProcThreadAttribute`,
`DuplicateHandle`, `Get/SetHandleInformation`, `ZwCreateSection`,
`ZwMapViewOfSection`, `ZwUnmapViewOfSection` and `ZwDuplicateObject`,
and the MinGW-w64 headers for the structures. No Wine, ReactOS or
Process Hacker (phnt) source was read.

## Decision
- **A set-up gate in every child.** When winrun starts a Windows program,
  it gives the child an IPC endpoint (start argument 3, bit 60; the
  capability after audiod's). The child does this:
  - it waits at a gate after its early set-up, before it opens handles
    of its own or loads the program;
  - there it answers its parent's requests: take a section or a file at a
    given handle value, map or unmap a view of a section, and run;
  - then it closes the endpoint.
- **When the child runs.** A child made without `CREATE_SUSPENDED` is
  told to run right after its inherited handles. One made with it runs
  when the parent calls `ResumeThread` on its thread handle, which
  returns 1, the suspend count. Each child pays one round trip more to
  start.
- **Inheritance.** winrun now keeps the inherit flag of each handle. It
  is set by:
  - `bInheritHandle` in `CreateFile` and `CreateFileMapping`;
  - `SetHandleInformation`;
  - `DuplicateHandle`'s inherit argument;
  - `OBJ_INHERIT` in `NtCreateSection` and `NtDuplicateObject`.

  `GetHandleInformation` and `NtQueryObject`'s handle flags report it.

  When `bInheritHandles` is true, the child gets every inheritable
  handle, or only those of the handle list when one is given. Each keeps
  its value when that value is free in the child. Sections share the
  parent's memory. Files are opened again at the same position. Other
  kinds (pipes passed as standard handles aside) are not passed on yet,
  and the parent's log says how many.
- **Into a child.** `DuplicateHandle` and `NtDuplicateObject` into a
  child that waits at its gate give it a section or a file and return
  the child's value. `NtMapViewOfSection` and `NtUnmapViewOfSection`
  with the child's process handle map views there and return the
  child's address.

  Once a child runs, it takes nothing more from outside. Those calls
  then fail with `ERROR_ACCESS_DENIED`, an answer programs already
  handle.
- **Sections the NT way.** `NtCreateSection` makes sections like
  `CreateFileMapping`: names under `\BaseNamedObjects` go to winobj.
  `NtMapViewOfSection` in this process maps views like `MapViewOfFile`.
  winrun chooses where a view goes, so a requested address gives
  `STATUS_CONFLICTING_ADDRESSES`.
- **Attribute lists.** winrun lays out the opaque list itself. Only the
  handle list changes what it does. The other attributes (parent
  process, mitigation policies and so on) are accepted and have no
  effect.

## Consequences
- `sections.exe` runs at every boot and follows the sandbox pattern
  above. The child checks everything its parent passed and answers
  through the shared view.
- Handles into a running child, and inheritance of events, mutexes,
  semaphores and unnamed pipes, are left for later. ADR-0040's sandbox
  work (day 43) builds on this gate.
