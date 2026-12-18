# FoddiOS

![The FoddiOS desktop](docs/screenshots/desktop.png)

> I'm Valerio, a product designer with no background in writing code. FoddiOS is
> my free-time project: an operating system built from scratch together with
> Claude, to learn how an OS really works and what it becomes when AI is part of
> it from the start. I used to spend my days looking at pixels in Figma; now I
> spend more time writing what I want. I'd like an operating system that works
> the same way: less interface, more writing. You say what you need, it does it.

## What it is

FoddiOS is an operating system written from scratch in Rust: a microkernel for
x86_64 with its own drivers, file system, network stack, TLS, desktop and apps.
It boots from an ISO in QEMU or VirtualBox. Claude is built in: connect an
Anthropic API key and Claude can answer, search the web and work with your files
and apps. The interface is in English and Italian.

The code is written by Claude through Claude Code. Every feature is asked for,
directed and tested by me.

| Lock screen | Files |
|---|---|
| ![Lock screen](docs/screenshots/lock-screen.png) | ![Files](docs/screenshots/files.png) |
| **Claude working on the disk** | **Web browser** |
| ![Claude agent](docs/screenshots/claude-agent.png) | ![Browser](docs/screenshots/browser.png) |

The screenshots show the Maestrale theme in dark mode.

### Themes

Settings > Appearance switches between light and dark mode and three colour
themes, built on design tokens and checked for WCAG AA contrast.

| Orange | Maestrale | Violet |
|---|---|---|
| ![Orange theme, dark mode](docs/screenshots/theme-orange-dark.png) | ![Maestrale theme, dark mode](docs/screenshots/theme-maestrale-dark.png) | ![Violet theme, dark mode](docs/screenshots/theme-violet-dark.png) |

## Try it

```sh
make iso    # build/foddios.iso
make run    # boot it in QEMU
make test   # headless boot test (BIOS + UEFI)
```

Requirements and VirtualBox notes are in [docs/BUILDING.md](docs/BUILDING.md);
publishing updates is in [docs/RELEASING.md](docs/RELEASING.md).

## Where it's going

[Vision](VISION.md) · [Architecture](ARCHITECTURE.md) · [Roadmap](ROADMAP.md) ·
[Status](docs/STATUS.md) · [Changelog](CHANGELOG.md)

## Open source

FoddiOS is open source and anyone who wants to take part is welcome: try it,
open an issue, suggest an idea or send a pull request. See
[CONTRIBUTING.md](CONTRIBUTING.md).

## Privacy

FoddiOS has no telemetry. By itself it only asks an internet time server for
the time (pool.ntp.org by default, about once an hour; like any connection,
this shows the server your IP address); you can pick another server or turn
it off in Settings > Date & time. When you
connect Claude, what you write to it, and the files and folders Claude reads
for you, are sent to Anthropic with your own API key and handled under your
agreement with Anthropic and its [privacy policy](https://www.anthropic.com/legal/privacy).
To look for updates, an installed FoddiOS downloads a small signed file from
the project's GitHub Releases (github.com, which redirects to GitHub's storage
server release-assets.githubusercontent.com) when it starts and then every six
hours, and then the signed system and bundled-app packages it lists when they
are newer. It sends no data about you or your computer: each request carries only
the file name and the program name "FoddiOS". Like any connection, it shows
GitHub (GitHub, Inc., a Microsoft company in the US) your IP address, handled
under the [GitHub Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement).
The live system from the ISO does not check. A different update server can be
set in `/system/foddios/server`, checks are turned off by writing `off` there,
and an image built with `make UPDATE_URL=` never checks. If you turn on network
discovery (Settings > Network & internet > Devices), the Security Center
downloads CISA's public catalog of known exploited vulnerabilities once a day
and searches the NVD for the makers and programs of your devices: only those
names are sent, never your devices' addresses; like any web request,
CISA's and NIST's servers (US government) see your internet address. This
product uses the NVD API but is not endorsed or certified by the NVD.
The Weather app sends Open-Meteo.com only the names you search for, the
places you save or open, and the area of the map you are looking at (as
coordinates rounded to about a kilometre); it never looks up where you are. Open-Meteo sees your internet address and, by its own
policy, keeps request logs for up to 90 days.

## Security

FoddiOS contains its own, unaudited implementations of cryptography (TLS,
AES, ChaCha20, X25519, P-256, Ed25519 and others). Do not rely on them to
protect real data. Please report vulnerabilities privately, as described in
[SECURITY.md](SECURITY.md).

The source code, including the cryptography, is publicly available.
Publicly available open-source encryption is generally excluded from EU
dual-use export controls (Regulation (EU) 2021/821) and is not subject to the
US Export Administration Regulations (15 CFR 742.15(b); FoddiOS uses only
standard, published algorithms, so no notification under 742.15(b)(2) is
needed). Check your own
country's rules before redistributing it.

## Trademarks

FoddiOS is an independent project. It is not affiliated with, endorsed or
sponsored by Anthropic, PBC or Microsoft Corporation. Claude and Anthropic
are trademarks of Anthropic, PBC. Windows is a trademark of the Microsoft
group of companies. Other names are trademarks of their owners and are used
only to describe compatibility.

## Disclaimer

FoddiOS is an experimental learning project. The code can and will have bugs,
it may lose data, and it is not meant for computers or disks you care about.
It is provided "as is", without warranty of any kind, and I take no
responsibility for any damage or loss that comes from using it.

## License

[MIT](LICENSE). Third-party components (bootloader, fonts, icons) keep their own
licenses, listed in [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md); every ISO and
update package carries their notices in `NOTICES.txt`.
