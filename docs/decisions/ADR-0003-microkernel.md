# ADR-0003: Microkernel architecture

- Status: accepted (2026-12-10, Valerio)

## Context
We must choose how much code runs in kernel mode.

## Decision
A microkernel. The kernel provides only address spaces, threads, scheduling, IPC, capabilities and interrupt forwarding. Drivers, filesystems, networking and the GUI run as isolated userspace servers, supervised and restartable by `init`.

## Alternatives
- Monolithic modular kernel: faster path to a working system, but a driver bug crashes everything.
- Hybrid: a middle ground that tends to keep the complexity of both.

## Consequences
IPC performance and design become critical and come early in the roadmap (M6), before drivers and the filesystem. More upfront work; better isolation, robustness and security.
