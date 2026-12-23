# ADR-0131: Tokens, integrity levels, window stations and desktops

- Status: accepted (2026-12-23)

## Context
Day 44 of the Windows plan (ADR-0040). A sandbox broker, Chromium's
first, reads its own token, makes a restricted token (groups for deny
only, restricting SIDs, privileges removed, low integrity), makes a
desktop of its own, and starts its children with both. The children then
look at their own token. winrun had no SIDs, tokens or desktops at all.

Sources: Microsoft's public documentation on learn.microsoft.com
(accessed 2026-12-23) of the SID format and string form, the well-known
SIDs, `GetTokenInformation` and the `TOKEN_*` structures,
`CreateRestrictedToken`, `SetTokenInformation`, `CheckTokenMembership`,
the privilege constants, mandatory integrity control, `CreateProcessAsUser`
and the window station and desktop functions. The MinGW-w64 headers
served only to check structure offsets and enumeration values; no header
text was copied.

## Decision
- FoddiOS has one user account per session, so every Windows program
  runs as one Windows user: a SID in a fixed machine domain
  (S-1-5-21-2001-2002-2003-1001), with the usual groups (Everyone, Users,
  Interactive, Authenticated Users, the logon session), the privileges of
  a standard user and medium integrity (`winrun/src/security.rs`).
- Tokens are objects behind handles. `OpenProcessToken` gives the
  process's own token, so lowering its integrity lowers the process's.
  Threads can impersonate (`ImpersonateSelf`, `SetThreadToken`,
  `ImpersonateLoggedOnUser`, `RevertToSelf`). The query and set functions
  exist in advapi32 and as `NtQueryInformationToken` and friends.
- `CreateRestrictedToken`, `DuplicateToken(Ex)` and `SetTokenInformation`
  (integrity, only lower) make the tokens a sandbox needs.
  `CreateProcessAsUserW` hands the token to the child in its launch block
  (`token=`), and a child of any program gets its parent's token, so a
  sandboxed program's children stay sandboxed.
- What a token enforces: a process below medium integrity can only
  create, change or delete files under its user's `AppData\LocalLow`
  ("no write up"). Nothing else is checked against tokens: restricting
  SIDs, deny-only groups and privileges are reported, not enforced, and
  the registry is not checked. Do not rely on a token for isolation.
- There is one window station, `WinSta0`, with the desktop `Default`.
  Programs can create and open others, set them for a thread or the
  process and ask about them (`GetUserObjectInformation`). A child given
  `lpDesktop` reports that desktop. Windows on another desktop still
  show on the one screen.

## Consequences
- `sandbox.exe` checks the broker's token and SIDs, a restricted
  low-integrity token, the window station and a new desktop, and a child
  started with both that cannot write outside `AppData\LocalLow`, at
  every boot.
- Real isolation of a sandboxed program needs FoddiOS's own mechanisms
  (separate capabilities for each process); this is the Windows face of
  it only.
