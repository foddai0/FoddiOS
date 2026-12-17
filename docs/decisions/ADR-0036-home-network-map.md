# ADR-0036: The home network manager (A5)

- Status: accepted (2026-12-17, A track, ADR-0031); steps after the first are a plan

## Context
Valerio wants FoddiOS to map his home network: list the devices, rename and organise them, see
their addresses, ports and services, and judge the risk of each (old IP cameras with open Telnet
or default panels). Looking at other people's networks is not acceptable, and even on one's own
network discovery should be a conscious choice.

## Decision
- **Consent first.** Nothing is swept unless `FoddiOS/network-discovery` holds `on` (written by
  Settings, step 1b; off when missing). netd reads it before every sweep.
- **Own private network only.** `foddi_lan::sweep_range` accepts only RFC 1918 and link-local
  addresses, and never more than the /24 around this computer, whatever the netmask.
- **Step 1, ARP sweep in netd** (`servers/netd/src/lan.rs`, `libc/lan` host-tested): 3 s after
  the address is known and every 10 minutes, netd sends one ARP request per address (4 per
  100 ms tick, a /24 in about 6 s) and remembers who answers in a table of 64 devices (address,
  MAC, first and last seen). New devices are logged (`netd: lan: found A (MAC, maker)`), the
  maker coming from a short OUI list; randomised MACs (phones) are named as such. Programs read
  the table with `NET_DEVICES` (19).
- **Step 1b, consent and list in Settings, Claude's tool**: Network & internet > Devices has the
  switch "Find the devices on my network" (`NET_SET_DISCOVERY` 20, administrators only), which
  netd saves to `FoddiOS/network-discovery` and acts on at once (a sweep starts; off stops the
  current one). The page lists the devices found (address, maker, MAC) and refreshes while open.
  claude-d's read-only `network_devices` tool gives Claude the same table, or tells it that
  discovery is off and where the user turns it on; Claude cannot turn discovery on itself.
- **Later steps**: mDNS, SSDP/UPnP and NetBIOS names (netd needs multicast receive); gentle TCP
  probes of common ports with banners (HTTP, RTSP, Telnet, SSH), rate-limited and only on
  discovered devices; names and groups chosen by the user and saved; risk rules (open Telnet,
  default panels, versions against advisories, shared with the Security Center, ADR-0035); the
  network map app; Claude's explanations.

## Alternatives
- *A separate discovery service*: it would need raw frames, which only netd has; ARP belongs in
  the stack.
- *Ping sweep*: many devices drop pings; every IPv4 device must answer ARP on its own network.

## Consequences
- The first `healthtest` boot turns discovery on and expects QEMU's gateway and DNS addresses
  (10.0.2.2 and 10.0.2.3) to be found; the other boots, without consent, sweep nothing.
- The second `healthtest` boot opens Settings > Network & internet > Devices, turns discovery on
  and expects the sweep and the saved choice; the desktop test's stand-in agent calls
  `network_devices` (discovery off there).
