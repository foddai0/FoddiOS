# ADR-0015: Virtual machines (the FoddiOS hypervisor)

- Status: accepted (2026-12-12, start of the virtualization track V1–V6)

## Context
Valerio wants FoddiOS, on a desktop or on a server, to run virtual machines inside it, in the way Hyper-V does on Windows: several guest operating systems at once, each with its own IP address on the network. As everywhere in FoddiOS, nothing is copied: we implement the same concepts (hardware-assisted virtualization, virtual devices, a virtual switch) from public specifications only:

- AMD64 Architecture Programmer's Manual, volume 2, chapter 15 (SVM) and appendices B and C (VMCB layout, exit codes);
- Intel 64 and IA-32 Architectures Software Developer's Manual, volume 3C (VMX, EPT);
- the OASIS Virtual I/O Device (virtio) 1.2 specification for the guests' disks and network cards;
- the IEEE 802.1D bridging model, RFC 2131 (DHCP) and RFC 3022 (NAT) for the network side.

No code from KVM, Xen, bhyve, QEMU, VirtualBox, Hyper-V or any other hypervisor is used.

## Decision

### Split between kernel and user space (like a Hyper-V "root partition")
FoddiOS is a microkernel, so the hypervisor follows the same rule as drivers: only what must run in ring 0 goes into the kernel.

- **Kernel (`kernel/src/hv`)**: detects the hardware, enables it, owns the guest-physical address space (nested page tables), switches the processor between host and guest, and returns every exit it does not handle itself to user space. Host interrupts that arrive while a guest runs end the guest's turn, are handled by the host, and the guest resumes (the scheduler keeps working while guests run).
- **Virtual machine monitor (user space, one process per VM)**: emulates the devices (serial port, interrupt controllers and timer, virtio disk and network card, framebuffer), loads the guest's firmware or kernel, and runs the virtual CPUs. A crash of a monitor ends only its VM, as a crash of Hyper-V's worker process `vmwp.exe` does.

### Kernel interface
New capability types: `Hypervisor` (root right to create VMs, held by init and handed to the VM manager), `Vm` and `Vcpu`. System calls 64–69 (`docs/abi/syscalls.md`): `hv_info`, `vm_create`, `vm_map` (a memory object at a guest-physical address), `vcpu_create`, `vcpu_run`, `vcpu_state` (get/set control registers, segments, descriptor tables). `vcpu_run` exchanges a 32-word run record: guest registers in, exit reason and details out. The exit reasons are generic (port I/O, MMIO, HLT, CPUID, MSR read/write, shutdown, interrupt window...) so that the same monitor works on AMD and Intel. A notification passed to `vcpu_run` makes it return as soon as it is signalled, so a single-threaded monitor can react to its devices (a packet for the guest, a key press) while a guest runs. The run record can inject an interrupt or exception into the guest and ask for an exit when the guest can take an interrupt.

### Hardware backends
- **AMD-V (SVM) first.** It is the backend QEMU can emulate without hardware support (TCG implements SVM with nested paging), so `make test` can check it in CI on every push, where no KVM is available. Requirements: SVM with nested paging (NPT), enabled by the firmware. Every port and MSR access is intercepted (all-ones permission maps); the monitor decides. One ASID for all guests with a TLB flush on each entry for now (correct and simple; per-VM ASIDs come with SMP).
- **Intel VT-x (VMX) with EPT next (V2)**, behind the same interface. QEMU's TCG does not emulate VMX, so it is tested on real hardware or under KVM with nested virtualization (`kvm_intel nested=1`, e.g. a GitHub runner with `/dev/kvm`, or VirtualBox/Hyper-V with nested virtualization turned on).
- Guest memory is made of ordinary memory objects mapped with `vm_map`: the monitor maps the same objects into its own address space to load the guest and to reach virtio queues. Guest RAM is limited to the first 512 GiB of guest-physical space.

### Virtual devices (V3)
virtio over PCI (modern interface) for disks (`virtio-blk`, backed by an image file on a FoddiOS disk through the vfs) and network (`virtio-net`); a 16550 serial port; a linear framebuffer shown in a window of the VM manager; local APIC, I/O APIC and a timer for guests that need them. Firmware: Linux direct boot first (the guest kernel and initrd are loaded by the monitor), then our own minimal firmware for other guests.

### Network: a virtual switch in `netd` (V4)
Hyper-V's three switch types, implemented in `netd`:
- **External**: VM ports are bridged to a physical network card. Each VM has its own MAC address (locally administered, `02:fd:...`), the card is put in promiscuous mode, and frames are switched by MAC (learning table, broadcast flooding). Each VM gets its own IP from the real network's DHCP server, like another computer on the LAN. FoddiOS's own IP stack becomes one more port on that switch.
- **Internal**: VMs and FoddiOS only, no physical card.
- **NAT** (the "Default switch"): a private subnet (192.168.137.0/24 by default) with a DHCP server and port translation in `netd`; VMs reach the network through FoddiOS's own address. Port forwarding rules make services in a VM reachable from outside.
Several IP addresses on one card is therefore real bridging, not aliasing: each VM is a separate Ethernet station. This needs drivers that can receive in promiscuous mode (virtio-net `VIRTIO_NET_F_CTRL_RX`; the Intel cards of the NIC-drivers work set `RCTL.UPE`); Wi-Fi cards cannot bridge (802.11 allows one MAC per station), so on Wi-Fi the switch falls back to NAT, as Hyper-V does.

### VM manager (V5)
An app ("Virtual machines" / "Macchine virtuali", EN/IT through `locale/`) in the style of Hyper-V Manager: list of VMs with state, new VM wizard (name, memory, processors, disk size or image, switch), start/stop/pause, the guest's screen in a window, settings. A `vmmd` server owns the configurations (`/disk/FoddiOS/vms/<name>/vm.cfg`) and starts one monitor per running VM; on a server without a desktop it runs VMs at boot. Claude gets tools to list, start and stop VMs (ADR-0012 rules: stopping asks unless full control is on).

## Milestones (the "V" track, independent of M18–M30)
| # | What | Done when |
|---|------|-----------|
| V1 | Hypervisor core on AMD-V: VM and vCPU objects, nested paging, world switch, exits to user space, guest FPU state, interrupt injection | `vmtest`: a 32-bit and a 64-bit guest run in QEMU (BIOS and UEFI), with port I/O, MMIO, CPUID, host interrupts during the guest, a stop notification and a refused invalid state |
| V2 | Intel VT-x with EPT behind the same interface | the same `vm-check` passes on an Intel machine (KVM nested or real hardware) |
| V3 | User-space monitor `vmm`: serial port, interrupt controllers, timer, virtio-blk, virtio-net, framebuffer, Linux direct boot | a small Linux guest boots to a shell on its serial console in QEMU |
| V4 | Virtual switch in `netd`: external (bridge), internal, NAT with DHCP | two guests and FoddiOS each have their own IP (in QEMU, from slirp's DHCP on the external switch, from netd's on the NAT switch) and ping each other |
| V5 | `vmmd` and the Virtual machines app | a VM is created from the app, started, shown in a window, and keeps its settings after a reboot |
| V6 | Multiprocessor guests (with SMP in the kernel), per-VM ASIDs/VPIDs, memory ballooning, snapshots | a 2-vCPU guest runs |

## Progress
- V1 merged (PR 31).
- First monitor and switch: `userland/vm/vmm` (ELF direct boot, serial port, PCI, legacy virtio-net), netd's external switch (`PORT_*` calls), and the `vmnettest` boot image in which two VMs get their own addresses. Legacy virtio was chosen first because it needs no PCI capability lists or MSI-X; Linux drives it too. The modern interface comes with guest interrupts.
- V3 done: the monitor boots Linux. Choices made on the way:
  - **Linux direct boot** with the 64-bit entry of the x86 boot protocol (2.12+): the monitor loads the bzImage's protected-mode part at its preferred address, the initramfs at the top of RAM, fills the zero page (setup header, command line, E820 map, a VESA framebuffer in `screen_info`) and a GDT with the boot selectors 0x10/0x18. No firmware is needed, which also avoids the real-mode limitation of QEMU 8.2 below.
  - **Interrupts through two emulated 8259 PICs, no local APIC** (CPUID hides it): one vCPU needs nothing more, the PIC is a small device, and Linux supports it fully ("XT-PIC"). An emulated LAPIC and I/O APIC come with multiprocessor guests (V6). The PIT runs from the TSC the guest shares with the host; the monitor arms a kernel timer (`notify_timer`) on the notification `vcpu_run` watches, so a guest that computes is interrupted on time, and sleeps in `notify_wait` while the guest halts. The guest is told the TSC frequency FoddiOS measured (`tsc_early_khz=`).
  - **The guest's CPUID** is the host's, filtered to what needs no help: one core, no APIC, no XSAVE (FXSAVE switches its x87/SSE state), no MTRR, MCA, PCID, x2APIC, MONITOR or SVM; the hypervisor bit and the signature "FoddiOS VMM " at 0x40000000.
  - **MSRs that only hold guest state pass through** (EFER, PAT, STAR/LSTAR/CSTAR/SFMASK, the FS/GS/kernel-GS bases, SYSENTER): the processor keeps them in the VMCB or VMLOAD/VMSAVE switches them, so no exit is needed; every other MSR still exits (reads give 0, writes are ignored, the TSC is read).
  - **Legacy virtio-blk** (128 entries, seg_max, flush) over an image file through the vfs, served synchronously; virtio-net's queues grew to 256 entries for Linux, which waits for room for a whole fragmented packet (19 descriptors) before it sends; both raise level-triggered PCI interrupts (IRQ 10 and 11).
  - Found on the way: after `sti; hlt` the exit reports the interrupt shadow, which ends with the HLT; the monitor must not wait for it, or it never injects the interrupt that wakes the guest.
  - Test guest: Linux 6.8 (Ubuntu's source package) with a small configuration (`tools/linux-guest/kernel.config`) and BusyBox, downloaded and built by `tools/mklinux-guest.sh`, never stored in the repository or in FoddiOS images (docs/THIRD_PARTY.md).
- V4 done: the internal and NAT switches. Choices made on the way:
  - **Three switches, one table of ports**: a port says which switch it joins when it opens (`PORT_OPEN` `data[1]`: 0 external, 1 internal, 2 NAT); frames only reach ports of the same switch. The internal and NAT switches never touch the physical card. Learning is not needed: every port's MAC is known when it opens.
  - **FoddiOS on the internal and NAT segments is a gateway of its own** (`netd/src/nat.rs`) with a fixed MAC (`02:fd:00:00:ff:02` internal, `:ff:01` NAT) and address (192.168.138.1/24 internal, 192.168.137.1/24 NAT, the subnet Windows Internet Connection Sharing uses by default). It answers ARP and pings and runs a DHCP server; a machine always gets host `100 + last MAC byte % 100`, so it keeps its address without a lease table on disk. Only the NAT DHCP answer names a router and DNS server (FoddiOS's own DNS server, reached through the translation).
  - **NAPT from FoddiOS's own address** (RFC 3022): UDP and TCP source ports and ICMP echo identifiers of outgoing packets are replaced by one of 128 outer ports from 40000 (below netd's own ephemeral range from 49152); answers from the same remote address to an outer port go back to the machine; the least recently used flow is reused when all are taken. Inbound packets that match no flow never reach a machine (as a home router), so the firewall is not asked about the translated answers. Port forwarding into a NAT machine comes with the VM manager (V5), which has the settings to name it.
  - Tests: `vmnettest` runs five test guests: two on the external switch (addresses from slirp), two on the NAT switch that ping the gateway, slirp's 10.0.2.2 through the translation and each other, and one on the internal switch that gets its address but reaches neither. `vmlinuxtest` puts the Linux guest on the NAT switch: BusyBox's `udhcpc` gets 192.168.137.101 from netd, `ping`, `wget` (TCP) and `nslookup` (UDP) reach `tools/nat-peer.py` on the host through the translation.

- V5 done: the VM manager and the app.
  - **`vmmd`** (`userland/servers/vmmd`) keeps each machine in its own folder, `FoddiOS/vms/<name>/`, with `vm.cfg` (`guest`, `switch`, `memory`, `autostart`, plain `key=value` lines) and, for Linux, the guest's files beside it. The folder name is the machine's name (letters, digits, spaces, `-`, `_`, at most 32), so the list needs no index file and a folder copied from another computer is a machine. Up to 16 machines, sorted by name.
  - It starts one `vmm` per running machine with the hypervisor, the vfs, a netd badge of its own and a memory object with the folder's path; the monitor takes the memory size in its mode argument. Running machines get the first free number from 32 (`vm32`, MAC `02:fd:00:00:00:20`), so they never meet the boot tests' machines. It watches the monitors' exits and starts the machines marked "start with FoddiOS" when it starts, which is what a server without a desktop needs.
  - The protocol (`libfoddi::vmsvc`): count, info, create, set and rename (refused while the machine runs), start, stop, shut down, key. Stop ends the monitor at once, like pulling the power cord, so the app asks for confirmation when the guest is Linux. Shut down presses the ACPI power button of the monitor's fixed hardware (`vmm/src/acpi.rs`): the guest decides what to do with it, normally an orderly power-off, which ends the monitor. A guest that resets the machine (ACPI reset register or keyboard controller) gets a new monitor, unless it ran for less than 3 s.
  - Keys go from the screen window to the monitor as key positions, not characters, so the guest applies its own keyboard layout, as with a keyboard plugged into it. `vmmd` passes them through a page shared with the monitor (a ring of 256 keys) and a notification.
  - **The Virtual machines app** (`userland/apps/vms`, EN/IT): the list with each machine's state, and the selected machine's guest, network switch, memory and "start with FoddiOS", changed in place, with Start and Stop. A new machine gets a free name ("Machine 1") and the defaults (test guest, NAT, 64 MiB). It is the first row of the Start menu, which grows upwards, so the other rows keep their places.
  - **The guest's screen in a window.** Each start gets a new 2 MiB memory object from `vmmd` (capability 4 of the monitor), mapped as the guest's 800x600, 32-bit framebuffer at 0xe000_0000, above any RAM (machines get at most 3 GiB). `VM_SCREEN` hands the app a read-only copy of it; "Show screen" opens a second window that copies it ten times a second. The screen stays after the machine ends, with its last picture. The test guest now gets the address in `rdx` (and a second page directory for that GiB) and prints every serial line on it too, under an orange title band, with 5x7 letters of our own.
  - Tests: `vmmdtest` boots twice on one disk (a machine created through vmmd runs, survives the restart, starts by itself, takes new settings). Its second boot also drives the app: a new machine, moved to the internal switch, given 128 MiB and set to start with FoddiOS (its `vm.cfg` is checked), then the screen of the running machine, whose colours are checked in a screenshot. The app's test moved out of the desktop test because every new window shifts where the next ones open.
  - Next: the keyboard on the screen window (a PS/2 or virtio input device in the monitor), renaming machines, and a confirmation before Stop for Linux guests with a clean ACPI shutdown.

## Consequences
- The kernel grows by one module (`hv`), about 600 lines for SVM; device emulation never runs in ring 0.
- **QEMU limitation found in V1:** QEMU before 9.2 does not apply nested paging to guests that run without paging (real mode, or protected mode with CR0.PG=0) under TCG — fixed upstream as "target/i386: Walk NPT in guest real mode" (QEMU 9.2 and the stable branches). The CI's Ubuntu 24.04 ships QEMU 8.2, so the boot test only uses guests with paging on. Real hardware is not affected. Guests that start in real mode (BIOS firmware) are tested once CI has a newer QEMU or KVM.
- QEMU stores VMEXIT_INVALID (-1) in the low 32 bits only; the kernel accepts both forms.
- QEMU's TCG does not offer next-RIP saving or decode assists: the monitor computes instruction lengths and decodes MMIO instructions from guest memory itself. On hardware with these features the run record carries them.
