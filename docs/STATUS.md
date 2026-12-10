# Status

_Last updated: 2026-12-10 (M14)_

## Done
- **M0 — Foundations**: docs, build system, Limine 12.11.3 built from source, hybrid BIOS/UEFI ISO, CI.
- **M1 — Boot and "Hello"**: kernel split into modules (`arch`, `boot`, `serial`, `console`, `log`, `panic`, `selftest`, `sync`); Limine requests for framebuffer, command line and bootloader info; framebuffer text console with an 8x16 font covering ASCII + Latin-1 (Italian accents); readable panic screen; in-kernel self tests.

- **M2 — CPU and interrupts**: GDT with kernel/user segments in `syscall`/`sysret` order, TSS with a dedicated double-fault stack (IST1), IDT with 256 entry stubs (`arch/x86_64/isr.rs`), exception dispatch with register dump, page-fault decoding (CR2), legacy PIC remapped to 32–47 and masked.
  - Note: Limine (base revision 6) masks the Local APIC LINT0 line, so legacy PIC/PIT interrupts never reach the CPU. The system timer moved to M3 (Local APIC timer, after paging lets us map the APIC registers).

- **M3 — Memory and timer**: bitmap frame allocator over the Limine memory map (`mm/frame.rs`); 4-level page-table editing through the direct map with map/unmap/translate and an MMIO window (`mm/paging.rs`); all kernel-half PML4 entries pre-allocated so future address spaces can share the kernel half; first-fit, address-ordered, coalescing kernel heap that grows on demand (`mm/heap.rs`, `alloc` crate enabled); Local APIC mapped and enabled, timer calibrated with PIT channel 2 and running at 100 Hz (`arch/x86_64/apic.rs`).

- **M4 — Threads and scheduler**: kernel threads with 64 KiB stacks and guard pages (`mm/stack.rs`); context switch in assembly (`arch/x86_64/context.rs`); preemptive scheduler with 4 priority levels, round-robin within a level, 20 ms time slice driven by the APIC timer, sleep/yield/join/exit, dedicated idle thread, stack reaping (`sched/mod.rs`). Page faults run on their own IST stack so kernel stack overflows are reported clearly.

- **M5 — Userspace and syscalls**: per-process address spaces sharing the kernel half (`mm/paging.rs`: `new_root`, `map_in`, `translate_in`, `free_root`); `syscall`/`sysret` entry path and ring-3 entry (`arch/x86_64/syscall.rs`); TSS.RSP0 and the syscall stack switched with each thread; static ELF loader (`proc/elf.rs`); processes freed when their last thread exits (`proc/mod.rs`); ustar initrd loaded as a Limine module (`initrd.rs`); provisional system calls (`syscall.rs`, documented in `docs/abi/syscalls.md`); user exceptions kill only the offending process. Userspace: `libc/libfoddi` (entry point, syscall wrappers, println) and `userland/` (`init`, plus test programs `fault`, `peek-kernel`, `bad-syscall`). The kernel and userland are separate Cargo workspaces because they need different code models.

- **M6 — IPC and capabilities**: per-process capability tables with rights (`cap.rs`); synchronous endpoints with call/recv/reply, capability transfer and peer-death handling, notifications (`ipc/mod.rs`); shareable memory objects (`mm/memobj.rs`); 11 new system calls; all spin locks now disable interrupts while held. See ADR-0005. QEMU/TCG baseline: ~48k IPC round trips per second.

- **M7 — First userspace drivers**: ACPI MADT reader (`acpi.rs`); I/O APIC driver routing GSIs to vectors 64–127 (`arch/x86_64/ioapic.rs`); interrupt forwarding to notifications with mask-until-ack (`irq.rs`); new capability types for IRQ lines and I/O port ranges, and memory objects wrapping device memory; process start arguments. Userspace: `drivers/kbd` (PS/2, scancode set 1, US layout) and `servers/console` (draws on the framebuffer, line editing). The kernel hands the screen over to the console server after boot and then logs to serial only; the panic screen still works. Font moved to the shared crate `libc/font`.

- **M8 — Supervision**: process capabilities with exit codes and exit watching (`proc_spawn`, `proc_watch`, `proc_status`, `proc_pid`); port I/O of 1, 2 and 4 bytes. The kernel no longer starts drivers: it starts `init` with the root capabilities (framebuffer, keyboard ports and IRQ, PCI configuration ports). `init` is now a supervisor: it starts `console`, `kbd` and `devmgr`, hands each only the capabilities it needs, and restarts a service that exits or crashes (up to 5 times). New `servers/devmgr` enumerates PCI devices. Tested by crashing the keyboard driver on purpose: it is restarted and typing works again.

- **M9 — Filesystem**: endpoint badges (`cap_mint`, badge delivered by `ipc_recv`), physically contiguous memory and physical addresses for DMA (`mem_create` flag, `mem_phys`), narrowed I/O port capabilities (`ports_narrow`); `mem_map` returns the object size. `devmgr` now starts `drivers/virtio-blk` (legacy virtio over I/O ports, polled) for each virtio disk. New servers: `initfs` (the initrd as `/boot`), `fat` (FAT32, read-only, 8.3 and long names, whole disk or first MBR partition) and `vfs` (mount table that hands out badged capabilities). Protocols in `docs/abi/fs.md`, design in ADR-0006. `fs-check` lists `/boot`, lists `/disk`, reads text files and checks a 200 KB file byte by byte. The test disk is built by `tools/mkdisk.sh` (mtools).

- **M10 — Networking**: MSI/MSI-X support (vectors 128–191, `msi_alloc`, `msi_info`), uncached device-memory objects (`mem_device`), one-shot kernel timers (`notify_timer`) and notifications bound to endpoints (`notify_bind`). `devmgr` enables MSI-X and starts `drivers/virtio-net` (interrupt driven). New `servers/netd`: Ethernet, ARP, IPv4, ICMP echo, UDP, DHCP client, DNS, TCP client. Protocols in `docs/abi/net.md`, design in ADR-0007. `net-check` waits for DHCP, pings the gateway, resolves a name and fetches a web page over TCP. Roadmap reordered at Valerio's request: internet first, then graphics, setup and desktop.

- **M11 — Graphics foundation**: new `servers/display` owns the framebuffer, shows a program's shared surface (dirty rectangles), draws the mouse pointer and routes input through an event ring (`docs/abi/display.md`). `drivers/ps2` replaces `kbd` and drives keyboard and mouse (IRQ 12, now given to init). New `libc/gfx`: anti-aliased rounded shapes, Geist text (FFNT fonts rasterized at build time), word wrap, and Maestrale widgets (pill buttons, chips, text fields, panels). New `libc/locale` with the `locale/en.txt` and `locale/it.txt` catalogs. New `apps/setup`: welcome screen with language choice, name field and Continue, then a greeting. The text console server is retired. Design in ADR-0008.

- **M12 — Desktop**: real-time clock (`time_now`, local time for Central Europe in `foddi-locale`); the display server composes surfaces in layers (background, windows, top) with server-side window decorations (title bar, close button, shadow), focus, stacking and dragging, a window list and per-app client capabilities. `apps/shell` replaces `apps/setup`: welcome screen, then wallpaper, taskbar (start menu, open windows, clock) and app processes. Apps `welcome` and `about`. Desktop-style widgets in the Maestrale palette.

- **M13 — Multiple screens and Settings** (branch `m13-displays`): floating translucent taskbar (alpha surfaces); `drivers/virtio-gpu` (modern virtio PCI, 2D) started by `devmgr`; the display server drives up to 5 outputs in one desktop coordinate space, moves the pointer across touching edges (optionally eased), and lets the shell and system clients arrange screens and pick the main one (ADR-0009, `docs/abi/display.md`); the shell gives each screen a wallpaper and keeps the taskbar on the main one. New `apps/settings` in the style of desktop settings: user card, sidebar, System page, **Displays** page (drag screens to arrange them with snapping, main screen switch, eased pointer switch), About page; other sections are placeholders. The PS/2 driver now acknowledges interrupts before reading and merges motion (a busy display server could freeze the mouse).

- **Theme** (branch `m13-theme`, after M13): new look chosen by Valerio from a reference picture: dark graphite surfaces with an orange accent (`ui::color` tokens), warm wallpaper with smooth orange glows, menu bar at the top (F app menu, app in front, date and time), floating Dock at the bottom (app icons, running dots, name on hover), windows with a centred title and a round red close button. Fully transparent pixels of alpha surfaces now let clicks through; drop shadows also darken the strip their offset uncovers.

- **M14 — Files** (branch `m14-files`): the `fat` server writes (create, write, truncate, rename/move, remove; long names with 8.3 aliases; growing folders; timestamps), write-through to the disk (ADR-0010, `docs/abi/fs.md`). New app `apps/files` in the style of desktop explorers: back/forward/up and a breadcrumb, commands (new folder, new text file, rename, delete with confirmation and recursive removal), navigation pane (disk, its top folders, the read-only system image), details list (name, date modified, type, size), status bar; names edited in place (F2); text viewer window with wheel scrolling. PS/2 wheel mice and the `Scroll` event, F2 and Page Up/Down keys, event timestamps for double clicks. Apps that use files get the vfs capability from the shell.

`make test` boots the images below in both BIOS and UEFI:
- `build/foddios.iso` — normal boot with `build/disk.img` attached must reach "boot complete" and pass the `fs-check` filesystem checks. Through the QEMU monitor (`QEMU_KEYS`, `tools/qemu-keys.py`, script `DESKTOP_SCRIPT` in the Makefile) the test clicks "Italiano", types a name, opens About from the Dock, drags it by the title bar, closes it with its red dot and hides the welcome window from the Dock, taking screenshots that `tools/check-screen.py` checks; PNG copies are left in `build/screen-*.png`. Then (`FILES_SCRIPT`) it opens Files, makes a folder named "Progetti", enters it with a double click, makes "nota.txt", goes back, opens Vision.txt in the viewer and scrolls it with the wheel, and deletes a new folder through the confirmation dialog. The disk is a writable copy (`build/disk-<fw>.img`): `fs-check` also writes, reads back, renames and removes files on it, and the host then checks it with `fsck.fat` and `mdir`. A second boot on the same copy (`PERSIST_SCRIPT`) must find "Progetti" again;
- `build/test/selftest.iso` (cmdline `selftest`) — runs `kernel/src/selftest.rs`, must print "ALL TESTS PASSED";
- `build/test/panictest.iso` (cmdline `panictest`) — must show the panic screen;
- `build/test/divtest.iso` (cmdline `divtest`) — a division by zero must produce a "Divide error" panic with a register dump;
- `build/test/pftest.iso` (cmdline `pftest`) — reading an unmapped address must produce a decoded page-fault panic;
- `build/test/stacktest.iso` (cmdline `stacktest`) — unbounded recursion in a thread must be reported as a kernel stack overflow;
- `build/test/usertest.iso` (cmdline `usertest`) — user programs that read address 0, read kernel memory and pass bad syscall arguments must be stopped while the kernel keeps running.

- `build/foddios.iso` again, BIOS only, with a three-screen virtio GPU (`QEMU_GPU=3`; screens 2 and 3 are turned on through VNC by `tools/vnc-screen.py`): script `SCREENS_SCRIPT` opens Settings > Displays, drags screen 3 below screen 1, moves the pointer down onto screen 3 and makes screen 2 the main one; screenshots of single screens (`dump@N:`) check the pointer and the taskbar.
- `build/test/nettest.iso` (cmdline `nettest`) — `net-check` resolves `foddios.test` through `tools/nethelper.py` (DNS on the host, port 5353) and fetches a page from its HTTP server over TCP. The normal boot also requires a DHCP lease and a ping reply from the gateway; it then tries `example.com` on the real internet (informative, it depends on the host).
- `build/test/crashtest.iso` (cmdline `crashtest`) — the first PS/2 driver crashes on purpose; `init` must restart it and keys typed afterwards must reach the setup screen.
- `build/test/ipctest.iso` (cmdline `ipctest`) — a client and a server connected by one endpoint do 1,000,000 round trips, share memory, pass a notification, and check that rights and handles are enforced.

`make lint` runs rustfmt and clippy on both workspaces.

## Next
- **M15 — Setup and installation** (branch `m15-setup`): full-screen steps in the style of an appliance installer ("Try FoddiOS" or "Install on disk"), GPT and a boot partition, the user account saved to the disk with the user's folders (Desktop, Documents) and settings (language, screen arrangement). The desktop folder and saved settings planned for M14 moved here, since they belong to the user account.
- Then M16 TLS and HTTP.

## Open problems / notes
- virtio-blk still polls; it can move to MSI-X like virtio-net.
- No AHCI driver yet: VirtualBox disks (AHCI by default) are not visible.
- `fat` has no cache: every write goes straight to the disk (slow for big files, safe on power loss). No locks between clients writing the same file.
- Boot tests of the "timeout" kind now stop as soon as the key script is done and every expected line is in the log.
- `fs-check` and `net-check` run at every boot as demos; the terminal (M17) replaces them.
- Keyboard layout is US only; the Italian layout comes with the setup (M15).
- No `mem_unmap`: the display server cannot release a surface mapping.
- Taskbar titles are clipped without an ellipsis; window close/minimize only (no maximize or resize yet).
- The time zone is fixed to Central Europe; a setting comes with the setup (M15).
- Bootloader-reclaimable memory is not reclaimed yet (the kernel still runs on Limine's page tables).
- The heap can lose up to 8 bytes per allocation when a tail is too small to track; fine for now, revisit with a slab allocator.
- Screen arrangement and pointer options are lost at reboot; M15 saves them with the user account.
- QEMU shows extra virtio-gpu screens only when its UI opens them (GTK: View menu); VirtualBox multi-monitor (VMSVGA) is not supported yet.
- Rearranging screens whose sizes differ recreates the shell's surfaces; with no `mem_unmap` each rearrangement leaks their memory.
- virtio-gpu polls for command completion; no hardware cursor yet.
- Git tags cannot be pushed from the agent session; milestones are tracked here instead.
- The Docker image has not been built in a real Docker environment yet.
