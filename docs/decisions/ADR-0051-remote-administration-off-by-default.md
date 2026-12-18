# ADR-0051: Remote administration and sharing off by default

## Context

The legal review of 2026-12-17 (BACKLOG LEG1) found that the web
administration panel (`webadmin`, TCP 80 and 443), the SMB server
(`smbd`, TCP 445) and the NFS server (`nfsd`) start on every machine with a
network, and the default firewall opens them to the local network. With
the first public release (1.0.0, ADR-0050) FoddiOS reaches people who boot
it on networks we know nothing about; a system that listens on the network
before anyone asked is a security and privacy risk.

## Decision

- A switch, **Remote administration and sharing**, on Settings > System
  (the card that already showed the panel's address). It is off on a fresh
  disk.
- The switch is the file `FoddiOS/sharing` on the disk
  (`libfoddi::sharing`): Settings makes it or removes it. `webadmin`,
  `smbd` and `nfsd` read it when they start and, without it, print that
  they are off and end. `webadmin` also removes the address it left in
  `FoddiOS/server`, so Settings does not show a stale one.
- The servers start once, at boot, so the switch takes effect at the next
  restart; the card says so until then.
- The firewall rules stay as they were: with the servers off there is
  nothing behind ports 80, 443, 445, 111 and 2049.

## Alternatives

- Starting and stopping the servers live from Settings: needs init to
  start services on request, which it cannot do yet. A follow-up.
- Only saying on the first screen that the services are on: still exposes
  machines whose users do not read it.

## Consequences

- Machines meant as servers or NAS must turn the switch on once, from the
  desktop. The boot tests that check the servers put `FoddiOS/sharing` on
  their test disk; `make test-release` checks that a fresh disk starts
  none of them.
