# ADR-0036: The home network manager (A5)

- Status: accepted (2026-12-17, A track, ADR-0031); all steps done (2026-12-21)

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
- **Step 2, gentle port probes in the Security Center** (`securityd/src/lan.rs`,
  `foddi_lan::probe` host-tested): with consent, 20 s after start and every 10 minutes,
  securityd reads netd's device list and tries 12 common ports on each device (FTP, SSH, Telnet
  and its 2323 twin, HTTP on 80/5000/8080, HTTPS on 443/8443, RTSP, MQTT, Dahua's 37777), three
  per second: a TCP connection with a 700 ms limit, the request HTTP (`HEAD /`) and RTSP
  (`OPTIONS`) wait for, and up to 1.5 s for the banner. The banner is one printable line: the
  `Server:` header, else the first line, without Telnet negotiation. Risk rules: Telnet and the
  Dahua service are high, FTP, RTSP and MQTT medium, and a few old web servers of cameras and
  routers (Boa 0.9x, GoAhead, old mini_httpd, uc-httpd) high. New open ports and risks are tagged
  lines (`securityd: warning: high risk on A port P (...)`), so they reach the journal; the map
  goes to `FoddiOS/network-map`, into the security report and into Claude's `network_devices`
  tool. securityd gets its own netd capability (badge 7). No password is ever tried and nothing
  beyond the listed devices is touched.
- **Step 3, names**: the user names devices by asking Claude (`name_device` tool, by IPv4 or
  MAC address, logged in the activity log like any change). Names are kept by MAC in
  `FoddiOS/device-names` (`aa:bb:cc:dd:ee:ff Name`, `foddi_lan::names`, host-tested), so a name
  follows a device whose address changes. Settings > Devices shows each device's name (else its
  maker) with the probes' open ports and worst risk; the network map and `network_devices` show
  the names too. Renaming and grouping inside the Settings page came with step 5.
- **Step 4, the names devices give themselves** (2026-12-21, `foddi_lan::announce`, host-tested):
  after the ports, securityd asks each found device for its name over UPnP (an `M-SEARCH`, then the
  description's `friendlyName`, maker and model), mDNS (the reverse name of its address) and
  NetBIOS (node status). **Every question goes to that one device**, not to a multicast group: the
  three protocols allow it, only devices already found are asked, other devices see nothing, netd
  needs no multicast and the firewall lets in only the answer to a question it saw leave. A device
  that answers only multicast questions keeps its maker's name. The description is read only from
  the device's own address, so a device cannot send this computer elsewhere. The texts come from
  other people's devices: they are cut to 40 bytes without control, invisible or quoting characters
  before they are kept, shown or given to an AI agent. They go to the network map and never to the
  log, because they often hold a person's name ("Anna's phone").
- **Step 5, names, groups and the map in Settings**: Network & internet > Devices shows the devices
  as a list or as a map around the router, with the colour of the worst risk; a click opens the
  device: its name and group (typed, or a group already in use), what it says about itself, and its
  open ports and risks. Groups are kept like names, by MAC, in `FoddiOS/device-groups`. The shown
  name is the user's, else the device's own, else its model, else its maker. The map is a view of
  this page rather than an app of its own: it needs the same data and the same capabilities.
- **Turning discovery off forgets** (2026-12-21): within 15 s securityd drops the devices, their
  ports and names, stops the lookups in the vulnerability lists and deletes `FoddiOS/network-map`.
  The names and groups the user gave stay.
- **Versions against advisories**: see ADR-0035, step 4.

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
- The first `healthtest` boot also expects the probes: the test network's helper plays an old
  camera with Telnet on port 2323 (reached at 10.0.2.2), which must be flagged as a high risk and
  written into the network map; its web server on 8080 must be found with its banner (`BaseHTTP/...`).
- The desktop test's stand-in agent names the QEMU gateway "Router di casa" with `name_device`;
  the test checks `FoddiOS/device-names` on the disk.
