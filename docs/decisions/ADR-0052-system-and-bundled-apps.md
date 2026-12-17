# ADR-0052: The system and the bundled apps

- Status: accepted (2026-12-17). Valerio asked whether apps such as Calendar and Mail are part of the operating system or separate programs that update on their own, and wants the apps kept apart from the start so they can later move to a repository of their own, with an app marketplace further on.

## Context
Every program is in the initrd, which is the system image: a fix to the browser needs a full system update (ADR-0018). Calendar, Mail, Terminal and more apps are coming. The kernel starts programs only from the initrd (`proc_spawn` by name).

## Decision
As Windows and macOS do, FoddiOS has two kinds of software:

- **The system**: kernel, drivers, servers, the shell (desktop, taskbar, lock screen), Settings, Files, the installer, Welcome, About, Task Manager, Disk Manager and the Claude app (it is tied to `claude-d`, Ctrl+Space and Settings). It is one image with one version and updates as a whole into the A/B slots (ADR-0018, ADR-0051). Its programs stay in `userland/`.
- **Bundled apps**: Browser now; Calendar, Mail, Terminal and later apps as they come. They come preinstalled in the system image, but each has its own id, version and package and updates on its own, without a system update. Their code moves to a top-level `apps/` folder, one folder per app with an `app.txt` (id, name, version), depending only on the public app libraries (`libfoddi`, `foddi-gfx`, `foddi-locale` and the other `libc/` crates).

### Packages and updates
- An app package is the app's program (one ELF file) plus its catalog strings. The release manifest (ADR-0018) gains one line per bundled app, `app <id> <version> <build> <file> <size> <sha256>`, inside the signed part; older systems ignore unknown lines, so the format stays `foddios-update 1`.
- `updated` compares each app with the copy built into the running system and with the one already installed, downloads newer ones (same redirects and checks as the system package), verifies size and SHA-256 and installs them as `/system/foddios/apps/<id>/<build>.elf`, keeping the previous one until the new one has started once.
- The shell starts the newest copy: an installed app newer than the built-in one is loaded from the boot partition and started through a new system call that spawns a program from a memory object (the caller still grants every capability, so this gives no more power than starting it from the initrd). A system update that brings a newer built-in copy makes the installed one obsolete, and `updated` removes it.
- Settings > Updates lists the bundled apps with their versions.

### Repository
For now bundled apps stay in `foddai0/foddios` under `apps/`, so a change to an app library and its users lands in one pull request while those libraries are still moving. They move to a repository of their own (for example `foddai0/foddios-apps`) once the app libraries have a stable, versioned interface; that repository then publishes the app packages and the system release picks them up. An app marketplace (third-party apps, their own signing keys and review) comes after that, and both are on the roadmap.

## Alternatives
- **Everything in the system image**: simplest, but a one-line app fix waits for a full system release and restart.
- **A separate repository now**: every change to `libfoddi` or `foddi-gfx` would need two coordinated pull requests and versioned crates before the interface is ready.
- **Apps as their own filesystem images or a package manager with dependencies**: more than one ELF per app does not need yet.

## Consequences
- The system image keeps a working copy of every bundled app, so a broken app update or an empty boot partition never leaves the user without it.
- App updates are signed by the same release key as the system until the marketplace brings per-publisher keys.
- Implementation steps: move the browser to `apps/browser` with `app.txt`; the spawn-from-memory system call; `app` lines in `tools/release.py` and `libc/update`; app installation in `updated`; the shell's choice of copy; Settings > Updates list; `make test-install` updates one app without a system update.
