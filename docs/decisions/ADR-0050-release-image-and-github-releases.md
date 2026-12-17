# ADR-0050: Release image and downloads from GitHub Releases

## Context

Valerio wants FoddiOS to be seen by developers (r/osdev, OSDev.org, Hacker
News), which needs an ISO anyone can download, with a version in its name so
the latest is easy to tell apart. Until now `build/foddios.iso` was the
image the boot tests use: at every boot `init` starts the boot checks
(`fs-check` writes, renames and removes files on the disk, the Windows test
programs make `C:\WinTest`, `net-check` contacts test servers, `disk-check`
and `sys-check` exercise disks and processes). That is right for the tests
and wrong for somebody's computer.

## Decision

- **Release builds.** `make release-iso`, `make test-release` and `make release` build the userland with
  `FODDIOS_RELEASE` set; `init` then starts none of the boot checks
  (`fs-check`, `disk-check`, `sys-check`, the boot-time `winrun` programs,
  `net-check`) and prints `init: starting system services (release image)`.
  On a fresh disk `timed` also starts with automatic time off (the NTP
  Pool asks products not to default to the plain pool.ntp.org names; the
  vendor zone is BACKLOG LEG4). Everything else (drivers, servers,
  desktop, apps, the installer) is the same code the tests boot. The flag lives in the initrd, so a system
  installed from the release ISO, and its updates built the same way, stay
  release builds.
- **Release ISO.** `make release-iso` copies the image to
  `build/release/foddios-<version>-x86_64.iso` and writes
  `foddios-<version>-x86_64.iso.sha256`. Every file carries its version.
- **Its test.** `make test-release` boots the release ISO in BIOS and UEFI
  with a copy of the test disk: the desktop must start, no boot check may
  run and no test file may appear on the disk. It is run for every release,
  besides the full `make test`.
- **Where downloads live.** Each tag `vX.Y.Z` gets a GitHub release with the
  ISO and its sum attached. The first one is 1.0.0 (Valerio's choice,
  following ADR-0022: 1.0.0 is the first public release). Releases are not
  marked as pre-releases, because GitHub's "latest release" skips those;
  the notes say instead that FoddiOS is experimental. GitHub keeps every version and marks the newest as
  "Latest"; the website links to
  `https://github.com/foddai0/foddios/releases/latest` and shows the latest
  version it reads from the GitHub API, so a new release needs no website
  deploy.

## Alternatives

- A kernel command line flag (`nochecks`) in the release ISO's
  `limine.conf`: the installer writes its own `limine.conf`, so installed
  systems would run the checks again.
- Leaving the test programs out of the release initrd: `init` would log a
  failed start for each, and the image would differ from the tested one in
  more than one switch.
- Hosting the ISO on the website (Vercel): large files count against its
  bandwidth and every release would need a deploy; GitHub Releases serves
  them for free and keeps old versions.

## Consequences

- The release ISO differs from the tested image by one build switch, which
  `make test-release` covers.
- Publishing a release is a manual step described in `docs/RELEASING.md`.
