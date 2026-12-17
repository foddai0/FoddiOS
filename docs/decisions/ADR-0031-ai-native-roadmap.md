# ADR-0031: An AI-native system: the A track

- Status: accepted (2026-12-17, Valerio's direction after the first roadmap)

## Context
The first roadmap (M0–M17, plus the installer, networking, the browser and the server work)
gave FoddiOS the basics of a current operating system and a Claude agent that can act on files,
apps and windows when asked (ADR-0011, ADR-0012). Valerio set the next goal on 2026-12-17: an
operating system with AI in everything, in the spirit of "Jarvis". He listed, in order of
importance:

1. **A system that keeps itself healthy with Claude.** Errors, driver failures, crashes and
   performance problems reach Claude, which diagnoses them and repairs what it safely can, within
   rules the user sets. Reporting bugs to the developers comes later.
2. **A security center** that analyses the whole machine: suspicious or malicious files, open
   ports, attacks on the machine, known vulnerabilities checked against official sources.
3. **A home network manager**: every device on the user's own network, named and grouped by the
   user, with its address, ports and services, and its risk (the classic old IP camera).
4. **Activity memory**: what the user worked on yesterday or last week (files, windows, browser
   pages), restored on request.
5. **Voice**: speaking to the system from the moment it starts.
6. Later: automation of apps ("play my playlist"), mail to calendar, calls, a FoddiOS
   communication app.

The familiar basics stay, so that moving to FoddiOS is not a leap for users.

## Decision
- **A new track, A1–A12**, in `ROADMAP.md`, in Valerio's order. It becomes the main line of
  work. The Windows track (M18–M25), the server and NAS track (S) and virtual machines (V) go on
  as parallel tracks; parallel threads keep working on disks, themes and the Dell PowerEdge R710.
- **One event bus for the whole system** (A1, ADR-0032). Every part of FoddiOS reports to it:
  kernel lines, service crashes and restarts, driver failures, disk alerts, firewall refusals,
  update results, health samples. The journal is kept on the machine. Everything else in the
  track (health, security, network, memory) reads from it and writes to it, so there is one
  place to look and one place where Claude looks.
- **Detection is local, judgement is Claude's.** FoddiOS's own code finds the facts (a service
  restarted five times, a port that opened, a file whose hash is on a list). Claude is asked to
  explain them, link them and choose a repair. The system works, less cleverly, without a key.
- **Every action Claude takes goes through one catalog of typed actions** with a risk class:
  *read* (runs freely), *change* (runs and is logged), *destructive or security-relevant*
  (asks, unless the user's rules allow it). This extends the agent's model of ADR-0012 instead
  of replacing it: the "full control" switch becomes one of the rules. Claude never runs code
  of its own on the machine; it can only call actions FoddiOS defines.
- **Rules belong to the user.** For each family of automatic actions (restart a service, end a
  runaway program, free space, quarantine a file, block an address) the user picks Off, Ask or
  Automatic in Settings. The defaults are conservative: only restarting a crashed service is
  automatic.
- **What goes to Claude is visible and minimal.** Automatic diagnosis sends events and numbers,
  not file contents, keys or passwords; the journal keeps a copy of every request made on the
  user's behalf, so the user can see what was sent. Only the official Messages API with the
  user's Console key is used (ADR-0011).
- **Official sources for vulnerabilities**: the NVD CVE API 2.0, the CISA Known Exploited
  Vulnerabilities catalog and vendor advisories, fetched over HTTPS with certificate checks.
- **Network scanning is limited to the user's own network**: only the private (RFC 1918, ULA)
  networks FoddiOS is directly attached to, after the user agrees once, at a gentle rate. No
  exploit is ever tried against a device; risk comes from what devices announce and from the
  advisories.
- **Activity memory is local and under the user's control**: kept on the disk only, with a
  pause switch, per-app exclusions, deletion of a day or of everything, and a retention limit.
- **Voice needs a decision of its own** (A8): Claude's API takes text and pictures, so speech
  recognition and speech synthesis need another engine, on the machine or an official service.
  The choice gets its own ADR when the audio stack (A7) exists.

## Alternatives
- **Keep the old order** (Windows programs first). Rejected by Valerio's priorities: the Windows
  track continues, but the AI-native features are the reason for FoddiOS.
- **Let Claude run commands or scripts directly.** More powerful, but impossible to bound or
  explain; typed actions keep every effect known, logged and subject to the rules.
- **Send every error to Claude as it happens.** Expensive and noisy; incidents are grouped first
  and sent under the user's rules, or when the user asks.

## Consequences
- New servers: `eventd` (A1), `healthd` (A2–A3), a security service (A4), a network discovery
  service (A5), `memoryd` (A6), audio and voice services (A7–A8).
- New Claude tools in `claude-d` for each area, all behind the action catalog.
- `docs/BACKLOG.md` gets a new Tier 0 with the A items.
