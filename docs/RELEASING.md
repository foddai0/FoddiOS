# Publishing FoddiOS updates

Installed FoddiOS systems update themselves (ADR-0018): every six hours
`updated` fetches `<server>/manifest`, and when it names a newer build it
downloads the package, checks its size, SHA-256 and the Ed25519 signature of
the manifest, installs it into the spare system slot and restarts into it at
night. A version that does not start is rolled back automatically.

FoddiOS trusts the signature, not the server: any static HTTPS host works
(a web server, an object store, Vercel, GitHub Pages...).

## The server address

The address is one line, `https://host[:port]/path`, without a trailing `/`.
FoddiOS looks for it in this order:

1. `/system/foddios/server` on the installed system (the boot partition),
   to point one machine somewhere else;
2. `/boot/update-server`, built into the image with `make UPDATE_URL=...`.
   Every update carries it, so it can be changed by publishing an update
   built with a new address.

Without either, installed systems do not check for updates (Settings >
Updates says "No update server is set").

## Making a release

1. Prepare the release as ADR-0022 describes: on `develop`, set the version
   (for example `0.2.0-dev` → `0.2.0`) in `VERSION`, `kernel/Cargo.toml` and
   `libfoddi::VERSION` (`make lint` checks they agree), date its
   `CHANGELOG.md` section, merge `develop` into `main` and tag `vX.Y.Z`.
   Build the release from that commit on `main`. The build number is the
   commit time, so every new commit is newer than the last; the update
   service shows at most 8 characters of an update's version name, so keep
   release names short (`0.2.0`, `0.10.1`).
2. Build and sign, with the release key's private half (never commit it):

   ```sh
   make release UPDATE_URL=https://updates.example.org/stable RELEASE_KEY=/path/to/release-update.key
   ```

   `tools/release.py` refuses a key that does not match
   `tools/keys/release-update.pub`, the public key built into FoddiOS.
3. Upload the contents of `build/release/stable/` (`manifest` and
   `initrd-<build>.tar`) to the folder the address names, replacing the old
   `manifest`. Upload the new package first and the manifest last, so a
   machine never sees a manifest whose package is missing. Old packages can
   be deleted once the new manifest is up.
4. `build/release/foddios.iso` is the matching installation image, with the
   same built-in address.

### On Vercel

Vercel serves a folder of static files over HTTPS on a domain of your
choice:

```sh
npx vercel deploy build/release --prod
```

Then in the Vercel project settings add the domain (for example
`updates.example.org`) and follow the DNS records Vercel shows. The update
address is then `https://updates.example.org/stable`.

## Publishing the ISO on GitHub Releases

The ISO people download is a release build (ADR-0050): it starts none of
the boot checks, so it never writes test files to their disk.

1. From the tagged commit on `main`:

   ```sh
   make release-iso    # build/release/foddios-X.Y.Z-x86_64.iso and .sha256
   make test-release   # boots it in BIOS and UEFI: desktop up, no checks, disk untouched
   ```

2. Create the release for tag `vX.Y.Z` on GitHub, titled `FoddiOS X.Y.Z`,
   with that version's `CHANGELOG.md` section as its notes and how to try
   it (QEMU and VirtualBox, see `docs/BUILDING.md`) and the warning that it
   is experimental and provided as is, without warranty (see the README
   disclaimer), ending with the README's "Trademarks" paragraph. Do not mark
   it as a pre-release: GitHub's "latest
   release" skips pre-releases, and the website links there. Attach `foddios-X.Y.Z-x86_64.iso`, its `.sha256`, and
   `build/initrd/notices.txt` as `NOTICES.txt` (the licences of the
   third-party parts, also inside the ISO).
3. The website's download button reads the newest release from the GitHub
   API and links to `https://github.com/foddai0/foddios/releases/latest`,
   so nothing needs to change there.

## Testing locally

`make test-install` runs the whole path against `tools/nethelper.py`, which
serves `build/updates/` over HTTPS as `https://foddios.test:8449/stable`
(the test image trusts the test key and the test certificate only when the
kernel command line has `updatetest`): a tampered manifest is refused, the
real update is downloaded and installed into slot B, the machine restarts
into it, the trial boot is confirmed, and Settings > Updates checks again.
