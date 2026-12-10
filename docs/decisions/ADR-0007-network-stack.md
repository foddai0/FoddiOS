# ADR-0007: Network stack, MSI-X, bound notifications and timers

- Status: accepted (2026-12-10, M10)

## Context
Internet access is a core requirement. M10 needs a network card driver, a
TCP/IP stack and a way for one server to wait on clients, device interrupts
and timeouts at the same time. PCI interrupts were not routed yet (M9 polled
the disk) because legacy INTx routing needs ACPI `_PRT`, which means an AML
interpreter.

## Decision
- **MSI/MSI-X for PCI devices.** The kernel reserves vectors 128–191 for
  message-signalled interrupts. `init` holds an `IrqControl` capability and
  passes it to `devmgr`, which allocates a vector (`msi_alloc`), reads its
  destination (`msi_info`) and writes it into the device's MSI-X table. The
  table is reached through an uncached device-memory object (`mem_device`,
  backed by a `DeviceMemory` root capability that refuses RAM ranges). No AML
  needed.
- **Bound notifications.** `notify_bind` attaches a notification to an
  endpoint: `ipc_recv` returns a message with label `u64::MAX` when bits are
  pending. A server has one receive loop for requests, interrupts and timers.
- **One-shot kernel timers** (`notify_timer`) signal a notification after a
  delay. Servers keep their own timeouts and arm one periodic tick.
- **One network server.** `netd` owns the whole stack (ARP, IPv4, ICMP, UDP,
  DHCP, DNS, TCP) and talks to the card through the small NIC protocol, so
  other cards (e1000, real hardware) only need a new driver. Programs use the
  NET protocol (`docs/abi/net.md`) with deferred replies for blocking calls.
- **virtio-net first** (legacy interface, like virtio-blk): QEMU's default
  fast NIC, simple rings. VirtualBox also offers a virtio-net adapter.

## Alternatives
- A socket layer in each program (library TCP/IP): no shared ARP cache or
  DHCP lease, and every program would need device access. Rejected.
- Legacy INTx with an AML interpreter: large and complex; MSI-X covers every
  virtio and modern PCI device.
- Polling the card: wastes CPU and adds latency.

## Consequences
- `devmgr` now holds broad device powers (IRQ control, device memory). It is
  small and trusted, like `init`.
- TCP is a minimal client implementation; servers (listen) and performance
  features come when needed. TLS is M15.
- Each MSI vector targets the boot CPU; SMP will need to spread them.
