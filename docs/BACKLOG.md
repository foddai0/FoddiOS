# FoddiOS — Work queue

_Created 2026-12-12 at Valerio's request: a plan precise enough that any session can pick the next item and keep working without waiting for him. `ROADMAP.md` keeps the milestone overview; this file is the ordered queue of concrete items with their "done" criteria._

## How a session uses this file

1. **Pick** the first item marked `todo` in the highest tier whose dependencies are met. Before starting, check the open pull requests: an item may already be in progress in another branch.
2. **Claim** it: set it to `doing (branch-name)` in this file in the first commit of the branch, and add it to "In progress" in `docs/STATUS.md`.
3. **Finish** it: the "done when" check runs in `make test` (BIOS and UEFI), `make lint` passes, and the item becomes `done (PR #n)`.
4. **Never stop because one item is blocked.** If an item needs Valerio (an account, a domain, a hardware report), note the question in `docs/STATUS.md`, ask once, and move on to the next `todo` item. There is always another one: the Windows track, drivers and security work need nothing from him.
5. **Checkpoint** at the end of every step: commit, push (after lint and the full tests), update `docs/STATUS.md`.
6. **ADR numbers**: several branches picked the same numbers (four `ADR-0015` files are open). Before adding an ADR, list `docs/decisions/` on `main` and in every open pull request and take the next free number; whoever merges second renumbers.

Item sizes: S = one session, M = 2–4 sessions, L = more.

## Tier A — the AI-native track, asked by Valerio on 2026-12-17 (do first)

Order and scope in `ROADMAP.md` (A1–A12) and ADR-0031. Claude acts only through typed tools under the agent's permission model (ADR-0012); official API only.

| ID | Item | Done when | Size | State |
|----|------|-----------|------|-------|
| A1 | **Event bus and system journal** (ADR-0032): kernel log ring, `eventd`, journal on the disk, Claude tool `system_events`; then structured posts, a panic record, an events page in Settings | A crashed driver is an event in the journal after a reboot and Claude reads it | M | doing (claude/project-thread-avo2pp: step 1 done) |
| A2 | **Health monitor**: `healthd` samples CPU, memory, disks, network, services; incidents (restart loops, leaks, hung servers, full or failing disks); Settings > Health with "Ask Claude" | A leaking test program becomes an incident and Claude's diagnosis names it | M | doing (healthd, incidents and `system_health` done, ADR-0033; left: Settings page, network and restart-loop incidents) |
| A3 | **Self-repair under rules**: action catalog with risk classes, Off / Ask / Automatic per family, automatic diagnosis, daily report (the disk manager's report plugs in) | The leaking program is ended automatically under "Automatic" and a card asks under "Ask" | M | doing (rules, automatic ending, the Ask card and Settings > Health done; left: Claude's diagnosis, daily report) |
| A4 | **AI Security Center**: inventory, open ports, file scanner with quarantine, intrusion signs, NVD / CISA KEV / advisories, Claude's analysis | Test file quarantined, host port scan reported, stand-in feeds mark a component vulnerable | L | todo |
| A5 | **Home network manager**: consented discovery of the user's private networks (ARP, mDNS, SSDP, NetBIOS), ports and banners, naming and groups, risk, map app | Host services found and named; an open Telnet port flagged | L | todo |
| A6 | **Activity memory**: `memoryd` timeline (files, windows, pages, chats), user controls (opt-in, local and encrypted, no screenshots: see tier W), `recall_activity` / `restore_work` | "What was I working on yesterday?" lists and reopens the first boot's files | M | todo |
| A7–A8 | **Audio, then voice** (engine chosen in an ADR) | A spoken command opens Files | L | todo |
- A4: an optional NVD API key typed by the user (stored like the Anthropic key), for higher NVD limits; recheck NVD's public rate limit before a release (legal review, 2026-12-17).
- ADR-0061 step 4 (legal review): the `exposed-service` rule text (EN/IT) says other devices
  will no longer reach the service until the user undoes it; no new family defaults to Automatic.
- ADR-0061 step 5 (legal review): update the diagnosis switch's EN/IT description and the README
  "Privacy" paragraph to cover Claude's explanations of notices.

## Tier 0 — asked by Valerio on 2026-12-12

| ID | Item | Done when | Size | State |
|----|------|-----------|------|-------|
| UI1 | **Windows-style window buttons**: minimize, maximize/restore and close as square glyph buttons at the top right of every title bar (close turns red on hover), replacing the round coloured dots; double click on the title bar maximizes; maximized windows fill the work area above the taskbar; restore from the taskbar. Same buttons in winrun's console window | The desktop test minimizes a window and restores it from the taskbar, maximizes and restores it, and closes it with the X; screenshots checked | S | todo |
| UI2 | **Resizing windows** from edges and corners, minimum size per window, a `Resized` event for apps; Files, Settings, Claude and the browser relayout | The test drags a corner of Files and the list shows more rows | M | done (PR #67; Settings still keeps its fixed layout) |
| NET1 | **Network cards on real hardware**: interrupt-driven e1000/e1000e/igb (the polled driver comes with M19), Realtek RTL8111/8168, then RTL8139 and PCnet for old VMs | `make test-nics` gets DHCP, ping and HTTPS on each QEMU model | M | todo |
| NET2 | **TCP that holds up on the real internet**: retransmission with RTO, window scaling, out-of-order queue, MSS clamping, keep-alive, clean close in every state; several connections per client without leaks | A 20 MB download through a lossy link (`tc netem` or the nethelper loss option) arrives byte for byte | M | doing (branch `net2-tcp`, ADR-0076: early segments kept and joined, measured timeout, fast retransmit, the 20 MB loss test; left: congestion window, SACK, keep-alive, window scaling) |
| NET3 | **Listening sockets** in netd (`listen`, `accept`), needed by the firewall, the server panel and file sharing | A host client connects to a FoddiOS echo server in `net-check` | S | done (PR #30) |
| NET4 | **TLS for most sites**: AES-128/256-GCM, secp256r1 key exchange, TLS 1.2 (ECDHE + AES-GCM) | The browser opens a page from a server that offers only AES-GCM over P-256, and one that offers only TLS 1.2 (local test servers) | M | done except AES-256-GCM (8446: AES-128-GCM over P-256; 8447/8448: TLS 1.2 only) |
| NET5 | **Network settings**: Settings > Network (address, gateway, DNS, static IP, card status, data counters) | The test sets a static address and pings the gateway | S | done (branch `net5-static-address`: manual IPv4 on the Connection page; data counters not yet) |
| SEC1 | **Firewall** in netd: every inbound packet passes a rule table before it reaches a socket. Defaults: deny all inbound, allow replies to connections FoddiOS opened, DHCP and DNS replies; ICMP echo off. Rules by protocol, port, source address or network and program; a log of refused packets (counters, last 100). New capability so only Settings may change rules. Rules saved on the disk. ADR | From the host: a TCP connect to a port with a listener but no rule gets no answer; after the rule is added in Settings it connects; ping fails until "Answer pings" is on; the rules survive a reboot | M | doing (PR #38: policy engine, netd hook, rules saved on the disk, Settings > Network > Firewall to add and remove rules, ADR-0021; left: rules per program and source address, the listener test with NET3) |
| SEC2 | **Settings > Security**: firewall on/off per network type (private, public), rule list (add, remove, program picker), refused-traffic log, "a program wants to accept connections" prompt (allow / deny, remembered) | The test answers the prompt for the echo server and finds the rule in the list | S | todo |
| SEC3 | **Kernel hardening**: SMEP, SMAP (with explicit user-copy helpers), UMIP, NX everywhere, guard pages on every user stack, KASLR for the kernel image, stack canaries in kernel and userland builds | A user test that jumps into a user page from the kernel through a forged pointer is stopped; self tests pass with SMEP/SMAP on | M | todo |
| SEC4 | **Least privilege for apps**: each app gets only the capabilities in its manifest (network, disk folders, Claude, display); the shell enforces it; Settings shows them per app | An app without the network capability gets "access denied" from netd in the tests | M | todo |
| SEC5 | **User password and secrets**: password on the sign-in screen (Argon2id hash), automatic lock after idle; the Claude API key and other secrets encrypted on the disk with a key derived from the password | The key file on the test disk is not readable as text; a wrong password does not sign in | M | todo |
| SEC6 | **Security log and update hygiene**: security events (refused connections, failed sign-ins, capability denials, update signature failures) in `FoddiOS/security.log`, shown in Settings | The test triggers each event and finds it in the log | S | todo |
| SEC7 | **Performance counters and side channels** (ADR-0072 legal review): `sys_perf` gives every program APERF/MPERF, temperatures and per-processor idle time; gate the fine-grained fields behind a system-information capability or coarsen them for unprivileged callers | A program without the capability gets coarse or no APERF/MPERF; the Task Manager still shows speed and temperature | S | todo |
| LEG1 | **Remote services off until turned on** (legal review 2026-12-17): the web admin panel and SMB start on every machine with a network and the default firewall opens them to the local network; start them only when a "Server and sharing" switch in Settings is on (off by default), or at least say on the first screen that they are on | A fresh test disk boots with no listener on ports 80 and 445; after the switch both answer | S | done (ADR-0051, 1.0.0) |
| LEG2 | **Windows test programs out of release images** (legal review 2026-12-17): the MinGW-built test programs ship in every ISO, which brings the MinGW-w64 runtime notices along; build them only into test images | `make iso` has no `build/win/*.exe`; `make test` still runs them | S | todo (the release image no longer runs them, ADR-0050) |
| LEG4 | **Default time server** that may be used as an OS default (ADR-0045): instead of an NTP Pool vendor zone, the default is now `time.cloudflare.com` with `time.google.com` as fallback, public services that need no registration (ADR-0046) | Default server in `timed` | S | done |
| LEG3 | **Trademark clearance for "FoddiOS" and "Maestrale"** before any commercial step: a search in EUIPO eSearch and the WIPO Global Brand Database (class 9), then a lawyer if anything is close | Notes in `docs/decisions/` | S | todo (needs Valerio) |
| LEG5 | **No test trust in release images** (legal review 2026-12-17, LOW): the release image still trusts the build machine's test root CA for `foddios.test` (browser, claude-d, securityd) and the test update key (only with `updatetest`); build them in only when `FODDIOS_RELEASE` is unset | `make test-release` checks that a TLS connection to the test server is refused | S | todo |
| LEG6 | **Code-signing certificate for the Windows client** (ADR-0063): FoddiOS Remote for Windows is an unsigned `.exe`, so Windows warns when it is first started; a code-signing certificate shows Valerio's legal name as publisher, needs his identity and costs money. Until then the releases publish the file's SHA-256 and the guide says how to check it | The client is signed and shows a verified publisher (the SmartScreen warning fades only with download reputation) | S | todo (needs Valerio) |
| LEG7 | **Patent questions of FoddiOS Remote Desktop for a lawyer** (ADR-0063, legal review 2026-12-18): whether the lossy-then-lossless tiles of codec layer 4 can go beyond the reduced form; AV1 (royalty claims by third parties); finding moved content by hashes (not planned; active patents); whether tile comparison and frame acknowledgement as designed touch live claims. Also add "FRD" and "FoddiOS Remote" to the names of LEG3. Also: record the first publication of RFB's ZRLE (RealVNC's RFB 3.7 document, about 2003) and Tight (TightVNC, about 2000-2001) encodings with URLs in `docs/abi/frd.md`; RFC 6143 (2011) section 7.7 is the stable description. | A note in ADR-0063 with the answers | S | todo (needs Valerio for a lawyer) Added on day 6: whether copies as implemented (move reported by the window system or declared by the program, one pixel comparison against the sender's record, half-agreement threshold, tile repair, joining successive moves) touch live claims; whether sending only the bounding rectangle of differing pixels inside a tile does; and, before the codec gets them, per-row prediction filters before DEFLATE and dynamic Huffman codes (the reserved row in `docs/abi/frd.md`). |

## Tier W — lessons from Windows user feedback (asked by Valerio on 2026-12-17)

Weekly research in `docs/research/windows-feedback/` (ADR-0066). Each item answers a complaint in that folder's index (`C<n>`). Before adding an item, check the index: a complaint gets one item only.

| ID | Item | Done when | Size | State |
|----|------|-----------|------|-------|
| WF1 | **Setup without network or account** (C1): the welcome and, with M28, the installer finish with no network card and no account; Claude is offered as an optional later step | `make test` boots with `-nic none`, completes the welcome and reaches the desktop | S | todo |
| WF2 | **No-advertising rule check** (C2, C14): `tools/check-respect.sh` in `make lint` fails on promotional strings in `locale/` (a reviewed word list) and on new outbound hosts not listed for WF3; documented in CONTRIBUTING.md | A test string such as "Try ... now!" in a catalog makes `make lint` fail | S | todo |
| WF3 | **"What FoddiOS sends"** (C3): Settings > Privacy lists every connection the system itself makes (time server, update server, Claude API, CISA KEV and NVD feeds when discovery is on, DHCP/DNS), when it happens and what it carries, each with an off switch; netd counts system connections per service; counters are kept only on the machine and hold no addresses or contents | The test turns the time server off and the next boot makes no SNTP request (netd counter stays 0), and with discovery off no request reaches the CISA/NVD stand-ins | M | todo |
| WF4 | **Restarts only with the user's consent** (C4): `updated` no longer restarts at night by itself while apps with windows are open; a notification offers "Restart now / Tonight / Later"; Settings > Updates: "Restart automatically only when nothing is open" (default on), "Pause updates" with a date; no update is installed during setup. Owned by the automatic-updates work (M19/D1 branch), not done separately | With a Files window open and an update installed, the night window passes without a restart; after closing the window the restart happens | S | todo |
| WF5 | **Recovery that keeps files** (C6): a "Recovery" entry in the boot menu and on the ISO: boot the other slot, roll back the last update, reinstall the system slots keeping the user's partition; works with PS/2 and USB keyboards | The test breaks slot A on purpose, picks Recovery, reinstalls, and the user's test file is still there | M | todo |
| WF6 | **One switch for all AI** (C7): Settings > Claude > "Turn off all AI features": claude-d stops, the Claude shortcut, search answers, diagnosis and agent tools are hidden; everything else works | The desktop test runs with the switch on: no request reaches the stand-in API and Files, Settings and the browser work | S | todo |
| WF7 | **Remove or hide apps** (C9): Settings > Apps lists the apps outside the core (browser, Claude, Disk Manager, Security, ...) with Remove / Hide; removed apps disappear from Start and stay removed after an update | The test removes the browser, reboots, and it is gone from Start and from `/apps` | M | todo |
| WF8 | **Taskbar on any edge, smaller size, styles** (C10; Valerio's details 2026-12-17): position bottom, top, left or right; normal or small; style "full width" or "floating" (a pill with fully rounded ends, strong translucency, minimal monochrome app icons in place of the coloured tiles); icon shape square-rounded or round, for the taskbar only or for the whole system (Start, app tiles); all in Settings > Personalization, saved; the work area and maximized windows follow. Lighter app icons are a design step of their own, tried on screenshots first. The style is named "Floating" in `locale/`, not after another vendor's dock, and does not copy its look | The test moves the taskbar to the left, switches to floating with round icons, a maximized window starts right of it, and the settings survive a reboot; screenshots checked | M | todo |
| WF11 | **Updates without restarting** (C4; Valerio, 2026-12-17): an update package says which parts it changes; drivers, servers and apps are replaced while the system runs (init stops the old process and starts the new one, apps are swapped when closed or after asking, and open work is never lost); only changes to the kernel, init or boot files need a restart, and Settings > Updates says so before installing; the A/B fallback stays for those. Work with the automatic-updates branch that owns `updated` | The test installs an update that changes only Files and the clock server: both run the new version without a restart; an update that changes the kernel asks for a restart | M | todo |
| WF9 | **Files never waits in its window** (C12): directory listings, sizes, thumbnails and the right-click menu are built in a worker thread; a slow or missing volume shows "Loading..." instead of freezing | With a test disk delayed by 2 s per read, the Files window still answers a click within 100 ms | M | todo |
| WF10 | **Minimum requirements, tested** (C13): `docs/REQUIREMENTS.md` (CPU, memory, disk, no TPM needed); `make test-lowmem` boots the desktop with the published minimum memory | The low-memory test reaches the desktop and opens Files | S | todo |
- A6 (activity memory) takes these requirements from C8: opt-in at first use, no screenshots, stored only on the machine and encrypted (with SEC5), never sent to Claude except when the user asks in that moment, per-app exclusions on by default for password managers and private browser windows, a retention limit (default 30 days) and "Delete all activity" in Settings, one timeline per user account, never readable by another account.
| LEG8 | **Open-Meteo for commercial use** (ADR-0057): the free API is for non-commercial use only; if FoddiOS is ever sold, bundled commercially or used by a company, take an Open-Meteo API plan or run our own Open-Meteo server Also ask a lawyer whether the national weather services behind Open-Meteo need their own credits | A decision before any commercial step | S | todo (needs Valerio, LAWYER) |
| WX1 | **Clickable data credits in Weather** (legal review 2026-12-18): the Open-Meteo, CC BY 4.0 and GeoNames credits open their pages in the Browser, once apps can ask the shell to open a URL | A click on the credit opens open-meteo.com | S | todo |

## Tier 1 — the Windows programs track (always available, needs nothing from Valerio)

Order from ADR-0013. Each step adds a test program to `userland/win/fixtures` that runs at boot or in the desktop test.

| ID | Item | Done when | Size | State |
|----|------|-----------|------|-------|
| W1 | M18 rest: `__CxxFrameHandler4`, `/GS` (`__security_check_cookie`, `__GSHandlerCheck_EH`), console colours, cursor positioning and VT sequences, `VirtualFree` with `mem_unmap`, executable `VirtualAlloc` and `VirtualProtect` | A Visual C++ 2022-style fixture with FH4 tables and a coloured console program run | M | todo |
| W2 | M20 kernel: SMP (application processors, per-CPU data, TLB shootdown), several threads per process, `mem_protect` | Self test runs threads on 4 vCPUs; a user program's threads count in parallel | L | todo |
| W3 | M20 Win32: threads, events, mutexes, semaphores, critical sections, SRW locks, condition variables, waits with timeouts, `CreateProcess`, pipes, DLLs from disk (`LoadLibrary`), registry (hive file on the disk) | Fixtures: a 4-thread worker pool, a parent that starts a child through a pipe, a program with its own DLL, registry round trip | L | todo |
| W4 | M21: user32 windows and messages over the display server, gdi32 drawing and text, clipboard, common dialogs (open/save), common controls (buttons, edit, list view) | A notepad-like fixture opens, edits and saves a file on the FoddiOS desktop | L | todo |
| W5 | M22: Winsock 2 over netd, `getaddrinfo`, iphlpapi basics, WinHTTP/WinINet basics over `libc/tls`, certificate store APIs | A fixture downloads a page over HTTPS | M | todo |
| W6 | M23: audio (virtio-sound, Intel HD Audio, audio server), then WASAPI, winmm, MMDevice | A fixture plays a tone and records the microphone (QEMU audio capture compared in the test) | L | todo |
| W7 | M24: COM runtime, DirectWrite and Direct2D basics, DXGI and Direct3D 11 in software | D3D11 triangle and DirectWrite text samples match reference screenshots | L | todo |
| W8 | M25: Chromium sandbox objects, more ntdll, shell32, ole32; open-source Electron sample apps | An open-source Electron sample app installs and opens | L | todo |
| W9 | **Windows app compatibility list**: `docs/WINDOWS-APPS.md` with real freeware programs tried at each step, what fails and the missing function (from winrun's stub log) | Updated at the end of every W step | S | ongoing |

## Tier 2 — desktop, installer and everyday use

| ID | Item | Done when | Size | State |
|----|------|-----------|------|-------|
| D1 | M19 installer and updates: merge PR #32, publish releases to Valerio's update server (he is setting up the domain) | An installed system updates from the real server | M | doing (PR #32; release URL waits on Valerio) |
| D2 | Clipboard (copy/paste between text fields and apps), then drag and drop in Files | The test pastes the API key into the Claude field | S | todo |
| D3 | Italian keyboard layout and layout switch in the taskbar | Typing `è` and `@` with the Italian layout in the test | S | done (branch `d3-italian-keyboard`, ADR-0041) |
| D4 | M29 Terminal and shell (`ls`, `cat`, `ps`, `kill`, `ping`, natural-language commands through Claude); replaces the boot demos | The test lists a folder and pings the gateway from the terminal | M | todo |
| D5 | Display server crash recovery; `ipc_call` timeouts; desktop log saved for the next boot (from `docs/AUDIT-2026-12.md` in PR #33) | Killing the display server in a test brings the desktop back | M | todo |
| D6 | Browser next steps (PR #35): images (PNG, JPEG, GIF), gzip, forms and cookies, loading in a thread, floats/flexbox; JavaScript later as its own milestone | A local test page with an image, a form and a cookie renders and submits | L | todo |
| D7 | M26 Claude search; M27 Documents and Sheets; M28 setup and account (with SEC5's password) | As in `ROADMAP.md` | L | todo |
| D8 | Notifications (toasts and a list), system tray icons (network, volume, updates) | A failed update shows a notification | S | todo |
| D9 | Date and time: clock set automatically from internet time servers (SNTP over IPv4/IPv6), time zones with daylight saving, Settings > Date & time (automatic on/off, server, zone, sync now), calendar flyout from the taskbar clock (asked by Valerio on 2026-12-17, ADR-0045) | The boot test syncs with a stand-in time server 300 s ahead, opens the calendar from the clock, opens Settings from it and changes the zone to London | S | done (ADR-0045) |
| D10 | Moving wallpapers (ADR-0068): pause them while a maximized or full-screen window hides the wallpaper (the display server tells the shell what is visible), and skip covered surfaces when composing | With a maximized window the shell draws no wallpaper frames | S | todo |

## Tier 3 — drivers and real hardware

| ID | Item | Done when | Size | State |
|----|------|-----------|------|-------|
| H1 | NVMe driver, multi-port AHCI with interrupts, virtio-blk with MSI-X | QEMU boots from NVMe; two SATA disks both mount | M | todo |
| H2 | x2APIC, hardware-reduced ACPI power off, ACPI battery and power button | Boot with `-cpu ...,+x2apic` forced; power button shuts down cleanly | M | doing (branch `h2-power-button`, ADR-0071: fixed power button and hardware-reduced power off done, x2APIC done in the audit; left: battery and the control-method button, which need AML) |
| H3 | USB (PR #34) then EHCI for pre-2012 PCs, USB tablet (absolute pointer), several USB disks through the storage manager (S1) | QEMU `usb-tablet` moves the pointer | M | todo |
| H4 | Real hardware report tool: a boot option that writes PCI devices, ACPI tables summary and driver results to a USB stick, so Valerio's server and PCs tell us what to write next | The report file appears on the test USB disk | S | todo |
| H5 | GPU: VMSVGA (VirtualBox), Bochs/QEMU std VGA mode setting, Intel integrated graphics mode setting later | Resolution change in Settings under VirtualBox | M | todo |
| H6 | `test-r710` under KVM on an AMD host: the first BIOS boot of the system just installed on the emulated PERC H700 writes nothing to the serial log (a second boot of the same disk works); under TCG it passes. `tools/qemu-test.sh` keeps `QEMU_R710` on TCG until then | `QEMU_R710=1 QEMU_ACCEL=kvm make test-r710` passes on an AMD host, or the cause is shown to be QEMU's | S | todo |

## Tier 4 — server, NAS and virtual machines

Server/NAS (S1–S6, PR #30 and ADR in that branch) and virtual machines (V2–V6, ADR-0015 virtual machines) keep the order and criteria given in `ROADMAP.md`. Notes for the security tier: the web panel (S2) must sit behind SEC1 (its port is opened by a rule, local network only by default) and move to HTTPS in S6; file sharing (S3) opens its ports only while a share is enabled; the virtual switch (V4) applies the firewall to FoddiOS's own address, not to guests on an external switch.
- remoted's log lines carry client addresses, the client's computer name and the account name of a successful sign-in; strip or shorten them before any journal excerpt is sent to Claude (legal review of S8 days 3-4).
- FoddiOS Remote for Windows: before `foddios-remote.exe` is published anywhere, ship a notice file with it (Rust standard library and the crates it bundles, MinGW-w64 runtime, libgcc with the GCC Runtime Library Exception; `docs/THIRD_PARTY.md`), give it version information and an icon (which must not resemble Microsoft's remote desktop icons), and decide about code signing (LEG6). The notice file is built from `COPYRIGHT-library.html` of the pinned Rust toolchain, and it and the download page repeat: "FoddiOS Remote is not affiliated with or endorsed by Microsoft. Windows is a trademark of the Microsoft group of companies." Keep the name "FoddiOS Remote for Windows". Add a short privacy note with the program: it sends the computer's name, the user name and the password to the FoddiOS machine the user names, and to nobody else; it keeps addresses and fingerprints in `%APPDATA%\FoddiOS Remote\servers.txt`; no telemetry, no update check. Build the published exe with `--remap-path-prefix` (or in the container) so no local path is in it; the password field's own copy of the password is still to be cleared from memory (legal review of S8 days 7-9).
- remoted: ignore the tests' account and its log lines (the screen checksums) in release images (`FODDIOS_RELEASE`) (legal review of S8 day 6).

From the S6 legal review (2026-12-17): consider making the panel's "HTTPS only" the default once the setup flow shows the certificate fingerprint on `srvcon` and in the setup page (today `FoddiOS/panel` starts with `https_only=0` and the overview says "not encrypted"); make `..` at the root of an NFS-exported shared folder stay at the folder's root, so ticking NFS on one folder does not expose the rest of its disk; add macOS and Linux to the README's trademark notes when it is next changed.

## Legal review follow-ups for A14 step 2 (ADR-0064)

- When another provider becomes usable: name OpenAI and Moonshot AI in About (`about.trademarks`, with "Other names are trademarks of their owners"), in the README Trademarks section and in the website footer, and extend "not affiliated with" to them.
- Before the first send to a new provider, show its company, country and terms (Moonshot AI is a Chinese company; a custom host can be anyone). Read each provider's API terms and brand guidelines then, and add its prices only with the exact source page.

## Waiting on Valerio (do not block on these)

- Update server domain and the release signing key's place (D1).
- Reports from his old server and from VirtualBox on Hyper-V (H4 makes this easier).

## NVIDIA G1 step 3c (from the legal review of step 3b, 2026-12-18; done in step 3c except where noted)

- HIGH: the Settings page shows the whole licence text unchanged in English (a localized line may name it), with Accept and Decline, neither preselected; Accept only after the text is fully shown, from a direct click, with the hash of the bytes shown.
- HIGH: only Settings gets the `nvgpu` capability (not claude-d, agent tools, webadmin or scripting); ADR-0049 states that acceptance needs a local user action and that the AI may not accept.
- MEDIUM: "Show licence" says it connects to gitlab.com; the Accept screen gives the size per chip (about 64 MB Ampere, about 29 MB Turing) and says the download repeats at every boot while no copy is kept.
- Open: a boot test for the Graphics card page (keys and screenshots), which needs a boot where gpu-check does not run first.
- MEDIUM (open, only if a copy is ever kept): if a copy is kept on disk: LICENCE.nvidia next to it, a record of the accepted hash and date, never in ISO/update/mirror outputs, ask again when the pinned licence hash changes; new legal review.
- LOW: optional line on the Accept screen about US export restrictions and California law.

## S7: Settings > Backup (from the legal review of step 2)
- An option not to save the passphrase, with backups then run only by hand (the notice before setup, the "experimental, unaudited" label and the README note are done in step 2b).
- Settings > Backup network form (WebDAV, S3): say before saving that the password or secret key is stored unencrypted on this disk (FoddiOS has no disk encryption yet) and removed by Forget; recommend an app password (Nextcloud) or a key limited to one bucket (S3, B2, MEGA S4).
