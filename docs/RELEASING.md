# Publishing FoddiOS updates

Installed FoddiOS systems update themselves (ADR-0018): every six hours
`updated` fetches `<server>/manifest`, and when it names a newer build it
downloads the package, checks its size, SHA-256 and the Ed25519 signature of
the manifest, installs it into the spare system slot; the user restarts into it from
Settings > Updates (servers can turn on a restart at night there). A version that does not start is rolled back automatically.

FoddiOS trusts the signature, not the server: any static HTTPS host works
(a web server, an object store, Vercel, GitHub Pages...).

## The server address

The address is one line, `https://host[:port]/path`, without a trailing `/`.
FoddiOS looks for it in this order:

1. `/system/foddios/server` on the installed system (the boot partition),
   to point one machine somewhere else;
2. `/boot/update-server`, built into the image. By default (ADR-0077) it is
   `https://github.com/foddai0/foddios/releases/latest/download`, the
   newest GitHub Release; `make UPDATE_URL=...` builds another one in, and
   `make UPDATE_URL=` none. Every update carries it, so it can be changed
   by publishing an update built with a new address.

Without either, installed systems do not check for updates (Settings >
Updates says "No update server is set"). FoddiOS follows up to five HTTPS
redirects for each file, so the address may point at a server that
redirects to where the files are stored. Each check is a plain HTTPS GET
with the User-Agent `FoddiOS` and no identifier of the machine; the hosts on
the way see its IP address (see Privacy in README.md). Writing `off` to
`/system/foddios/server` stops all update checks on that machine.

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

### Bundled apps

`make release` also writes `app-<id>-<build>.elf` for every bundled app
(`apps/*/app.txt`, ADR-0052) and lists it in the manifest; upload those
files too. To update only an app, raise its `version` in `apps/<id>/app.txt`,
build, and sign a manifest that keeps the current system:

```sh
tools/release.py build/initrd.tar /path/to/release-update.key build/release/stable \
  --check-key tools/keys/release-update.pub --keep-system <the published manifest> \
  --app browser=userland/target/x86_64-unknown-none/release/browser:1.0.1 --app-build $(date +%s)
```

Publish it as a new release with the new manifest, the app file and the
current system package again (GitHub's `latest/download` only serves the
newest release's files).

### On GitHub Releases (the default address)

Attach `build/release/stable/manifest` and `build/release/stable/initrd-<build>.tar`
as assets of the GitHub Release `vX.Y.Z`, next to the ISO, and publish it as
a normal release, not a pre-release: GitHub's `releases/latest` skips
pre-releases and drafts, so those never reach installed machines. Upload
both files before publishing the release, so the manifest and its package
appear together.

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
   disclaimer), that Secure Boot must be off, that turning it
   off lowers the protection of another system on the computer and can make
   Windows ask for the BitLocker recovery key (ADR-0099), and, until it has been
   tried on a real computer, that installing next to another system was tested
   on virtual disks only (ADR-0098), ending with the README's "Trademarks" paragraph. Do not mark
   it as a pre-release: GitHub's "latest
   release" skips pre-releases, and the website links there. Attach `foddios-X.Y.Z-x86_64.iso`, its `.sha256`, and
   `build/initrd/notices.txt` as `NOTICES.txt` (the licences of the
   third-party parts, also inside the ISO).
3. The website's download button reads the newest release from the GitHub
   API and links to `https://github.com/foddai0/foddios/releases/latest`,
   so nothing needs to change there.

### Signing files built on another machine

The build is not byte for byte the same on every machine (paths and tool
versions end up in the programs), so sign the files that will be uploaded,
not a copy built elsewhere. When the release key and the upload are on
different machines, build on the uploading one, rebuild its package from
`build/initrd.tar` the way `tools/release.py` does (it rewrites the tar), and
send the sizes and SHA-256 sums of the package and of each `app-*.elf` to the
machine with the key, which signs a manifest over them; check the signature
against `tools/keys/release-update.pub` before uploading. 1.2.0 was made this
way.

## Checking the real path

`tools/real-update-check.sh [FROM-TAG]` installs a published release's ISO
(default `v1.0.0`) on an empty virtual disk, puts a file on its data
partition, boots it with a network that reaches the internet, waits until it
has downloaded and installed the latest GitHub Release into slot b, restarts
into it and checks that the new version confirms its trial boot and that the
file is still there. It uses the real published files, so it needs a direct
internet connection from QEMU (no proxy). Run it from `FROM-TAG` = the
previous release after publishing a release. Before a release becomes the
latest, attach its files to a pre-release `vX.Y.Z` and run the check with
`SERVER=https://github.com/foddai0/foddios/releases/download/vX.Y.Z` from the
previous release: the installed system is pointed at the pre-release's files,
which installed machines do not see yet. It passed from 1.0.0 to
1.1.0 on 2026-12-24.

## Testing locally

`make test-install` runs the whole path against `tools/nethelper.py`, which
serves `build/updates/` over HTTPS as `https://foddios.test:8449/stable`
(the test image trusts the test key and the test certificate only when the
kernel command line has `updatetest`): a tampered manifest is refused, the
real update is downloaded and installed into slot B, the machine restarts
into it, the trial boot is confirmed, and Settings > Updates checks again.
