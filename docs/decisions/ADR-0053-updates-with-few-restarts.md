# ADR-0053: Updates with as few restarts as possible

- Status: accepted (2026-12-17); first part implemented 2026-12-18 (see "Implementation"). Valerio dislikes restarts forced by updates. He asked that FoddiOS update without a restart wherever it can, and restart only for large changes, always with the user's consent (ADR-0077).

## Context
A FoddiOS update is a whole system image (ADR-0018) that takes effect at the next boot of the other slot, and bundled apps already update on their own (ADR-0052). FoddiOS is a microkernel: drivers, the filesystem, the network stack, the display server and every service are ordinary processes that `init` starts and restarts when they exit (M8), and `proc_spawn_image` (ADR-0052) can start a program from an image that is not in the initrd. So most of an update can be applied by restarting processes, not the machine.

## Decision
Every change in an update belongs to one of three classes, and Settings > Updates says which one applies ("No restart needed", "Apps restart", "Restart needed"):

1. **Apps** (`apps/`, ADR-0052): replaced live. A running app keeps running on its old copy; the next start uses the new one. The app is told an update is ready so it can offer "Reopen" (state such as open tabs is the app's to save).
2. **Restartable services**: user-space programs whose clients reconnect after a restart without losing work. `init` keeps a table of them with a `restartable` mark. An update that changes only apps and restartable services is applied live: `updated` stores the new programs on the boot partition and asks `init` (a new request on its supervisor endpoint, through the system capability) to restart each one from its new image, one at a time, waiting for it to report ready, and to put back the old image if the new one does not start. The capabilities that clients hold stay valid because `init` owns the endpoints and gives them again to the new process. Services that hold live state (open files in `fat`, TCP connections in `netd`, windows in `display`) become restartable only once they can hand their state over: the old process writes it to a memory object, the new one reads it (a protocol per service, added service by service).
3. **The kernel, the boot chain, `init` and services without state handoff**: need a restart. As now, the new image goes into the spare slot and the user restarts when it suits them (or at night, if they turned that on).

### How the class is found
The release (`tools/release.py`) lists every member of the new image with its SHA-256 in the signed manifest (`member <name> <size> <sha256>`). `updated` compares them with the running image (`/boot/.initrd.tar`): the class of the update is the highest class of any changed member. A release whose only changes are apps and restartable services is applied live **and** written into the spare slot, which becomes the default at the next restart, whenever that happens; the trial-boot rules of ADR-0018 still guard it.

### Implementation (2026-12-18)
- **How the class is found, as built.** `updated` installs the new image into the spare slot as before, then compares its members with the running slot's image on the boot partition (`/foddios/<slot>/initrd.tar`): sizes first, SHA-256 when the sizes match (`userland/servers/updated/src/live.rs`). This needs no `member` lines in the manifest, so the manifest format is unchanged; the lines can still come later, to tell the class before the download.
- **Apps** are the app registry's programs (ADR-0054, every `app.txt` with an icon) and the bundled apps. A changed app is copied to `/system/foddios/apps/<id>/<build>.elf` like a bundled app's own update (ADR-0052), and the shell starts the newest copy of any app. `/system/foddios/apps/live.txt` lists them, so the system that carries them removes the copies at its first start.
- **Restartable services** are listed in `libfoddi::supervisor::RESTARTABLE`: `timed`, `healthd` and `securityd` for now. init has a supervisor endpoint; only `updated` holds a capability to it. `RESTART_SERVICE` ends the service, starts the new image with the same capabilities and arguments, and keeps it if it still runs half a second later; otherwise init starts the previous image again. A service restarted this way keeps its new image when it later crashes and is restarted.
- The shell now starts the installed copy of any registry app, system apps included (before: bundled apps only). Like ADR-0052, it does not check the copy again at start, so it is as trustworthy as the boot partition.
- `updated`, which already writes the spare slot, can now also replace the restartable services at once; init accepts the request only from `updated`'s badge.
- **The version line** is information only: an update that changes nothing else is applied live too.
- When everything changed is an app or a restartable service, the update is applied at once, Settings > Updates says "Updated to FoddiOS x without a restart", checks go on, and the night restart does not run for it. Otherwise the update waits in the spare slot as before ("restart to use it").
- `make test-install`: the test release changes `about` and `timed`; the installed system applies both live (init restarts `timed` from the new image) and the next boot removes the copy of `about`.

### Later
- Kernel live patching (replacing kernel functions in a running system) is a research idea, not planned: the kernel is small and changes rarely, and a wrong patch can corrupt the whole machine.
- Restarting a whole subsystem (network, storage) while the desktop shows a short notice, for services that cannot hand state over.

## Alternatives
- **Restart for every system update** (what many desktop systems do for most updates): simple, but it is the complaint this ADR answers.
- **Live updates of everything with state transfer from the start**: too much at once; state handoff is added per service where it pays.

## Consequences
- Most updates (apps, Settings, Files, the shell's own apps, drivers without state) need no restart.
- `make test-install` grows a case where an update changes only a restartable service and the system applies it without restarting.
- The manifest gains `member` lines; older systems ignore them.
