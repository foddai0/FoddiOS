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
2. **File scanner and quarantine** (done second). `securityd` (vfs only) looks at the downloads
   folders (`Downloads`, `Scaricati`, at the root of the disk and in each folder of `Users`) every 15 s
   and walks the whole disk after 60 s and every
   10 minutes; files already judged (same path, size and time) are skipped, and an encrypted one waits for the first scan after the sign-in
   (ADR-0112). `foddi-scan` judges
   a file: its SHA-256 on the list of known malicious files (for now the EICAR test file, kept
   only as a hash so FoddiOS's files never look like it to other scanners) moves it to
   `FoddiOS/quarantine` under a dated name and adds a line to `FoddiOS/quarantine/index`
   (stored name, original path, hash, time, what it is), so it can be restored; a Windows
   program with a document's name or a double extension (`fattura.pdf.exe`) is a warning, a
   script in a downloads folder a notice. Only known files are moved: a guess never takes a
   user's file away. Larger files than 32 MiB are judged by name and first bytes only.
3. **Inventory and exposure**. First part done: securityd has an endpoint (`libfoddi::security`,
   claude-d's badge) and writes an English report: the system's version, the scanner's state and
   last findings, the quarantine, the firewall's ping policy and open ports (read from
   `FoddiOS/firewall.conf` with `foddi-netfilter`) and the port scans in the journal's tail.
   Claude reads it with the `security_status` tool (read class, `ACTION_SECURITY_STATUS` 13).
   Second part done (2026-12-17): netd lists the TCP ports it listens on (`NET_LISTENING` 22, any
   client); securityd names the FoddiOS service behind each (web panel, SMB and NFS shares,
   `foddi_scan::exposure`) and says who the firewall lets reach it, from the rules netd enforces now (its
   default rules included: the panel, SMB and NFS are open to the local network until the user
   changes them; `FoddiOS/firewall.conf` only when netd does not answer), in the report and as counts on the Security page. Components:
   the kernel, drivers and services ship as one FoddiOS image with one version, so the report
   names that version and the update path rather than per-driver versions.
4. **Vulnerability feeds**: NVD CVE API 2.0 and the CISA Known Exploited Vulnerabilities catalog,
   fetched over HTTPS by claude-d's or a new fetcher's TLS stack, matched against the inventory;
   vendor advisories later. The boot test serves stand-in feeds from `tools/nethelper.py`.
   First part done (2026-12-17): securityd itself fetches CISA's KEV catalog (public, no key) with
   `foddi-tls` and the bundled roots, once a day after the home network was probed (ADR-0036),
   and reads it as it arrives (`foddi_scan::kev::Splitter`, entries up to 4 KiB, host-tested). The
   watch terms are the devices' makers (not virtual cards) and the products their banners name
   (`OpenSSH`, `Boa`, ...); matches become tagged warnings (`securityd: warning: known exploited
   vulnerability CVE-... may affect A [term]`) and a part of the security report. securityd shares
   one netd connection between probes and feeds (netd keeps one buffer per badge).
   Second part done: after the catalog, securityd searches the NVD CVE API 2.0 by keyword for up
   to 8 watch terms a day, one request every 7 s (below NVD's public limit of 5 in 30 s without
   a key), 20 records each (`foddi_scan::nvd`, host-tested; records are cut by the same
   splitter, now with entries up to 16 KiB). It keeps the number of records and the most severe
   one (CVSS 4.0, then 3.1, then 3.0 base score); a score of 9.0 or more is a tagged warning.
   Only the maker or product name is sent, never an address. NVD's terms of use ask for the
   notice "This product uses the NVD API but is not endorsed or certified by the NVD.": it is
   in the security report, under the list in Settings > Devices and in the README (ADR-0042).
   Third part done (2026-12-21): when a banner says the product's version (`OpenSSH_9.6`,
   `Boa/0.94.14`), up to 200 records are read and each is checked against that version with the
   ranges NVD publishes (`configurations`, `foddi_scan::nvd::affects`). The comparison is made on
   this computer: the version is never sent. The log and the report say how many of the records
   read cover it, and that the maker may have fixed them without changing the number (Linux
   distributions do); both call it FoddiOS's own comparison, since the NVD did not make it.
   Without a version (or an SSH banner) the first word may be the name its owner gave the device
   (`annas-nas login:`), so it is not searched; the maker still is. Records longer than 16 KiB are skipped, so the count can be too low.
   A personal NVD API key was considered and left out: it raises the limit from 5 to 50 requests in
   30 seconds, but FoddiOS makes at most 8 a day, so it would save under a minute and leave one
   more secret, tied to the user's e-mail address, to look after.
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
- The first `healthtest` boot puts the EICAR test file (made by `tools/mkeicar.py`) and a
  disguised program in `Downloads`; it checks the quarantine, the index and that the disguised
  file stays where it was.
- Later steps add the inventory, the feeds, the Security app and their own boot tests.
