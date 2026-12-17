# ADR-0035: The Security Center (A4)

- Status: accepted (2026-12-17, A track, ADR-0031); steps after the first are a plan

## Context
Valerio wants a security center with Claude built in: scan downloaded files, watch for attacks on
the network ports, check the computer's components against official vulnerability sources, and
explain what it finds. FoddiOS already has a default-deny firewall (ADR-0021), a journal of
events (ADR-0032) and a health monitor (ADR-0033); the Security Center builds on them.

## Decision
The Security Center is built in steps, each one useful and tested on its own:

1. **Intrusion signs in the firewall** (done first). `foddi-netfilter::ScanWatch` follows up to 8
   senders whose packets are dropped: 10 or more different ports within 10 s is a port scan.
   netd prints one warning per scan (`netd: warning: port scan from A: 10 or more ports tried in
   N s, all blocked`), then stays quiet about that sender for 5 minutes; eventd journals it, so
   Claude's `system_events` tool and the future Security app see it. Broadcasts and pings do not
   count. The firewall already drops such packets silently, so detection changes nothing on the
   wire.
2. **File scanner and quarantine**: a `securityd` service with a list of SHA-256 hashes of known
   malicious files (starting with the EICAR test file, the antivirus industry's standard test
   string), checks for suspicious Windows programs and scripts (packed executables, scripts in
   the Downloads folder that start other programs), and a quarantine folder
   (`FoddiOS/quarantine`, files renamed and listed with where they came from, restorable).
3. **Inventory and exposure**: the components and versions of the system, the listening ports,
   the firewall's open rules and exposed services (shares, the web panel).
4. **Vulnerability feeds**: NVD CVE API 2.0 and the CISA Known Exploited Vulnerabilities catalog,
   fetched over HTTPS by claude-d's or a new fetcher's TLS stack, matched against the inventory;
   vendor advisories later. The boot test serves stand-in feeds from `tools/nethelper.py`.
5. **The Security app** with a score and the findings, and Claude's analysis with proposed fixes,
   under the agent permission model (ADR-0012): every change is confirmed by the user.

## Alternatives
- *Counting every dropped packet*: a busy network with one misbehaving device would look like an
  attack; distinct ports per sender is the usual sign of a scan.
- *Answering scans with resets or blocking the sender*: the firewall's silence already hides the
  computer; blocking by address can lock out the user's own devices on a shared network.

## Consequences
- The network boot test forwards 12 extra ports and `tools/nethelper.py` sweeps them slowly; the
  test expects the port scan warning.
- Later steps add `securityd`, the Security app and their own boot tests.
