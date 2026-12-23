# Running the merge gate on a Windows PC

The merge gate (CONTRIBUTING.md, "The merge gate is local") is `make lint` plus the full `make test`
(BIOS and UEFI) on the exact commit being pushed or merged. On Linux with the packages from
`docs/BUILDING.md`, run `tools/local-gate.sh`. On Windows, or on any machine with Docker but without
those packages, run it in the pinned container instead:

```sh
tools/docker-gate.sh            # checks HEAD
tools/docker-gate.sh my-branch  # or any branch, tag or commit
```

Run it from Git Bash in the repository. It needs only Docker Desktop (WSL 2 backend) and Git.

## What it does

1. Builds the `foddios-build` image from `tools/docker/Dockerfile` (cached after the first run).
2. Mounts this repository's `.git` read-only and clones the commit into the Docker volume
   `foddios-gate-work`. The working tree is never read or written, so:
   - uncommitted changes are not checked (it says so): commit first;
   - line endings are Linux ones even with `core.autocrlf=true`;
   - several GB of build output stay inside Docker, not in a synced folder (OneDrive).
3. Runs `tools/check-private.sh` on the host (ADR-0043), then in the container `make lint`,
   `make test-deps` (everything the tests boot) and `make test-host`.
4. Runs the parts of `make test` side by side, each in its own container with its own copy of
   the tree and its own network ports: each `test-boot-*` part (desktop, devices, online, health,
   virtual machines) with BIOS and with UEFI, and every other target the commit's `make test` recipe runs after `test-host` (today `test-install`,
   `test-install-disks`, `test-nics`, `test-r710`, `test-vmx`...). The list is read from that recipe, so a
   part added there is gated too, with the same commands `make test` runs one after the other.
5. The last line names the commit and the minutes taken: paste it into the pull request. When a
   part fails, its last lines are printed and the full logs stay in a temporary folder.

`FODDIOS_GATE_PARALLEL=0` runs `tools/local-gate.sh` in one container instead (one part after
the other), and so does a commit whose Makefile has no `test-deps` target yet.

The volumes `foddios-gate-work`, `foddios-gate-cargo` and `foddios-gate-rustup` keep the Rust
toolchain, cargo downloads, the cargo `target/` dirs and the Limine build between runs, so later
runs skip most of the compilation. Everything else is cleaned (`git clean`) before each run.

Options (environment variables): `TEST_FW=bios` or `TEST_FW=uefi` runs one firmware only (for
quick checks; the gate itself needs both), `FODDIOS_GATE_VOLUME=name` uses other volumes, so two
gates can run at the same time.

## From another session (Remote Control)

Sessions in the cloud run the gate on the maintainer's PC when it is online (see the workspace
`CLAUDE.md`, "Where work runs"):

1. In the PC's `foddios` clone: `git fetch origin` and `git switch <branch>` (or pass
   `origin/<branch>` to the script without switching).
2. Run `tools/docker-gate.sh origin/<branch>` in the background, output to a log outside the
   OneDrive folder, for example `%TEMP%`.
3. When it passes, push from the PC or from the cloud session; both use the same branch.

Do not start two gates on the same volumes at once.

## KVM

By default the gate emulates the CPU (TCG), as the cloud machines do. With `FODDIOS_GATE_KVM=1`,
when the container can use `/dev/kvm`, the script passes it in and sets `QEMU_ACCEL=kvm`, so
`tools/qemu-test.sh` runs the guests on the CPU's own virtualization instead. The commit under
test must contain the `QEMU_ACCEL` support in `tools/qemu-test.sh`; older commits still run with
TCG.

KVM is not the default: the gate should give the verdict the cloud gives, and on an AMD host the
first boot of the system installed on the emulated R710 shows nothing under KVM
(`docs/BACKLOG.md` H6, so `QEMU_R710` always stays on TCG). Use KVM to look for timing races.

Tests that stop the guest early must give it time to finish what it writes to its disk: the
crash test waits 5 s (`QEMU_SETTLE=5`) after its last expected line, because the journal line
of the crash reached the disk too late under load, with KVM and with TCG.

Docker Desktop's VM has nested virtualization on Windows 11 (the CPU flags show `svm` or `vmx`),
but it does not load the KVM module at start. After each restart of Docker Desktop or Windows,
load it once (it changes nothing in Windows and is gone at the next
restart):

```sh
MSYS_NO_PATHCONV=1 docker run --rm --privileged --pid=host ubuntu:24.04 \
    nsenter -t 1 -m -- modprobe kvm_amd    # kvm_intel on an Intel CPU
```

This is a privileged container with root access to Docker Desktop's VM: run only this
command with it. The script says on its first line whether QEMU runs with KVM.

## Notes

- More CPUs or memory for Docker do not help on the maintainer's PC: it already sees all 24 threads
  and 32 GB.
- Times measured: see the table below; update it when the test suite grows a lot.

| Machine | Full gate (warm caches) |
|---|---|
| Cloud session, 4 vCPU Xeon 2.1 GHz, 15 GB | 35–90 min |
| Desktop PC, 12 cores / 24 threads, 64 GB (Docker: 24 CPUs, 32 GB), TCG | 31 min |
| Same PC, KVM | 27 min |
| Same PC, KVM, parts side by side | 13 min |
| Same PC, TCG, parts side by side (default, with `test-r710`) | 20 min |

With cold caches, lint and the full build take about 4 minutes on the PC. The boot tests mostly
wait for the guest's output, so KVM alone saves only a few minutes; running the parts side by
side cuts the time by more than half.
