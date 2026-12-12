# Contributing to FoddiOS

Read `CLAUDE.md` (working rules), `VISION.md`, `ARCHITECTURE.md` and `ROADMAP.md` first.

## The merge gate is local

The project uses GitHub's free plan and does not spend Actions minutes: the workflow in
`.github/workflows/ci.yml` runs only when started by hand (Actions tab, "Run workflow"), never on
push or on pull requests. Instead, every pull request is merged only after this passed on the
exact commit at its head:

```
tools/local-gate.sh
```

It runs `make lint` (rustfmt and clippy with warnings as errors) and the full `make test` (host
tests, then every boot test under QEMU with BIOS and with UEFI), refuses to run on a tree with
uncommitted changes, and ends with a line naming the commit it checked. Paste that line into the
pull request. If the branch changes afterwards (a merge of `main`, a fix), run it again.

Building needs the packages listed in `docs/BUILDING.md` (QEMU, OVMF, xorriso, mtools, clang,
lld, nasm, the MinGW cross compilers for the Windows test programs). A full run takes about
35–45 minutes.

`tools/pre-push` (install with `ln -s ../../tools/pre-push .git/hooks/pre-push`) runs
`make lint` before every push.
