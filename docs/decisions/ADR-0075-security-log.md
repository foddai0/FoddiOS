# ADR-0075: The security log

- Status: accepted (2026-12-18; backlog item SEC6)

## Context
Security-relevant things already show up in the system log: the firewall blocking a connection or a port scan (netd), wrong passwords on the web panel and the file server (webadmin, smbd), NFS connections from networks it does not serve (nfsd), share access a user does not have (smbd), requests from clients without the right capability (netd's firewall rules, storaged), and update manifests or packages that fail their signature or checksum (updated). They are mixed with everything else in the day journal, and most of them are `info` lines, so the event journal (`events.log`, ADR-0032) does not keep them. A user who asks "did anyone try to get in?" has no single place to look.

## Decision
- **`foddi_events::security` decides.** A fixed table of rules, each a source and a phrase of that source's text, maps a log line to one of four kinds: `refused` (connection or request from the network refused), `sign-in` (wrong password, or sign-in locked), `denied` (a right the program or user does not have) and `update` (an update or app package refused). Rules name the source, so a phrase printed by another program does not match. Sources are not authenticated (as for the journal): a program could print a line under another program's name and add a false entry; it cannot remove one. Sign-in through the desktop's own sign-in screen has no password yet (SEC5); it gets a rule when it does.
- **eventd writes `FoddiOS/security.log`.** Every matching line goes there as `YYYY-MM-DD HH:MM:SS kind source: text`, whatever its severity, kept in memory until the disk is there like the other journal files. The file moves to `security.old.log` past 128 KiB at start, so two files at most are kept. The first event of each kind in a boot is also said in the log (`eventd: security event: sign-in (smbd)`), which the boot tests look for; eventd's own lines are never classified, so this does not echo.
- **New lines where the case was silent.** netd now logs a refused firewall rule change (`netd: firewall: rule change refused: no administrator capability`) and webadmin logs a locked sign-in.
- **Settings shows the log.** A "Security log" button on the Security page opens Security > Security log: a count per kind over the last 8 KiB of the file and the latest nine events, newest first, each with its kind, time and line.

## Alternatives
- *Each server writes the security log itself*: every server would need the disk and its own file handling, and the journal already reads every line.
- *A severity tag (`security:`) in the lines*: the severity tags already have a meaning, and the lines would change in every server and test; matching the existing lines keeps them as they are.

## Consequences
- `make test`: the network test expects the `denied` and `refused` security events from netd; the server test finds a webadmin and an smbd wrong password, the refused NFS connection and the refused share in `FoddiOS/security.log` on its disk; the update test expects the `update` event for the tampered manifest; the health test puts six events in `security.log` and opens Security > Security log (counts in the log, screenshot checked).
- The log holds IP addresses and user names of sign-in attempts, like the journal. It stays on the machine; Claude gets it only through the redacting tools (ADR-0042), when a tool for it is added.
