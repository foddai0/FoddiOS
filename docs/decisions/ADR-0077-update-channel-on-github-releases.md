# ADR-0077: The update channel on GitHub Releases

- Status: accepted (2026-12-17). Valerio wants an installed FoddiOS, for example on his server, to keep updating itself from a fixed internet address, never by reinstalling the ISO. Updates the "Channel" part of ADR-0018.
- Formerly numbered ADR-0051, then ADR-0073 on an unpublished landing branch; renumbered because ADR-0051 is the remote administration decision.

## Context
ADR-0018 gave FoddiOS signed updates into two system slots, fetched from `<base>/manifest`, and left the base address empty unless the image was built with `make UPDATE_URL=...`, because the repository was private and GitHub release downloads needed a token. The repository is now public (ADR-0030) and its releases carry the ISO (ADR-0050). An image built without an address never looks for updates, and the updater followed no HTTP redirects, which every GitHub download goes through.

## Decision
- **One fixed address, built in by default**: `https://github.com/foddai0/foddios/releases/latest/download` is the default `UPDATE_URL` of the Makefile, so every image (release or not) carries it in `/boot/update-server`. `/system/foddios/server` on an installed system still overrides it (a test server, a mirror, a private build), and an empty `UPDATE_URL=` still builds an image that never checks.
- **The release carries the update**: every GitHub Release that is not a pre-release has, as assets, the `manifest` and `initrd-<build>.tar` that `make release` writes, besides the ISO. `releases/latest/download/<file>` always names the newest such release, so the manifest and the package it names come from the same release. Pre-releases are skipped by GitHub's "latest", which keeps test builds away from installed machines.
- **Redirects**: `updated` follows up to five redirects (301, 302, 303, 307, 308) to an absolute `https://` address on any host or to a path on the same host; `http://` and other schemes are refused. GitHub answers `releases/latest/download/<file>` with a redirect to the release and then to its storage host (`release-assets.githubusercontent.com`), whose address carries a long signed query, so a request path may now be up to 2 KiB. The log names hosts and file paths, never the query.
- **What is trusted does not change**: the manifest's Ed25519 signature against the key built into FoddiOS. Any host on the way, GitHub included, can at worst withhold an update, not replace it. The TLS connections use the bundled roots (GitHub's hosts chain to the USERTrust/Sectigo and ISRG roots in `libc/tls/roots`).
- **Turning it off**: `off` as the only word in `/system/foddios/server` stops every check on that machine (Settings > Updates then says no server is set). Each check sends only an HTTPS GET with the User-Agent `FoddiOS`; GitHub sees the machine's IP address, as the README's privacy section and Settings > Updates say.
- **When**: checks as in ADR-0018, at boot once the network is up and every six hours. **Restarting changes** (after Windows users' most common complaint, forced restarts that lose open work): FoddiOS never restarts into an update by itself. The update is installed into the spare slot and Settings > Updates says it is ready ("Restart now"); the user restarts when it suits them, so nothing open is lost. For servers with nobody at the screen, the switch "Restart by itself at night" in Settings > Updates (`UPDATE_AUTO_RESTART`, saved as `night` in `/system/foddios/restart`) turns on ADR-0018's restart between 03:00 and 04:59 local time. It is off by default. The boot tests (`updatetest`) still restart at once.

## Alternatives
- **A domain of Valerio's own (ADR-0018's plan)**: still possible through `/system/foddios/server` or `UPDATE_URL`, but it needs its own hosting and DNS; GitHub already hosts the ISO and keeps every release.
- **The GitHub API (`/repos/.../releases/latest`)**: JSON and rate limits (60 requests an hour per address without a token) for nothing the fixed download path does not give.
- **The project website on Vercel**: would put 20 MiB packages in the website repository and tie updates to website deploys.

## Consequences
- An installed 1.0.0 updates from the first public release on; the release that introduces this must already follow redirects (the release thread waits for it).
- If GitHub changes its download layout or its certificate authorities, machines keep working on the version they have; a release built with a different address (or `/system/foddios/server`) moves them.
- `make test-install` serves the update through two GitHub-style redirects (relative, then absolute to a long signed address) from `tools/nethelper.py`.
