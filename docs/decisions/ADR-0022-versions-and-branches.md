# ADR-0022: Versions, release branches and the local merge gate

## Context

Several work streams merge into `main` every day, and nothing marks which state of `main` is a
usable system. Valerio asked for versions ("0.2.1", 1.0.0 when the project goes public) and
decided not to pay for GitHub Actions: on the free plan the workflow stopped running, and every
push produced a failed run and an email.

## Decision

- **Semantic versioning.** The version is in the `VERSION` file at the top of the repository,
  mirrored in `kernel/Cargo.toml` (the boot banner) and `libfoddi::VERSION` (About, Settings);
  `make lint` checks that the three agree. The current development state is `0.2.0-dev`. Minor
  versions (0.2.0, 0.3.0) mark a batch of features that is stable together; patch versions
  (0.2.1) fix a release; 1.0.0 is the first public release.
- **Two long-lived branches.** `develop` receives every feature pull request. `main` only
  receives release merges from `develop`; each release merge is tagged `vX.Y.Z` and its
  changelog section dated. Milestone tags (`mN`) continue on the commit where the milestone
  lands in `develop`.
- **`CHANGELOG.md`** (Keep a Changelog): each pull request adds its line under "Unreleased".
- **Local merge gate.** A pull request is merged when `tools/local-gate.sh` (`make lint` and the
  full `make test`, BIOS and UEFI) passed on its exact head commit, and the pull request says so.
  The GitHub workflow runs only when started by hand (`workflow_dispatch`).

## Alternatives

- Release branches per version (`release/0.2`): useful once old versions need fixes; not yet.
- Paying for Actions minutes, or a self-hosted runner on Valerio's computer: he declined the
  first; the second would need software installed on his machine.

## Consequences

- No automatic check stands between a careless push and `develop`: the gate depends on every
  contributor running it. The pre-push hook (`tools/pre-push`) still runs `make lint`.
- Releases to `main` are deliberate steps; until the first release from `develop`, `main`
  stays at the state where `develop` was created (0.1.0).
