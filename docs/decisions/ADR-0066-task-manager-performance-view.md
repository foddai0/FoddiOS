# ADR-0066: The Task Manager's Performance view

- Status: accepted (2026-12-18; asked by Valerio: "usage charts, CPU, GPU, computer data, temperatures, every data we get")

## Context
The Task Manager showed one processor meter, one memory meter and the process list. Valerio asked for live usage charts of the processor, graphics, disks and network and for every hardware fact the system can read: processor model and speed, temperatures, fans. The data did not exist: the kernel only counted idle time, no driver counted its reads and writes, netd counted no traffic and the display server nothing it drew.

## Decision
- **One record from the kernel, open to every program.** `sys_perf` (system call 60) returns thread switches, hardware interrupts and system calls since boot, per-processor idle and kernel-thread time (16 processors at most; one until SMP), APERF/MPERF for the effective frequency, the base and highest frequency of CPUID leaf 16H, and the processor temperature: Intel's digital thermal sensors (`IA32_THERM_STATUS`, `IA32_PACKAGE_THERM_STATUS`, throttling point from `MSR_TEMPERATURE_TARGET` from Nehalem on) or AMD's `Tctl` (SMN 0x59800 on families 17h and later, D18F3xA4 for 10h to 16h). Each register is read only when CPUID says it exists, and never under a hypervisor, since a missing MSR raises #GP in the kernel. The PCI address register that devmgr also uses is saved and restored around the AMD reads, with interrupts off. It needs no capability: considered low risk at one-second sampling and whole degrees, but counters like APERF/MPERF belong to a known class of frequency side channels, so gating or coarsening them for unprivileged callers is a backlog item (SEC).
- **Counters where the work happens.** Block drivers (virtio-blk, AHCI, NVMe, MegaRAID, USB storage) count requests, bytes and busy time per disk and answer `BLK_STATS`; devmgr's multiplexer forwards it; storaged answers `STG_IO` for each disk. A new storaged badge, `MONITOR_BADGE`, may only look. netd counts bytes and frames on the card (`NET_COUNTERS`); the display server counts compositions, pixels and the time spent composing (`DISPLAY_STATS`). Busy time is measured with the time-stamp counter in user mode.
- **The shell gives the Task Manager what it needs and nothing more.** System control (as before), a netd badge of its own and storaged's look-only badge; start-argument bits 16 and 17 say which were given, so the app works without them.
- **Charts in `foddi-gfx`.** `chart::History` keeps 61 samples; `chart::draw` fills the area under a line with a fading alpha, draws an anti-aliased line and grid lines that travel with the data, and takes a `phase` so the chart slides left smoothly between two samples. `chart::series(i)` gives six series colours until the design system (ADR-0060 "Aurora") provides `color::series` with the same name.
- **The view.** Two tabs, Processes and Performance (Tab switches). Performance has a sidebar with a small live chart per device (processor, memory, each disk up to three, network, graphics, sensors) and a detail panel with a large chart and up to nine facts. Several cores get one small chart each. Samples are taken every second; between them only the chart rectangles are redrawn and presented, 15 times a second, so the animation costs little. Graphics shows the software compositor's load (the true "GPU" of a framebuffer desktop) and says so; graphics card data, fan speeds and board sensors (ACPI thermal zones need an AML interpreter, servers' IPMI needs a KCS driver and the SDR repository) are shown as "Coming next", never invented.

## Alternatives
- *healthd as the only source*: it samples every 2 s for its own rules and knows only processor, memory and disk space; a second consumer with a 1 s rate and many more numbers would have made it a statistics server. The Task Manager reads the sources directly; healthd can use the same calls later.
- *Counting disk traffic in `fat`*: per volume, not per disk, and it misses storaged, the mirror server and the installer.
- *A kernel driver for ACPI thermal zones now*: needs a full AML interpreter; it is its own milestone.

## Consequences
- Every block driver must answer `BLK_STATS`; a new driver that does not shows "Not reported" for its transfer counters.
- In virtual machines (QEMU's default CPU, VirtualBox) speed and temperatures show "Not reported"; on Valerio's PC and on the Dell R710 (Westmere: DTS and package sensor) they show real numbers.
- System call 60, netd label 22, storaged label 40, display label 29 and BLK label 9 are taken.
