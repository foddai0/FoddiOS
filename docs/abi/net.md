# Networking protocols (provisional)

Two IPC protocols carry network traffic: **NIC** between a network card
driver and `netd`, and **NET** between programs and `netd`. Constants and a
client (`libfoddi::net::Net`) live in `libc/libfoddi/src/net.rs`.

As with the filesystem protocols (`fs.md`), each client attaches one shared
buffer (64 KiB) with `ATTACH`; the server tells clients apart by the badge
of their endpoint capability. A reply's label is 0 on success or a negative
error code. Requests that wait on the network (DNS, ping, connect, receive)
are answered later, when the result is known or a timeout expires; the
client simply stays blocked in `ipc_call`.

## NIC (driver ← netd)

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `NIC_ATTACH` | `cap` = buffer | – |
| 2 | `NIC_INFO` | – | `data[0]` MAC address (low 48 bits, first byte lowest), `data[1]` link: bit 0 the driver watches it, bit 1 it is up; `data[2]` the Wi-Fi network's number (0 for a cable) |
| 3 | `NIC_SEND` | `data[0]` frame length, frame in the buffer | – |
| 4 | `NIC_RECV` | – | `data[0]` length of the frame copied into the buffer, 0 if none |
| 5 | `NIC_ALL_FRAMES` | `data[0]` 1: also receive frames for other addresses (promiscuous mode), 0: only the card's own | – |

The driver signals bit 0 of the `netd` events notification whenever frames
arrive, so `netd` never polls, and bit 2 (`NIC_LINK_EVENT`) when the link
comes or goes. A driver that does not watch the link counts as always up.

`netd` can have two cards, a cable and Wi-Fi (`wifi.md`), and uses one at a
time: the cable while it is plugged in, otherwise Wi-Fi. Moving to another
card or another Wi-Fi network ends the connections and asks for the
addresses again; a link that is back on the same network within 10 seconds
goes on (for a cable, which has no name, any return within 10 seconds counts
as the same network). A manual address is kept separately for the cable and for Wi-Fi.

Wi-Fi counts as a public network: rules for the local network let nobody
in, and the home network map does not look around. Virtual machines on the
external switch need the cable, because a Wi-Fi network takes frames from
the joined card's own address only; NAT works on both.

## NET (program ← netd)

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `NET_ATTACH` | `cap` = buffer | – |
| 2 | `NET_INFO` | – | `data[0..4]` address, netmask, gateway, DNS server (0 until DHCP finishes) |
| 3 | `NET_RESOLVE` | name in the buffer, `data[0]` length, `data[1]` DNS server (0 = from the network), `data[2]` port (0 = 53) | `data[0]` IPv4 address |
| 4 | `NET_PING` | `data[0]` IPv4 address | `data[0]` round trip in ms |
| 5 | `TCP_CONNECT` | `data[0]` address, `data[1]` port, `data[2]` timeout in ms (0 = 30 s) | `data[0]` socket id (`ETIMEDOUT`, `ECONNREFUSED`, `ENETUNREACH` when no route) |
| 6 | `TCP_SEND` | `data[0]` socket, `data[1]` length, bytes in the buffer | `data[0]` bytes accepted |
| 7 | `TCP_RECV` | `data[0]` socket, `data[1]` maximum length, `data[2]` flags (`NOWAIT` = 1: answer `EAGAIN` instead of waiting) | `data[0]` bytes in the buffer, 0 when the peer closed |
| 8 | `TCP_CLOSE` | `data[0]` socket (a connection or a listener) | – |
| 9 | `TCP_LISTEN` | `data[0]` port, `data[1]` flags (`LISTEN_LOCAL` = 1: on the loopback address only) | `data[0]` listener socket id (`EEXIST` if the port is taken) |
| 10 | `TCP_ACCEPT` | `data[0]` listener, `data[1]` flags (`NOWAIT`) | `data[0]` new socket id, `data[1]` peer address, `data[2]` peer port |
| 11 | `NET_WAIT` | `data[0]` sockets to report when writable (bit n = socket n), `data[1]` timeout in ms (0 = just look) | `data[0]` sockets that are readable (data, end of stream, reset) or, for listeners, have a connection to accept; `data[1]` the requested sockets with room in their send buffer |
| 12 | `NET_RESOLVE_ALL` | as `NET_RESOLVE` | `data[0]` addresses written to the buffer (16 bytes each, IPv4 mapped), `data[1]` how many of them are IPv6 |
| 13 | `TCP_CONNECT6` | the 16-byte address in the buffer, `data[1]` port, `data[2]` timeout in ms (0 = 30 s) | `data[0]` socket id |
| 14 | `NET_PING6` | the 16-byte address in the buffer | `data[0]` round trip in ms |
| 15 | `NET_STATUS` | – | `data[0]` bytes written to the buffer (layout below) |
| 21 | `UDP_EXCHANGE` | the 16-byte server address in the buffer, then the datagram; `data[0]` its length (1-512), `data[1]` the server's port, `data[2]` timeout in ms (0 = 2 s, at most 10 s) | `data[0]` length of the answer, copied to the start of the buffer (`ETIMEDOUT`, `ENETUNREACH`) |
| 22 | `NET_LISTENING` | – | `data[0]` TCP ports listened on, written to the buffer (2 bytes each, little endian, each once); any client may ask (A4 step 3) |
| 23 | `NET_COUNTERS` | – | `data[0]` bytes received on the card since boot, `data[1]` bytes sent, `data[2]` frames received, `data[3]` frames sent, `data[4]` 1 when an IPv4 lease or a global IPv6 address is set (ADR-0072, the Task Manager) |
| 24 | `UDP_OPEN` | `data[0]` local port (0: a free one from 49152 up) | `data[0]` socket id (its `NET_WAIT` bit, from 32 up), `data[1]` the local port (`EADDRINUSE`, `ENOMEM`) |
| 25 | `UDP_SENDTO` | the 16-byte address in the buffer, then the datagram; `data[0]` socket id, `data[1]` its length (at most 1472), `data[2]` the port | `data[0]` bytes sent (`ENETUNREACH`) |
| 26 | `UDP_RECVFROM` | `data[0]` socket id, `data[1]` most bytes to copy | `data[0]` bytes copied after the sender's 16-byte address at the start of the buffer, `data[1]` the sender's port, `data[2]` the datagram's length; `EAGAIN` when none waits (it never blocks) |
| 27 | `UDP_CLOSE` | `data[0]` socket id | – |

`UDP_EXCHANGE` (ADR-0045, used by the time service for SNTP) sends from a
random local port; only a datagram from the server's address and port to
that local port answers it, before the firewall looks at anything, and
the port is forgotten once the call returns.

TCP connections to 127.0.0.0/8 and ::1 stay inside `netd`
(`loopback.rs`): they need no lease, and the firewall does not see them
(on a computer without a network card `netd` answers `ENODEV` to everything,
loopback included). A `LISTEN_LOCAL` listener takes only those. Of the
listeners for the network, only an app's also takes connections from
loopback, as programs expect; a system service's refuses them, so no
program reaches it around the firewall. Frames from outside that claim a
loopback address are dropped. UDP has no loopback yet.

UDP sockets (`UDP_OPEN`..`UDP_CLOSE`, Windows Sockets) keep up to eight
datagrams each. A datagram from an address and port the socket has sent
to is an answer and is kept without asking the firewall; any other one
reaches the socket only if the firewall lets it in. `NET_WAIT` reports
UDP sockets with their ids (32 and up): readable while a datagram
waits, always writable.

Apps (badges from `APP_BADGE_BASE`, 0x1000, up, without the
administrator bit: what the shell starts, Windows programs included) may
not listen on or open ports below 1024, nor ports the firewall has a
system allow rule for: those belong to the system services (`EACCES` from
`TCP_LISTEN` and `UDP_OPEN`). A rule the user made in Settings (named
`@custom`) opens its port for programs instead, as allowing a program
through the firewall does elsewhere. The opening is per port, not per
program: any app may then listen on it, and Settings says so. A remembered peer is forgotten two minutes
after the socket last sent to it.

Servers are single-threaded: they listen, then loop on `NET_WAIT`, accept
and read with `NOWAIT`, and write what fits (`TCP_SEND` returns the number
of bytes it queued). A client has at most one `NET_WAIT` pending; a new one
answers the old one with nothing ready. Connections accepted from a
listener belong to the listener's client and keep their socket id after
the peer goes away, until the client closes them, so the client always
learns that a connection ended (`TCP_RECV` returns 0 or `EPIPE`).

Addresses in the buffer are 16 bytes, network order; an IPv4 address is
IPv4 mapped (`::ffff:a.b.c.d`). Calls other than `NET_INFO`, `NET_STATUS`, `NET_COUNTERS`
and the firewall calls answer `ENETDOWN` until there is an IPv4 lease or a
global IPv6 address.

`NET_STATUS` layout (little endian where wider than a byte): 0 version
(1); 1 DHCPv4 state (5 manual address; 0 discovering, 1 requesting, 2 bound, 3 renewing, 4
rebinding); 2-7 MAC address; 8 IPv4 address, 12 netmask, 16 gateway (big
endian, 0 without a lease); 20 lease seconds left (`u32::MAX` = no limit);
24 number of DNS servers; 25 number of global IPv6 addresses; 26 flags (bit
0 IPv6 router known, bit 1 M, bit 2 O from its advertisement, bit 3
link-local address valid); 27 DHCPv6 phase; 28 IPv6 link MTU (2 bytes);
30 the Wi-Fi card is in use; 31 there is a link; 32
link-local address; 48 router; 64 up to four global addresses, 20 bytes
each (address, prefix length, origin: 1 SLAAC, 2 DHCPv6, 2 bytes padding);
144 up to six DNS servers, 16 bytes each (IPv4 ones first).

Virtual switch calls (labels 16-18):

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 16 | `PORT_OPEN` | `data[0]` MAC address (as `NIC_INFO`), `data[1]` switch (0 external, 1 internal, 2 NAT), `cap` = notification (send right) | – |
| 17 | `PORT_SEND` | `data[0]` frame length, frame in the buffer | – |
| 18 | `PORT_RECV` | – | `data[0]` length of the frame copied into the buffer, 0 if none |

`PORT_*` are the virtual switch (ADR-0015): a virtual machine monitor
opens one port per client badge for its guest's network card. netd switches
frames between the ports, its own stack and the physical card by
destination MAC; it signals bit 0 of the port's notification when frames
wait. A port may only send frames with its own source address, and a MAC
address may only be used by one port. Frames stay on the port's switch:
the external switch reaches FoddiOS's stack and the physical card; on the
internal (192.168.138.0/24) and NAT (192.168.137.0/24) switches FoddiOS is
the gateway `.1`, with a DHCP server, and on the NAT switch it translates
the machines' traffic to its own address (ADR-0015).

IPv4 addresses are `u32` in host byte order (`10.0.2.15` = `0x0a00020f`).

Errors: `ENETDOWN` (-100, no DHCP lease yet), `ETIMEDOUT` (-110),
`ECONNREFUSED` (-111), `EHOSTUNREACH` (-113, ARP failed), `ENOENT` (-2, name
not found), `EINVAL`, `ENOMEM` (no free socket).

## Firewall (program ← netd)

Design in ADR-0021. Reading is open to every client; changes need a netd
capability whose badge has the administrator bit (`BADGE_ADMIN`, bit 63), otherwise
the reply is `EPERM`. The Security Center's capability (`BADGE_FIREWALL_CARE`, bit 62) may use
`FW_REMOVE`, and `FW_ALLOW` only for exactly a rule it removed before (netd keeps the list in
`FoddiOS/firewall-closed`). These calls work before DHCP has finished.

| Label | Name | Request | Reply |
|---|---|---|---|
| 32 | `FW_STATUS` | – | `data[0]` packets dropped, `data[1]` new inbound packets accepted, `data[2]` ping policy (0 nobody, 1 local network, 2 anyone), `data[3]` number of rules |
| 33 | `FW_RULES` | – | `data[0]` number of rules; the buffer holds them, 25 bytes each |
| 34 | `FW_LOG` | – | `data[0]` number of entries, `data[1]` netd's uptime in ms; the buffer holds them, most recent first, 20 bytes each |
| 35 | `FW_ALLOW` | `data[0]` protocol (6 TCP, 17 UDP), `data[1]` port, `data[2]` scope (1 local network, 2 anyone), `data[3]` length of the rule's name in the buffer | – (replaces the rule for the same protocol and port) |
| 36 | `FW_REMOVE` | `data[0]` protocol, `data[1]` port | – (`ENOENT` when there is no such rule) |
| 37 | `FW_SET_PING` | `data[0]` policy | – |
| 38 | `NET_IPV4_SET` | `data[0]` 0 automatic (DHCP), 1 manual: `data[1]` address, `data[2]` netmask, `data[3]` gateway (0 = none), `data[4]` DNS server (0 = none). Administrators only | – (`EINVAL` for a netmask that is not contiguous, an address that is not unicast, or a gateway outside the network) |
| 39 | `NET_PUBLISH` | `data[0]` outer TCP port (1024 to 49151, outside the NAT range), `data[1]` inner port, `data[2]` the machine's MAC on the NAT switch (low 48 bits). Only a badge with `BADGE_PUBLISH` (containersd) | – (`EPERM` without the badge bit, `EINVAL`, `EBUSY` when netd listens on the port or it is published, `ENOSPC` when 16 are published) |
| 40 | `NET_UNPUBLISH` | `data[0]` outer port, 0 = every port this badge published. Only a badge with `BADGE_PUBLISH` | `data[0]` how many were ended |

A rule is: protocol (1 byte), scope (1), port (2, little endian), name
length (1), name (20, UTF-8). A log entry is: protocol (1), reason (1: 1 no
rule, 2 not from the local network, 3 ping not answered, 4 impossible sender
address), port (2), sender address (4), count (4), uptime of the latest
packet in ms (8), all little endian. `foddi-netfilter` encodes and decodes
both; `libfoddi::net::Net` has a method for each call.

## What netd implements

Ethernet II, ARP (cache and requests), IPv4 (no fragmentation), ICMP echo,
UDP, a DHCP client with renewal, IPv6 (SLAAC, router and neighbour
discovery, MLDv2, ICMPv6 echo, a DHCPv6 client; ADR-0029), DNS A and AAAA
lookups over either family, and TCP over either family: active and passive open
(32 sockets, a backlog of 8 per listener), the MSS option, random initial
sequence numbers, in-order receive, go-back-N retransmission with a 500 ms
timeout doubling up to 8 s, FIN handling in both directions, resets for
segments that match no connection (only on ports the firewall lets through,
see above). Not yet: IPv6 firewall rules (over IPv6 only answers come
in), fragment reassembly, out-of-order segment
queueing, window scaling, TIME-WAIT.

## Manual IPv4 address

`NET_IPV4_SET` replaces DHCP with an address set by hand (Settings >
Network > Connection, Manual). netd saves it in
`FoddiOS/network.conf` (`network-wifi.conf` for Wi-Fi) and uses it from the next start without asking
DHCP:

```
ipv4=manual
address=192.168.1.20/24
gateway=192.168.1.1
dns=192.168.1.1
```

`ipv4=dhcp` (or no file) means DHCP. Choosing Automatic again starts a
new DHCP exchange at once. A manual address has no lease (`NET_STATUS`
reports state 5 and an infinite lease).

## Published ports

`NET_PUBLISH` (V7 step 5b, ADR-0056) makes a TCP port of FoddiOS's own
address reach a port of a machine on the NAT switch, for containers'
`-p outer:inner`. netd rewrites the destination port of each TCP packet
to the published port and sends it to the machine's MAC and leased
address; the machine's answers from that port leave from the published
port. No NAT mapping is made. Packets from outside FoddiOS's own IPv4
subnet are dropped: a published port is for the local network only.
Published ports are not filtered by the firewall rules, which apply to
netd's own sockets. A published port is ended with `NET_UNPUBLISH`; netd
does not keep them across restarts.
