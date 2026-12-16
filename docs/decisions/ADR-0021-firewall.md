# ADR-0021: Firewall and first network hardening

- Status: accepted (2026-12-12, asked by Valerio: "do we have a firewall, or is every port open?")

## Context
Until now nothing on FoddiOS listened on the network, so no port was open, but that was an accident of what had been written, not a policy. `netd` answered every ping, believed any DNS answer whose 16-bit id matched (from any sender, to a local port derived from that id), took DHCP answers from any port, learned ARP entries from whatever was announced on the network, and started TCP connections from sequential ports with a sequence number derived from the uptime. The server and NAS work (web panel, SMB, NFS) adds listening sockets, so the question "who may reach what" needs an explicit answer before those ship. (ADR-0020 went to the server and NAS work, merged at the same time.)

## Decision
- **Default deny for inbound, default allow for outbound.** Programs on FoddiOS reach the network freely, as on other desktop systems. From the network, only two kinds of packets come in: answers to what this computer sent, and packets an allow rule names.
- **The firewall is part of `netd`, the policy is its own crate.** FoddiOS has one network stack in one process, and every packet passes through it: filtering there costs no extra copy or IPC. The policy (`libc/netfilter`, `foddi-netfilter`) holds no sockets and does no I/O, so it is tested on the host like the other libraries.
- **Stateful by construction.** `netd` already knows its own TCP connections, pending DNS questions, DHCP exchange and pings; a packet that matches one of them is an answer and passes. Everything else is "new" and goes to the firewall:
  - a TCP connection request (SYN) or a UDP datagram is accepted only when a rule allows its protocol and port; a rule is limited to the **local network** (the sender is in this computer's subnet) or open to **anyone**;
  - an echo request follows the ping policy: nobody, local network (the default) or anyone;
  - a sender address that cannot be real (this computer's own, loopback, multicast, broadcast) is dropped whatever the rules say;
  - TCP segments that belong to no connection and are not connection requests are dropped.
- **Dropped means silent.** No TCP reset and no ICMP error is sent, so a scan cannot tell a closed port from an absent computer. Each drop is counted; drops of packets sent to this computer alone are kept in a log of 32 entries, one per sender, protocol and port with a count and the time of the latest (a scan cannot grow it, repeats cannot fill it). Broadcast chatter is counted but not logged. `netd` writes one line on the system log per new entry, five per second at most.
- **Default rules for the system's servers.** Until the user changes anything (no `firewall.conf` yet), the web administration panel (TCP 80, and 443 for HTTPS, ADR-0027), SMB (TCP 445) and NFS (TCP 111 and 2049) of the server work (ADR-0020) are reachable from the local network only, never from the internet. A port the firewall lets through but nobody listens on gets a TCP reset, as on any host; a port without a rule gets nothing. Rule names starting with `@` are catalog keys, so Settings shows the default rules in the user's language.
- **There is no "off" switch.** With no rules the firewall changes nothing for programs that only make outgoing connections, so there is nothing to gain by turning it off; a service that should be reachable gets a rule.
- **Who may change it.** Any program may read the state (`FW_STATUS`, `FW_RULES`, `FW_LOG`). Changing rules or the ping policy (`FW_ALLOW`, `FW_REMOVE`, `FW_SET_PING`) needs a `netd` capability whose badge has the administrator bit (`BADGE_ADMIN`). The shell, which holds netd's endpoint unbadged, mints one for each start of Settings and never sets that bit for other programs; init mints one for `net-check` in the network test. This is the capability model doing the work of an "administrator" account.
- **Settings > Network & internet** shows the connection (address, gateway, DNS), the firewall with the number of packets blocked, a switch for answering pings from the local network, a row that opens the **Firewall** page and the latest blocked senders. The Firewall page adds a rule (port, TCP or UDP, local network or anyone) and removes rules.
- **Rules are saved** by `netd` in `FoddiOS/firewall.conf` on the disk after every change (a short text file: `ping local`, `allow tcp 8080 local Name`), and loaded when `netd` starts, before it asks for an address. `netd` gets a vfs capability for that. Without a disk the rules live in memory.
- **Hardening of the stack itself**, in the same change:
  - DNS: random id and random local port per question (RFC 5452); an answer is accepted only from the server that was asked, from its port, to the port the question left from;
  - DHCP: only answers from the server port to the client port, and only while no lease is held;
  - UDP checksums are verified;
  - ARP: entries are learned only from packets addressed to this computer (a request for its address or an answer to its request), not from announcements to the whole network;
  - TCP: random local port and random initial sequence number for outgoing connections (RFC 6056, RFC 6528).

## Alternatives
- **A separate firewall process between the driver and `netd`**: cleaner isolation, but it would not know which packets are answers without duplicating the stack's state, and every frame would cross one more process.
- **Answering closed ports with a reset** (the classic TCP behaviour): friendlier to misdirected clients, but it tells a scanner that the computer exists. Desktop systems drop by default.
- **Opening a port automatically when a program listens on it**: convenient, but then any program could expose itself to the network. A listener and a rule are both needed; the system services that should be reachable get their rules from init, and Settings will ask the user for the others.

## Consequences
- A new service is reachable only once it has a rule; its rule should be added to the defaults or made by the user in Settings.
- Not covered yet: outbound rules per program, rate limiting of accepted connections (SYN floods against an open port), IPv6 (not implemented at all, so nothing to filter), DHCP renewal, and protection against a hostile device on the same local network answering ARP directly (a directed forged ARP reply is still believed).
- The firewall's log is not written to disk.
- Frames that netd's virtual switch passes between the network and virtual machines (ADR-0015) are not filtered: a VM has its own address, as a computer behind a bridge would, and protects itself.
