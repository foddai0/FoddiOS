# FoddiOS — Roadmap

> Status: **approved** by Valerio on 2026-12-10; reordered the same day at his request: internet first, then graphics, the desktop, multiple screens, files and the installer. Reordered again after M14 (ADR-0011): Claude integration first, then the installer. After M17 Valerio asked for Windows programs (ADR-0013), with the official Claude Desktop for Windows running unmodified as the end goal: the Windows stages come next, as M18–M24, and the later milestones move after them. Later that day Valerio asked for updates without downloading a new ISO each time: installation on a disk and over-the-air updates come right after M18 as M19, and the following milestones move by one. Every milestone ends with an ISO that boots in QEMU, a git tag and a verifiable "done" criterion. Durations are rough effort estimates, not deadlines.

## AI-native track (A1–A12): the main line from 2026-12-17

Valerio's goal (ADR-0031): a system with Claude in everything, "like Jarvis", on top of the familiar basics of today's systems. It keeps itself healthy and secure with Claude, knows the user's home network, remembers what the user worked on and, later, listens to their voice. Order of importance as he gave it. Every step keeps Claude inside the agent's permission model (ADR-0012): read freely, changes logged, destructive or security-relevant actions only after a confirmation or a rule the user set. Only the official API with the user's Console key (ADR-0011).

| # | Milestone | What we build | Done when | Estimate |
|---|-----------|---------------|-----------|----------|
| A1 | **Event bus and system journal** | Kernel log ring readable with the system capability; `eventd`: structured events (source, severity, code, text) from every service, the kernel's lines classified, a journal on the disk kept for 14 days, watchers; init reports crashes and restarts; Claude tool `system_events` (ADR-0032) | A driver crashed on purpose appears as an event, is in the journal after a reboot and Claude reads it with its tool | 3–5 days |
| A2 | **Health monitor and diagnosis** | `healthd`: samples CPU, memory, disks, network and services every few seconds, keeps a day of history, detects incidents (restart loops, memory growth, a hung server, full disk, failing disk); Settings > Health with the incidents and "Ask Claude"; Claude tools for health data | A program that leaks memory on purpose becomes an incident, and Claude's diagnosis names it | 4–6 days |
| A3 | **Self-healing under the user's rules** | Catalog of repair actions (restart a service, end a runaway program, free space, remount a volume, renew the network, roll back an update) with risk classes; rules per family: Off / Ask / Automatic; automatic diagnosis of incidents by Claude, repairs applied under the rules, a daily report; the disk manager's daily report and optimization rules plug in here | With "Automatic" for runaway programs, the leaking program is ended by the repair loop, the report says why; with "Ask" a card asks first | 5–7 days |
| A4 | **AI Security Center** | Security app: score and findings; inventory of components and versions, open ports and listeners, firewall state, exposed services; file scanner (hash lists, suspicious Windows programs and scripts, quarantine); intrusion signs (port scans, refused traffic, failed sign-ins on the panel and shares); vulnerability checks against NVD CVE API 2.0, CISA KEV and vendor advisories; Claude writes the analysis and proposes fixes | A test file on the hash list is found and quarantined; a port scan from the host is reported; the stand-in NVD/KEV feeds mark a component vulnerable | 8–12 days |
| A5 | **Home network manager** | Discovery on the user's own private networks only, after consent: ARP sweep, mDNS, SSDP/UPnP, NetBIOS names, MAC vendors; gentle TCP probes of common ports; service banners (HTTP, RTSP, Telnet, SSH); devices renamed and grouped by the user, saved; risk from announced versions and advisories (old cameras, open Telnet, default panels); a network map app; Claude explains and proposes steps | In the test network the host's services are found with ports and banners, renamed in the app, and an open Telnet port is flagged as a risk | 8–12 days |
| A6 | **Activity memory** | `memoryd`: local timeline of files opened and saved, apps and windows, browser pages and Claude chats, per day; pause, per-app exclusions, delete a day or everything, retention; Claude tools `recall_activity` and `restore_work` (reopen files, windows and pages) | "What was I working on yesterday?" lists the files and pages of the test's first boot, and restoring reopens them | 5–8 days |
| A7 | **Sound and microphone** | virtio-sound and Intel HD Audio drivers, audio server (mixing, volume, devices), a sound settings page (shares M23 with the Windows track) | A sound plays and the microphone records in QEMU | 8–12 days |
| A8 | **Voice** | Push-to-talk and a wake word from boot, speech to text and text to speech (engine chosen in its own ADR), spoken commands through the agent, spoken answers | A recorded spoken command in the test opens Files | 8–12 days |
| A9 | **App actions and automation** | Apps describe their actions to Claude (intents); a music player; Spotify through its official Web API with the user's own account; routines ("when I start work, open...") | "Play some music" starts the player on a playlist | 6–10 days |
| A10 | **Mail and calendar** | Mail client (IMAP/SMTP over TLS), calendar app; Claude turns a mail into an event after asking | A test mail with a date becomes a calendar event | 10–15 days |
| A11 | **Calls and communication** | Contacts, calls (SIP and WebRTC), later a FoddiOS communication app | "Call Mario" rings a test client | 15–20 days |
| A12 | **Bug reports** | Incidents that Claude cannot repair become reports (with the user's consent) that the developers receive | A test incident produces a report the user reviews before sending | 3–5 days |

Coordination: the disk manager's daily report and optimization rules use A1–A3; themes (light and dark) apply to every new app; the Dell PowerEdge R710 work brings real-hardware drivers whose failures A1 reports. The tracks below continue in parallel.

## First roadmap (M0–M30)

| # | Milestone | What we build | Done when | Estimate |
|---|-----------|---------------|-----------|----------|
| M0 | **Foundations** | Repo, documents, build environment (container), Makefile, CI | `make iso` produces a bootable ISO and CI is green | 1 day |
| M1 | **Boot and "Hello"** | Minimal microkernel loaded by Limine, serial output and text on the framebuffer | "FoddiOS" appears on screen and on serial in QEMU; `make test` checks it | 1–2 days |
| M2 | **CPU and interrupts** | GDT, TSS, IDT, exception handling with register dump, legacy PIC remapped and masked | A division by zero shows a clear panic with registers | 2–3 days |
| M3 | **Memory and timer** | Physical frame allocator, 4-level paging (map/unmap/translate, MMIO mappings), kernel heap; Local APIC timer | Dynamic allocation in the kernel; memory stress tests pass; the timer counts ticks | 3–4 days |
| M4 | **Threads and scheduler** | Threads, context switch, preemptive priority scheduler | Two threads print alternately, driven by the timer | 3–4 days |
| M5 | **Userspace and syscalls** | Separate address spaces, ring 3, `syscall`/`sysret`, ELF loader, first `init` process loaded from the initrd | An isolated user process prints "hello" through a debug syscall | 3–5 days |
| M6 | **IPC and capabilities** | IPC endpoints, synchronous messages, notifications, shared memory, capability system | Two processes exchange 1 million messages; a process without a capability is rejected | 5–7 days |
| M7 | **First userspace drivers** | Interrupt forwarding, controlled access to I/O ports and device memory; keyboard and console drivers as servers | Typing on the keyboard shows text on screen, with the driver entirely outside the kernel | 3–4 days |
| M8 | **Supervision** | `init` starts, monitors and restarts servers; `devmgr` discovers PCI devices | If the keyboard driver crashes it is restarted and the keyboard works again | 2–3 days |
| M9 | **Filesystem** | `vfs` server, in-RAM initfs, virtio-blk/AHCI driver, FAT32 server | A program reads a file from the virtual disk through vfs and the driver | 6–8 days |
| M10 | **Networking** | virtio-net driver (e1000 later), `netd` server with Ethernet, ARP, IPv4, ICMP, UDP, DHCP, DNS, TCP; socket API for programs | `ping` to the QEMU gateway, DNS resolution of a real name and a TCP connection to a host on the internet work | 8–10 days |
| M11 | **Graphics foundation** | `display` server owning the screen (back buffer, damage tracking), PS/2 mouse with pointer, anti-aliased text with the Geist font, UI toolkit in the Maestrale style (pill buttons, panels, text fields), EN/IT strings | A screen built with the toolkit reacts to mouse and keyboard: hover, click, typing in a field, language switch | 5–7 days |
| M12 | **Desktop** | Wallpaper, taskbar at the bottom (start menu, open apps, clock), several windows in the display server (stacking, focus, dragging, closing), system-looking controls in the Maestrale palette, first apps in windows (welcome, about) | After the welcome screen the user lands on the desktop, opens apps from the start menu, moves and closes their windows with the mouse | 6–8 days |
| M13 | **Multiple screens and Settings** | virtio-gpu driver, several screens in the display server (arrangement, main screen, pointer crossing between screens), floating taskbar, Settings app in the style of desktop settings (sidebar, pages, Displays page) | With three virtual screens the user drags them into place in Settings, makes another one the main screen and moves the pointer across them | 4–6 days |
| M14 | **Files** | FAT32 writing (create, write, rename, delete files and folders), file manager app (browse, new folder, rename, delete), text viewer | The user creates a folder on the disk from the file manager and finds it again after a reboot | 6–8 days |
| M15 | **TLS and HTTPS** | Cryptography written from the standards (SHA-2, HMAC/HKDF, X25519, ChaCha20-Poly1305, AES-GCM, ECDSA and RSA verification), kernel random number source, TLS 1.3 client with certificate checks against a small root store, HTTP/1.1 client (ADR-0011) | An HTTPS request with a verified certificate gets a response, checked against a local TLS test server in `make test` | 8–12 days |
| M16 | **Claude connection and "Ask Claude"** | `claude-d` server owning the API key and the connection to the Claude API; "Connect Claude" with a link and QR code to the Console, key typed or pasted and saved on the disk; Claude app with streamed answers and web search; global shortcut that opens Claude over any app | The user connects a key, asks a question and reads the streamed answer, with web results | 6–8 days |
| M17 | **Claude agent** | OS tools for Claude (files, apps, windows, settings), confirmations for destructive actions, activity log, "full control" switch in Settings | Asked in words, Claude reorganizes a folder of files; deleting asks for confirmation | 6–8 days |
| M18 | **Windows programs: console** | `winrun` loads unmodified Windows x86-64 programs natively (own PE loader, ASLR, W^X sections) and provides the Windows DLLs as FoddiOS code written from Microsoft's public documentation: kernel32, msvcrt and the UCRT, files on `C:`, static TLS, exceptions; a console window; `.exe` files open from Files (ADR-0013) | A console program built with MinGW-w64, copied to the disk, opens from Files and prints in its console window | 10–15 days |
| M19 | **Installation and updates** | Install FoddiOS from the ISO onto a disk (GPT, boot partition, clear warning and confirmation, progress) and boot from it without the ISO; system updates over the internet: FoddiOS checks an update server, downloads signed update packages over HTTPS, verifies the signature (Ed25519 key built into FoddiOS) and installs them into a second system slot, switching on the next boot and falling back to the old slot if the new one does not start (A/B) | A FoddiOS installed on a virtual disk updates itself from a test update server, restarts into the new version, and refuses a package with a wrong signature | 10–15 days |
| M20 | **Windows: processes, threads, memory** | Kernel threads per process and SMP, `mem_unmap`/`mem_protect`; Win32 threads, synchronisation, processes, pipes, DLL files from disk, the registry | A multi-threaded program and one that starts another program and loads its own DLLs run | 15–20 days |
| M21 | **Windows: windows and drawing** | user32 (windows, messages, input, clipboard) and gdi32 over the display server; common controls and dialogs | A notepad-like Windows program runs on the FoddiOS desktop | 15–20 days |
| M22 | **Windows: network** | Winsock over netd, iphlpapi, certificate store APIs | A Windows program downloads a page over HTTPS | 7–10 days |
| M23 | **Sound and microphone** | Audio driver (virtio-sound, Intel HD Audio), FoddiOS audio server; WASAPI, winmm, MMDevice for Windows programs | A Windows program plays a sound and records from the microphone | 10–15 days |
| M24 | **Windows: modern graphics and text** | COM, DirectWrite and Direct2D basics, DXGI and Direct3D 11 (software first) | A Direct3D 11 sample and a DirectWrite text sample render correctly | 20–30 days |
| M25 | **Chromium, Electron and Claude Desktop** | Chromium's sandbox objects, the rest of ntdll, shell32, ole32; Electron samples; the official Claude Desktop installer and app, unmodified | Claude Desktop for Windows installs and runs on FoddiOS | 30+ days |
| M26 | **Claude search** | Search in the menu bar and in Files, answered by Claude over file names and contents | A question in plain words finds the right file | 4–6 days |
| M27 | **Documents and Sheets** | Office-style document and spreadsheet apps that work with Claude, unlocked once Claude is connected | Claude writes a document and fills a sheet that the user then edits and saves | 10–15 days |
| M28 | **Setup and user account** | Setup in the style of an appliance installer: full-screen steps with one main action (the disk installation itself comes with M19), then the user account (name, language, keyboard layout incl. Italian, Claude connection), saved to the disk with the user's folders (Desktop, Documents) and settings such as the screen arrangement. Needs GPT and a boot partition | From the ISO a user installs FoddiOS on an empty virtual disk, reboots from the disk without the ISO and is greeted by name | 7–10 days |
| M29 | **Terminal, shell and AHCI** | Graphical terminal app with a shell, basic commands (`ls`, `cat`, `echo`, `ps`, `kill`, `ping`), natural-language commands through Claude, AHCI driver (VirtualBox disks) | The filesystem can be browsed from the terminal; FoddiOS installs in VirtualBox | 5–7 days |
| M30 | **FoddiOS bootloader** | Our own UEFI bootloader replacing Limine | The ISO boots without Limine | 7–10 days |

## Server and NAS track (S1–S6)

Requested by Valerio on 2026-12-12 so that FoddiOS runs on servers and NAS boxes as well as desktops (ADR-0020). It runs alongside the main roadmap and builds on M19's installer (GPT, disk drivers) and the USB work.

| # | Milestone | What we build | Done when | Estimate |
|---|-----------|---------------|-----------|----------|
| S1 | **Disks** | `storaged`: every block driver registers its disks; partitions (GPT and MBR) listed, created and deleted; FAT32 formatting; mounts that come and go at run time; Settings > Disks | On a second empty virtual disk the user creates two partitions in Settings, formats them and finds both in Files | 6–8 days |
| S2 | **Network services and remote administration** | Listening TCP sockets in netd; web administration panel (setup code, password, overview, files); console screen for servers without a desktop | From the host's browser the user sets the password with the setup code, signs in and uploads and downloads files | 4–6 days |
| S3 | **File sharing** | NFSv3 and SMB 2/3 servers from the public specifications; shares configured in the panel | Linux mounts an NFS share and Windows (smbclient in the test) opens an SMB share, both reading and writing files | 15–20 days |
| S4 | **NAS disks** | Disk hot-plug, RAID1 mirroring, SMART health | A mirrored volume keeps working when one virtual disk is removed and rebuilds when it is added back | 8–12 days |
| S5 | **Own filesystem** | Journaled filesystem with permissions, large files and snapshots | A 5 GB file is written and survives a power cut in the middle of a write | 20–30 days |
| S6 | **Users and secure administration** | Users and groups for shares and the panel; HTTPS for the panel (TLS server, own certificate) | A second user only sees their own share; the panel is served over HTTPS | 8–12 days |

## Virtual machines (track V, in parallel with the milestones above)

Valerio asked for virtual machines inside FoddiOS, like Hyper-V, each with its own IP address (ADR-0015). This work runs as its own track so it does not renumber the milestones above.

| # | Milestone | What we build | Done when | Estimate |
|---|-----------|---------------|-----------|----------|
| V1 | **Hypervisor core (AMD-V)** | VM and vCPU kernel objects, nested paging, world switch, exits to a user-space monitor | A 32-bit and a 64-bit guest run in QEMU under `make test` | 3–5 days |
| V2 | **Intel VT-x** | VMX with EPT behind the same interface | `vm-check` passes on an Intel machine | 5–7 days |
| V3 | **Virtual machine monitor** | Serial port, interrupt controllers, timer, virtio-blk, virtio-net, framebuffer, Linux direct boot | A Linux guest boots to a shell | 10–15 days |
| V4 | **Virtual switch** | External (bridge, one IP per VM from the real network), internal and NAT switches in `netd` | Two guests and FoddiOS each have their own IP and ping each other | 7–10 days |
| V5 | **Virtual machines app** | `vmmd` and a Hyper-V-Manager-style app: create, start, stop, show a VM; settings saved | A VM created in the app survives a reboot | 7–10 days |
| V6 | **Bigger guests** | Multiprocessor guests (needs SMP), per-VM ASIDs/VPIDs, snapshots | A 2-vCPU guest runs | 7–10 days |

## After M30 (ideas)

- SMP (multiple cores), our own filesystem, audio, real hardware support (USB is done early, ADR-0019).
- App SDK for third parties, package manager.
- More UI languages.
- Claude: code execution with Agent Skills, memory, MCP connectors, computer use on the FoddiOS screen.

## Work queue

The ordered list of concrete items, with their "done" criteria and how a session picks the next one, is in [`docs/BACKLOG.md`](docs/BACKLOG.md). On 2026-12-12 Valerio put Windows-style window buttons, finished networking and a first security layer (firewall, hardening) at the top of it.

## How we work on each milestone

1. Claude opens a branch `mN-name` and a pull request.
2. Every PR includes code, QEMU tests and documentation in `docs/`.
3. Valerio tries the ISO (downloadable from the CI artifacts) and approves.
4. Merge, tag `mN`, move on to the next one.
5. Work happens in short sessions; progress is always committed and pushed so the next session can resume from the repository alone.
