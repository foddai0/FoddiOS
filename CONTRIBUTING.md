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

- **From scratch.** No code copied from Linux, BSD, Minix, SerenityOS, Redox or
  other kernels and operating systems. Read specifications and papers, then
  write your own. Third-party components must be listed in
  [docs/THIRD_PARTY.md](docs/THIRD_PARTY.md) with their license.
- **English in the repository**: code, comments, commit messages, docs and PRs.
- **Bilingual UI**: user-visible strings go through the catalogs in `locale/`
  (`en.txt` and `it.txt`), never hard-coded.
- **`unsafe` needs a reason**: every `unsafe` block has a `// SAFETY:` comment
  explaining why it is sound.
- **Big decisions get an ADR** in `docs/decisions/ADR-xxxx-*.md`.
- AI-assisted contributions are welcome (that is how FoddiOS itself is built),
  but you are responsible for what you submit.

## Before opening a pull request

```sh
make lint   # rustfmt + clippy with -D warnings
make test   # boots the ISO in QEMU, BIOS and UEFI
```

Both must pass. If you add behaviour, extend `make test` so CI checks it.
Build requirements are in [docs/BUILDING.md](docs/BUILDING.md).

## License

By contributing, you agree that your contribution is licensed under the
project's [license](LICENSE).
