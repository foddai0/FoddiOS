#!/bin/sh
# Fetches a pinned Chromium content_shell build for Windows x64, as the
# Chromium project publishes it (its continuous "snapshots" bucket), for
# the winrun test (make test-winapps, ADR-0133). The files are checked
# against the SHA-256 recorded when they were pinned and stay unmodified.
# Nothing fetched here is stored in the repository or put on the FoddiOS
# image: they go only onto the test disk.
#
#   tools/chromium.sh OUTDIR
set -eu

out=${1:?usage: tools/chromium.sh OUTDIR}
REVISION=1781464
SHA256=89443835e1c212d772f252a79a03d90077858f344c4d70c7f16ccd5bcee7281e
URL=https://commondatastorage.googleapis.com/chromium-browser-snapshots/Win_x64/$REVISION/content-shell.zip
zip=$out/content-shell-$REVISION.zip

mkdir -p "$out"
if [ ! -f "$zip" ] || [ "$(sha256sum "$zip" | cut -d' ' -f1)" != "$SHA256" ]; then
    curl -fsSL -o "$zip.part" "$URL"
    mv "$zip.part" "$zip"
fi
got=$(sha256sum "$zip" | cut -d' ' -f1)
if [ "$got" != "$SHA256" ]; then
    echo "chromium: content-shell.zip of r$REVISION is $got, pinned $SHA256" >&2
    exit 1
fi
rm -rf "$out/content-shell"
python3 -c "import sys, zipfile; zipfile.ZipFile(sys.argv[1]).extractall(sys.argv[2])" "$zip" "$out"
# Chromium's own BSD-3-Clause licence goes next to the program on the test
# disk; the notices of the libraries it bundles are in Chromium's credits
# (about:credits).
curl -fsSL -o "$out/content-shell/LICENSE.txt" \
    "https://raw.githubusercontent.com/chromium/chromium/837a64489f8e4cfae2bd43a7aa401dcd9fe0aa1f/LICENSE"
echo "==> $out/content-shell (Chromium r$REVISION)"
