FoddiOS is an operating system written from scratch in Rust: its own microkernel, its own desktop, an AI assistant built into the system, and a compatibility layer that runs Windows programs. This is the first public release. It is experimental: try it in a virtual machine (QEMU or VirtualBox), not on a computer with data you care about.

## Download

- `foddios-1.0.0-x86_64.iso`: hybrid ISO for x86-64, boots with BIOS and UEFI.
- `foddios-1.0.0-x86_64.iso.sha256`: check it with `sha256sum -c foddios-1.0.0-x86_64.iso.sha256`.
- `NOTICES.txt`: the licences of the third-party components in the image.
- `manifest`, `initrd-<build>.tar` and `app-*.elf`: the signed update package. Installed systems download it by themselves; you do not need these files.

Quick start with QEMU:

```sh
qemu-system-x86_64 -M q35 -m 1G -cdrom foddios-1.0.0-x86_64.iso
```

VirtualBox and other setups: see [docs/BUILDING.md](https://github.com/foddai0/foddios/blob/main/docs/BUILDING.md).

## What is in 1.0.0

**Desktop**
- First start: language (English or Italian), keyboard layout, user account and password.
- Maestrale blue in dark mode is the default look; light mode and the Orange, Maestrale and Violet themes in Settings > Appearance.
- Windows that move, resize from their edges and corners, minimize and maximize; a taskbar with the clock, a calendar and the keyboard layout indicator (ENG/ITA).
- Apps: Files, Settings, Browser, the AI assistant, Disk Manager, Task Manager, About, Welcome.

**AI assistant** (today it uses Anthropic's Claude models through your own API key from the Anthropic Console; models that run locally are in development)
- A chat app that can read the system journal, health, security and network status through its tools, and explain incidents when you turn that on.
- Privacy: nothing is sent until you add your API key. What you type, the files you let the assistant read and the system data its tools return go to the AI provider you connect (today Anthropic), under its terms and privacy policy. Before system data is sent, the last half of each MAC address, your user name and file paths outside the FoddiOS folder are removed. Diagnosis of incidents is off until you turn it on.

**System**
- A microkernel with services supervised by init, a FAT filesystem server, virtio, AHCI, NVMe and MegaRAID (Dell PERC) disk drivers, networking with DHCP or a manual address, IPv4 and IPv6.
- Automatic time from internet time servers (time.cloudflare.com, with time.google.com when it does not answer; you can pick another one in Settings > Date & time) and 52 time zones.
- Automatic, signed updates from GitHub Releases, with a fallback to the previous version if the new one does not start.
- System journal, a health monitor with repair rules, and a Security Center (test malware signatures, port scans, a home network map, known vulnerabilities from CISA's catalog and the NVD).

**Windows programs**
- A compatibility layer that runs a growing set of Win32 console and GUI programs (console, files, registry, COM, common controls, icons and cursors). Many programs do not run yet: see [docs/WINDOWS_COMPAT_PLAN.md](https://github.com/foddai0/foddios/blob/main/docs/WINDOWS_COMPAT_PLAN.md).

**Server and NAS**
- SMB and NFS sharing, a web administration panel with users, groups and shared folders, and a server console. Remote administration and sharing are **off** on a new machine; turn them on in Settings > System.

The full list is in [CHANGELOG.md](https://github.com/foddai0/foddios/blob/main/CHANGELOG.md).

## Known limits
- Experimental software: expect bugs, and keep backups of anything you copy into it.
- Installed systems check the newest GitHub Release when they start and every six hours, download a signed update in the background and wait for you to restart from Settings > Updates (or restart by themselves between 03:00 and 05:00 if you turn on "Restart by itself at night"). Each check is an HTTPS request with the User-Agent `FoddiOS` and no identifier of the machine; GitHub and the download servers it redirects to see the machine's IP address. Writing `off` to `/system/foddios/server` turns the checks off.
- Tested in QEMU and VirtualBox; support for real hardware is limited.
- Animations can be slow without hardware acceleration (QEMU without KVM).

## Licence and trademarks
FoddiOS is released under the MIT licence (see `LICENSE`); the third-party components are listed in `NOTICES.txt`. It is experimental software provided "as is", without warranty of any kind; its cryptography is unaudited.

FoddiOS is an independent project. It is not affiliated with, endorsed or sponsored by Anthropic, PBC or Microsoft Corporation. Claude and Anthropic are trademarks of Anthropic, PBC. Windows is a trademark of the Microsoft group of companies. Dell and PERC are trademarks of Dell Inc. Other names are trademarks of their owners and are used only to describe compatibility. This product uses the NVD API but is not endorsed or certified by the NVD.
