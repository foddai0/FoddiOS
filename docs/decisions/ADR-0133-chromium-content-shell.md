# ADR-0133: Chromium's content_shell in winrun, part 1

- Status: accepted (2026-12-23)

## Context
Day 46 of the Windows plan (ADR-0040): Chromium's `content_shell`, the
smallest program that runs Chromium's browser engine, must start in
winrun and print its version (`content_shell --version`). It is the
first program of that size (a 250 MB executable, 506 124 relocations,
about 4 000 imports from 60 DLLs, a third of them delay-loaded), and the
first built with Microsoft's toolchain rather than MinGW.

Sources: Microsoft's public documentation on learn.microsoft.com
(accessed 2026-12-23) of each function added, of `SECURITY_DESCRIPTOR`,
`ACL`, `ACE_HEADER`, `EXPLICIT_ACCESS_W`, `TRUSTEE_W`, the Security
Descriptor Definition Language, `IO_STATUS_BLOCK`,
`FILE_FS_DEVICE_INFORMATION`, the delay-load helper's `DelayLoadInfo`
and its exception codes, and `ProcessPrng`; the PE format specification.
Chromium's own sources (BSD-style licence) were read only to learn why
the program stopped where it did (for example `base/win/iat_patch_function.cc`);
nothing from them is in FoddiOS. The MinGW-w64 headers served only to
check constant values and structure offsets.

## Decision
- **The program is fetched, never bundled.** `tools/chromium.sh` fetches
  the content_shell build the Chromium project publishes for Windows x64
  at revision 1781464 from its public snapshots bucket, checks it
  against the SHA-256 recorded here
  (`89443835e1c212d772f252a79a03d90077858f344c4d70c7f16ccd5bcee7281e`),
  unpacks it unmodified and adds Chromium's `LICENSE` next to it. It goes
  only onto the test disk of `make test-winapps` (`C:\winapps\chromium`),
  never into the repository or onto the FoddiOS image.
- **The FAT server reads large files in linear time.** Finding the
  cluster at an offset walked the chain from the file's start on every
  read (quadratic: 116 s to read the 250 MB executable). The volume now
  remembers the last cluster found in a chain and continues from it
  (`chain_cache`, cleared when the FAT changes): 2.9 s.
- **Reserved memory is sparse.** Chromium's allocator reserves pools of
  16 GiB and aligns them by reserving more, releasing and reserving
  again at a chosen address. winrun kept a state per 4 KiB page of every
  reservation (zeroing tens of MB per call) and refused chosen
  addresses, so the program looped. A region now keeps page states only
  for the 64 KiB granules that have memory, and `VirtualAlloc` with an
  address reserves there when that address space is free.
- **New functions**, each from its documentation:
  - KERNEL32 (`api/k32extra.rs`, about 110): fiber-local storage on top
    of thread-local storage, pointer encoding as identity, process and
    thread information, heaps, power, locale enumeration, volume paths,
    `K32*`, the `*Ex` memory functions for the program's own process,
    `OpenProcess` of its own id. Functions about other processes'
    memory and threads, serial ports, tool-help snapshots and device
    control fail with an error instead of pretending.
  - BCRYPTPRIMITIVES `ProcessPrng`; NTDLL `NtWriteFile` and
    `NtQueryVolumeInformationFile` (device information only); WS2_32 by
    ordinal (Winsock 1.1).
  - ADVAPI32 (`api/advacl.rs`): security descriptors (absolute and
    self-relative), ACLs and ACEs, `SetEntriesInAclW`, SDDL in both
    directions, `GetSecurityInfo`, event tracing and the event log.
- **Security descriptors describe, they do not decide.** winrun keeps
  no descriptor per object: access between programs is decided by
  FoddiOS's sandbox and by winrun's tokens (ADR-0131). So every object
  is described alike (owned by the user, all access for the user and
  SYSTEM, labelled with the process's integrity level), `SetSecurityInfo`
  checks what it is given and keeps nothing, and `AccessCheck` fails
  rather than make up an answer. Event tracing has no sessions: events
  are dropped, as Windows drops them when nobody listens; event log
  entries go to the FoddiOS log.
- **Clearer failures.** A delay-loaded import that is missing now names
  the DLL and function in the log (from the helper's `DelayLoadInfo`),
  as a missing ordinary import already did, and a failed `LoadLibrary`
  names the DLL. `LoadLibrary` of the program's own file name returns
  the program.

## Consequences
- content_shell runs in winrun under test; the test boots with 2 GiB of
  memory and a 768 MiB test disk, and needs the network once to fetch
  the program.
- Programs that rely on per-object security (setting a DACL to keep
  another program out) get no such protection from winrun; FoddiOS's
  sandbox gives its own.
- Later days (47 onwards) start the GPU and renderer processes.
