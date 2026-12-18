# ADR-0074: A security watch agent, twice a week

- Status: accepted (2026-12-17)

## Context

FoddiOS implements its own TLS, cryptography, TCP/IP, HTTP, NTP, SMB and NFS
servers, a web admin panel, a PE loader for Windows programs and parsers for
images, file systems and update packages, and it ships third-party code
(Limine, the Mozilla root list, fonts). New attacks on these protocols and
formats are published every week. Almost none of them name FoddiOS, because
its code is its own, but the same bug classes and protocol-level attacks apply.
Valerio asked for an agent that follows the sites and publications where
exploits, zero-days and known bugs appear and regularly checks whether
FoddiOS has the same problems.

## Decision

- A Claude Code agent, `.claude/agents/security-watch.md`, reads public
  sources (CISA KEV, NVD, GitHub Security Advisories and RustSec, OSV,
  Exploit-DB listings, Google Project Zero, CERT/CC, oss-security and
  security news), maps each item to a FoddiOS component, reads the matching
  FoddiOS code for the same bug class, and does one deeper audit of one area
  per run, in rotation.
- It only reads. It never downloads or runs exploit code, never scans or
  attacks a machine, and never puts repository contents or personal data into
  web queries.
- Its report has a public part and a private part. The public part goes to
  `docs/security/reports/YYYY-MM-DD.md` through a normal pull request. Each
  unfixed critical or high finding goes into a draft private GitHub security
  advisory, never a public issue, and is published only after the fix is
  released (SECURITY.md).
- It runs twice a week as a scheduled Claude Code task, and before each
  release. The session that runs it files the report and tells the project
  coordinator the outcome.

## Alternatives

- **Rely on the Security Center (ADR-0035)**: it matches the home network's
  devices against KEV and NVD, but it does not look at FoddiOS's own code.
- **Run a fuzzer or static analyser in the gate**: useful and still planned
  for the parsers, but it finds only what it is pointed at and does not follow
  newly published attack classes.
- **Daily runs**: little more value for a one-person project, at several
  times the cost.

## Consequences

- Two agent runs a week, each a bounded read of the sources and the tree.
- The agent can miss problems or flag false ones; its report says how each
  item was checked. It is not an audit and does not make FoddiOS secure.
