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

## Disclaimer

FoddiOS is an experimental learning project. The code can and will have bugs,
it may lose data, and it is not meant for computers or disks you care about.
It is provided "as is", without warranty of any kind, and I take no
responsibility for any damage or loss that comes from using it.

## License

[MIT](LICENSE). Third-party components (bootloader, fonts, icons) keep their own
licenses, listed in [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md).
