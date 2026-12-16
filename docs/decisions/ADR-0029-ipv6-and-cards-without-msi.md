# ADR-0029: IPv6, dual-stack sockets and network cards without MSI

Status: accepted (2026-12-16)

## Context
Valerio's VirtualBox test showed `devmgr: cannot set up MSI-X for
virtio-net`: VirtualBox's default PIIX3 chipset has no MSI at all, so the
virtio card (and an Intel card set up the same way) never came up. The
network stack was also IPv4 only: no IPv6, a DHCP lease that was never
renewed, DNS that asked for A records only. Many networks today hand out
IPv6 alongside IPv4, and some only IPv6 to the outside.

## Decision
- **Interrupts.** `devmgr` tries MSI-X, then MSI, then the card's legacy
  INTx line. The new `irq_line` system call (51) turns a PCI Interrupt
  Line value into an I/O APIC route, level triggered, after refusing the
  ISA lines the system uses and lines already handed out. A driver wraps
  its interrupt in `libfoddi::device::DeviceIrq`: it polls every 10 ms
  until an interrupt proves the line works, every 250 ms after, and a line
  that fires 500 times without the device asking for it is left masked
  (the driver then polls). Polarity is taken as active high: QEMU and
  VirtualBox ignore it, and the ACPI `_PRT` is not read yet.
- **IPv6** in netd (`ipv6.rs`, `dhcp6.rs`): EUI-64 link-local address
  with duplicate address detection, router solicitation and router
  advertisements (default router, on-link prefixes, MTU, RDNSS), SLAAC on
  /64 prefixes with the two-hour rule for lifetimes, neighbour discovery
  with a 16-entry cache, MLDv2 reports for the solicited-node groups,
  ICMPv6 echo, and a DHCPv6 client: stateless (information request, for
  DNS) when the router sets O, stateful (an address) when it sets M.
  Extension headers before the transport are skipped; fragments are not
  reassembled.
- **One address type.** Inside netd and in the NET protocol an address is
  16 bytes; IPv4 is carried as IPv4-mapped (`::ffff:a.b.c.d`). TCP, the
  DNS client and ping work the same for both families.
- **Firewall.** `foddi-netfilter` stays IPv4 only for now. Over IPv6
  netd lets in only answers: TCP segments for connections FoddiOS opened,
  UDP to ports it is waiting on (DNS, DHCPv6), and echo requests when the
  ping policy is "anyone" (a link-local sender counts as local). Servers
  are reachable over IPv4 only until the rule engine learns IPv6.
- **DNS.** A and AAAA are asked in parallel from up to six servers (DHCPv4,
  RDNSS, DHCPv6), rotating on timeout, with random ids and ports, and an
  answer is accepted only from the server and port asked. `NET_RESOLVE_ALL`
  returns every address. When the machine has a global IPv6 address and a
  router, IPv6 addresses come first.
- **Connecting.** `Net::connect_host` resolves and tries each address in
  turn with a 4-second limit per attempt except the last (a simple form of
  Happy Eyeballs, RFC 8305, without parallel attempts), so a broken IPv6
  path costs seconds, not the full 30-second connect timeout.
- **DHCPv4** renews at T1 and rebinds at T2, restarts on NAK or expiry,
  backs off from 2 to 32 seconds, and sends a client identifier, a host
  name and a maximum message size.

## Consequences
- The browser, Claude and every program on `Net` work on IPv4-only,
  IPv6-only and dual-stack networks. The build machine may have no IPv6,
  so `make test` checks IPv6 against `tools/net6peer.py`, a small IPv6
  router, DNS and web server on a QEMU socket network.
- Settings > Network & internet > Connection shows both families.
- Still missing: IPv6 rules in the firewall, privacy addresses (RFC 8981),
  fragment reassembly, the `_PRT` for INTx routing on real hardware where
  the Interrupt Line value is wrong.
