# ADR-0005: IPC and capability model

- Status: accepted (2026-12-10, M6)

## Context
In a microkernel almost every service (drivers, filesystems, network, GUI) is a userspace server, so IPC is on the hot path and the access-control model is the security model of the whole system.

## Decision
- **Capabilities** are the only way to name kernel objects. Each process has a capability table; user code uses small integer handles. A capability carries rights: `READ`, `WRITE`, `SEND`, `RECV`, `GRANT`. Copies (`cap_dup`) can only reduce rights; a capability can be sent in a message only if it carries `GRANT`.
- **Endpoints** provide synchronous call/reply with short messages: a label, six 64-bit words and at most one capability, copied by the kernel. `recv` returns a one-shot reply token; only the thread that received the call can use it. If a server exits, its pending callers get `EPIPE`.
- **Notifications** are a 64-bit word of event bits (`signal` ORs, `wait` blocks and clears). They will carry hardware interrupts to drivers (M7).
- **Memory objects** are sets of frames that can be mapped into several address spaces; that is how bulk data moves (framebuffers, disk and network buffers). Shared pages carry a software PTE bit so tearing down an address space never frees frames that belong to an object.
- Initial capabilities are passed to a process at creation (handles 0, 1, …). From M8, `init` receives the root capabilities and hands them out to servers.

## Alternatives
- Asynchronous mailboxes only: simpler to reason about for servers, but needs buffering in the kernel and makes request/response slower.
- Global names (paths or IDs) checked against ACLs: easier to debug, but ambient authority makes least privilege much harder.

## Consequences
- Every kernel lock is now interrupt-safe (it disables interrupts while held), so a thread is never preempted while holding one. This removes a class of single-CPU deadlocks (for example a preempted thread holding the heap lock).
- Performance baseline in QEMU/TCG: about 48,000 round trips per second. To be optimised later (direct thread switch on call/reply, register-only fast path).
