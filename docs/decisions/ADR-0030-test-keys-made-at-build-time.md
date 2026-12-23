# ADR-0030: Test keys are made at build time

## Context

Before the repository goes public, Valerio asked that it hold no key of any
kind, test keys included. The tests used private keys committed on purpose:
the TLS certificates of the local test server (`tools/tls-test`, a test root,
an intermediate and two server keys) and the Ed25519 test update key
(`tools/keys/test-update.key`). They opened nothing real, but secret scanners
flag them and they look like leaked keys.

## Decision

- `tools/mktestkeys.sh <dir>` makes all of them with `openssl`: the same
  certificate chain as before and an Ed25519 key pair. The Makefile runs it
  once into `build/test-keys` (target `test-keys`), before anything that
  builds them in: the userland, `make lint`, the host tests and the boot tests.
- Programs that trust the test root (`net-check`, `claude-d`, `updated`, the
  browser, the TLS and Claude host tests) include `build/test-keys/root.der`.
  `foddi_update::TEST_KEY` is read from `build/test-keys/test-update.pub`
  at compile time. `tools/nethelper.py` serves the certificates from there.
- The keys never leave the build machine. The only key file left in the
  repository is `tools/keys/release-update.pub`, a public key.
- The history was rewritten once to drop the old key files from every commit.
  GitHub keeps the head of every pull request as a read-only ref
  (`refs/pull/N/head`) that the owner cannot delete: the heads of PRs 16 to
  55 still hold the old test keys (checked on 2026-12-17). They are test keys
  for `foddios.test` and `updatetest` only and open nothing real; GitHub
  Support can remove those refs on request if wanted.

## Consequences

- Each build machine has its own test root and test update key. An image
  built on one machine trusts that machine's test root and test key: the
  root only for hosts under the reserved `.test` domain (the boot tests'
  servers; llmd and winrun), the key only with `updatetest` on the kernel
  command line.
- Release builds (`FODDIOS_RELEASE` set, `make release`) carry neither (LEG5,
  2026-12-23): `foddi_tls::x509::TEST_ROOT` is empty there, so a connection
  that would need the test root is refused, and `foddi_update::trusted_keys`
  returns only the release key even with `updatetest` (`TEST_KEY` is all
  zeros there and never used). Every program takes the test root from
  `foddi_tls::x509::TEST_ROOT` instead of including the file itself.
  `make test-host` also runs those two crates' `release_trust` tests built as
  for a release, and `make test-release` checks with
  `tools/release-trust-check.py` that no file of the release initrd holds the
  bytes of the test root or of the test update key; `make test` runs the
  same script with `--expect` on the test initrd, which must carry both, so
  the search is shown to find them. That replaces the planned
  check of a refused TLS connection to the test server: a release image runs
  nothing that would connect to it, and the byte check covers every program,
  not only one connection.
- `make distclean` (or removing `build/`) makes new keys at the next build.
- Building needs `openssl`, which the tests already needed.
