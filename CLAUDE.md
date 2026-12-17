# Working rules for FoddiOS

These rules apply to every contributor, human or AI.

## Languages
- **Chat with Valerio: always in Italian.**
- **Everything in the repository is in English**: documentation, code comments, commit messages, PR titles and descriptions, ADRs, log and panic messages. The project will be open source.
- **The OS user interface is bilingual: English (default) and Italian.** User-visible strings are never hard-coded; they go through the localization catalogs in `locale/` (from milestone M10).

## Project rules
- Everything is written from scratch: no code from Linux, BSD, Minix, SerenityOS, Redox or other kernels. Study specs and papers, do not copy code.
- Read `VISION.md`, `ARCHITECTURE.md` and `ROADMAP.md` before starting work. `ROADMAP.md` is the one roadmap of the project: every milestone has an area (Core, Desktop, AI, Windows, Server/NAS, VM) and a status. Whenever it changes (a milestone added, moved or finished), update the website's `/roadmap` page (`foddai0/foddios-website`, `src/content/roadmap.ts`) the same day so the two match. Important decisions go into `docs/decisions/ADR-xxxx-*.md`.
- Pull requests target `develop`; `main` only gets release merges, tagged `vX.Y.Z` (ADR-0022, CONTRIBUTING.md). Add a `CHANGELOG.md` line under "Unreleased".
- One milestone at a time, on a branch `mN-name`, merged through a PR once `make lint` and the full `make test` (BIOS and UEFI) pass locally on the PR's head commit (`tools/local-gate.sh`; GitHub Actions no longer runs on push, see CONTRIBUTING.md). Tag `mN` after merge.
- Every milestone extends `make test` so the local gate checks the new behaviour by booting the ISO in QEMU.
- `unsafe` blocks need a `// SAFETY:` comment explaining why they are sound.
- `make lint` (rustfmt + clippy with `-D warnings` on the kernel and userland workspaces) must pass.
- **Verify before pushing.** CI on GitHub runs only by hand now (free plan), so nothing else catches a broken commit. Before each `git push`, `make lint` and the full `make test` (BIOS and UEFI) must pass locally on the exact commit being pushed. Push work in progress only when it passes too; otherwise keep it in local commits. `tools/pre-push` (install with `ln -s ../../tools/pre-push .git/hooks/pre-push`) runs `make lint` and refuses the push if it fails.

## Working in short sessions
- Work in small steps and commit + push often, so the next session can resume from the repository alone.
- Keep `docs/STATUS.md` up to date: current milestone, what is done, what is next, open problems.
- Stop at natural checkpoints (end of a step or milestone) instead of starting large new work late in a session.
