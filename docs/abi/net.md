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
| 2 | `NIC_INFO` | – | `data[0]` MAC address (low 48 bits, first byte lowest) |
| 3 | `NIC_SEND` | `data[0]` frame length, frame in the buffer | – |
| 4 | `NIC_RECV` | – | `data[0]` length of the frame copied into the buffer, 0 if none |

The driver signals bit 0 of the `netd` events notification whenever frames
arrive, so `netd` never polls.

## NET (program ← netd)

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 1 | `NET_ATTACH` | `cap` = buffer | – |
| 2 | `NET_INFO` | – | `data[0..4]` address, netmask, gateway, DNS server (0 until DHCP finishes) |
| 3 | `NET_RESOLVE` | name in the buffer, `data[0]` length, `data[1]` DNS server (0 = from DHCP), `data[2]` port (0 = 53) | `data[0]` IPv4 address |
| 4 | `NET_PING` | `data[0]` IPv4 address | `data[0]` round trip in ms |
| 5 | `TCP_CONNECT` | `data[0]` address, `data[1]` port | `data[0]` socket id |
| 6 | `TCP_SEND` | `data[0]` socket, `data[1]` length, bytes in the buffer | `data[0]` bytes accepted |
| 7 | `TCP_RECV` | `data[0]` socket, `data[1]` maximum length, `data[2]` flags (`NOWAIT` = 1: answer `EAGAIN` instead of waiting) | `data[0]` bytes in the buffer, 0 when the peer closed |
| 8 | `TCP_CLOSE` | `data[0]` socket (a connection or a listener) | – |
| 9 | `TCP_LISTEN` | `data[0]` port | `data[0]` listener socket id (`EEXIST` if the port is taken) |
| 10 | `TCP_ACCEPT` | `data[0]` listener, `data[1]` flags (`NOWAIT`) | `data[0]` new socket id, `data[1]` peer address, `data[2]` peer port |
| 11 | `NET_WAIT` | `data[0]` sockets to report when writable (bit n = socket n), `data[1]` timeout in ms (0 = just look) | `data[0]` sockets that are readable (data, end of stream, reset) or, for listeners, have a connection to accept; `data[1]` the requested sockets with room in their send buffer |

Servers are single-threaded: they listen, then loop on `NET_WAIT`, accept
and read with `NOWAIT`, and write what fits (`TCP_SEND` returns the number
of bytes it queued). A client has at most one `NET_WAIT` pending; a new one
answers the old one with nothing ready. Connections accepted from a
listener belong to the listener's client and keep their socket id after
the peer goes away, until the client closes them, so the client always
learns that a connection ended (`TCP_RECV` returns 0 or `EPIPE`).

Virtual switch calls (labels 16-18):

| Label | Name | Request | Reply |
|-------|------|---------|-------|
| 16 | `PORT_OPEN` | `data[0]` MAC address (as `NIC_INFO`), `cap` = notification (send right) | – |
| 17 | `PORT_SEND` | `data[0]` frame length, frame in the buffer | – |
| 18 | `PORT_RECV` | – | `data[0]` length of the frame copied into the buffer, 0 if none |

`PORT_*` are the virtual switch (ADR-0015): a virtual machine monitor
opens one port per client badge for its guest's network card. netd switches
frames between the ports, its own stack and the physical card by
destination MAC; it signals bit 0 of the port's notification when frames
wait. A port may only send frames with its own source address, and a MAC
address may only be used by one port.

IPv4 addresses are `u32` in host byte order (`10.0.2.15` = `0x0a00020f`).

Errors: `ENETDOWN` (-100, no DHCP lease yet), `ETIMEDOUT` (-110),
`ECONNREFUSED` (-111), `EHOSTUNREACH` (-113, ARP failed), `ENOENT` (-2, name
not found), `EINVAL`, `ENOMEM` (no free socket).

## Firewall (program ← netd)

Design in ADR-0021. Reading is open to every client; changes need a netd
capability whose badge has the administrator bit (`BADGE_ADMIN`, bit 63), otherwise
the reply is `EPERM`. These calls work before DHCP has finished.

| Label | Name | Request | Reply |
|---|---|---|---|
| 32 | `FW_STATUS` | – | `data[0]` packets dropped, `data[1]` new inbound packets accepted, `data[2]` ping policy (0 nobody, 1 local network, 2 anyone), `data[3]` number of rules |
| 33 | `FW_RULES` | – | `data[0]` number of rules; the buffer holds them, 25 bytes each |
| 34 | `FW_LOG` | – | `data[0]` number of entries, `data[1]` netd's uptime in ms; the buffer holds them, most recent first, 20 bytes each |
| 35 | `FW_ALLOW` | `data[0]` protocol (6 TCP, 17 UDP), `data[1]` port, `data[2]` scope (1 local network, 2 anyone), `data[3]` length of the rule's name in the buffer | – (replaces the rule for the same protocol and port) |
| 36 | `FW_REMOVE` | `data[0]` protocol, `data[1]` port | – (`ENOENT` when there is no such rule) |
| 37 | `FW_SET_PING` | `data[0]` policy | – |

A rule is: protocol (1 byte), scope (1), port (2, little endian), name
length (1), name (20, UTF-8). A log entry is: protocol (1), reason (1: 1 no
rule, 2 not from the local network, 3 ping not answered, 4 impossible sender
address), port (2), sender address (4), count (4), uptime of the latest
packet in ms (8), all little endian. `foddi-netfilter` encodes and decodes
both; `libfoddi::net::Net` has a method for each call.

## What netd implements

Ethernet II, ARP (cache and requests), IPv4 (no fragmentation), ICMP echo,
UDP, a DHCP client, DNS A-record lookups, and TCP: active and passive open
(32 sockets, a backlog of 8 per listener), the MSS option, random initial
sequence numbers, in-order receive, go-back-N retransmission with a 500 ms
timeout doubling up to 8 s, FIN handling in both directions, resets for
segments that match no connection (only on ports the firewall lets through,
see above). Not yet: IPv6, out-of-order segment
queueing, window scaling, TIME-WAIT.
