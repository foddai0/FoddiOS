# Contributing to FoddiOS

Thanks for your interest! FoddiOS is a personal learning project, and anyone is
welcome to take part.

## Ways to help

- **Try it** in QEMU or VirtualBox and tell us what breaks.
- **Open an issue** for a bug (what you did, what you expected, what happened,
  a screenshot or the serial log if you have one) or for an idea.
- **Send a pull request** with a fix, a feature, a translation or better docs.

For larger changes, open an issue first so we can agree on the direction.

## Ground rules

Read `CLAUDE.md` (working rules), `VISION.md`, `ARCHITECTURE.md` and `ROADMAP.md` first. In short:

- **From scratch.** No code copied from Linux, BSD, Minix, SerenityOS, Redox or
  other kernels and operating systems. Read specifications and papers, then
  write your own. Third-party components must be listed in
  [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md) with their license.
- **English in the repository**: code, comments, commit messages, docs and PRs.
- **Bilingual UI**: user-visible strings go through the catalogs in `locale/`
  (`en.txt` and `it.txt`), never hard-coded.
- **No advertising, no hidden connections** (ADR-0066): no string in
  `locale/` may advertise, upsell or press the user, and the system may not
  contact an internet host that is not listed, with its service and when it
  is contacted, in `tools/respect/outbound-hosts.txt`. `make lint` runs
  `tools/check-respect.sh`, which checks the catalogs against the reviewed
  phrases in `tools/respect/promo-words.txt` and looks for host names in the
  string literals of the system's code (it sees only names written in the
  code: add hosts reached by a redirect or named by a server by hand). A new host gets a line in the list
  in the same pull request; a phrase leaves the word list only when an
  honest string needs it and the pull request says why.
- **`unsafe` needs a reason**: every `unsafe` block has a `// SAFETY:` comment
  explaining why it is sound.
- **Big decisions get an ADR** in `docs/decisions/ADR-xxxx-*.md`.
- **New behaviour extends `make test`**, so the boot tests check it.
- AI-assisted contributions are welcome (that is how FoddiOS itself is built),
  but you are responsible for what you submit.

## Branches and versions (ADR-0022)

- Open pull requests against **`develop`**. `main` only receives release merges from `develop`,
  tagged `vX.Y.Z`.
- The version lives in `VERSION` (now `1.0.0`), mirrored in `kernel/Cargo.toml` and
  `libfoddi::VERSION`; `make lint` checks they agree.
- Add a line for your change under "Unreleased" in `CHANGELOG.md`.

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
lld, nasm, the MinGW cross compilers for the Windows test programs, and flex, bison, bc,
libelf-dev, libssl-dev and cpio for the Linux guest of the virtual machine test). A full run takes about
35–45 minutes. On Windows, or anywhere with only Docker, run `tools/docker-gate.sh` instead
(docs/LOCAL-GATE.md).

`tools/pre-push` (install with `ln -s ../../tools/pre-push .git/hooks/pre-push`) runs
`make lint` before every push.

## License

By contributing, you agree that your contribution is licensed under the
project's [MIT license](LICENSE).
