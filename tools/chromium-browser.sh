#!/bin/sh
# Fetches a pinned build of the Chromium browser for Windows x64 (chrome.exe,
# the open-source browser, not Google Chrome), as the Chromium project
# publishes it in its continuous "snapshots" bucket, for the winrun test
# (make test-winapps, ADR-0133). The zip is checked against the SHA-256
# recorded when it was pinned; the files stay unmodified. The test programs
# in the zip (interactive_ui_tests.exe) are left out, and so are Microsoft's
# D3DCompiler_47.dll and dxcompiler.dll, which the test does not need. Nothing fetched here
# is stored in the repository or put on the FoddiOS image: it goes only
# onto the test disk.
#
#   tools/chromium-browser.sh OUTDIR
set -eu

out=${1:?usage: tools/chromium-browser.sh OUTDIR}
REVISION=1781464
LICENSE_SHA256=368cca1106be99d39ecd32a38d8305585d802a475effb66380b91ffc9bcf709b
SHA256=4a3def15007e3292c62db91484ead17afd1b26e2a2f0f423073c034ca147189e
URL=https://commondatastorage.googleapis.com/chromium-browser-snapshots/Win_x64/$REVISION/chrome-win.zip
zip=$out/chrome-win-$REVISION.zip

mkdir -p "$out"
if [ ! -f "$zip" ] || [ "$(sha256sum "$zip" | cut -d' ' -f1)" != "$SHA256" ]; then
    curl -fsSL -o "$zip.part" "$URL"
    mv "$zip.part" "$zip"
fi
got=$(sha256sum "$zip" | cut -d' ' -f1)
if [ "$got" != "$SHA256" ]; then
    echo "chromium-browser: chrome-win.zip of r$REVISION is $got, pinned $SHA256" >&2
    exit 1
fi
rm -rf "$out/chrome-win"
python3 -c "
import sys, zipfile
z = zipfile.ZipFile(sys.argv[1])
z.extractall(sys.argv[2], [n for n in z.namelist() if not n.endswith('_tests.exe')
                             and n.rsplit('/', 1)[-1] not in ('D3DCompiler_47.dll', 'dxcompiler.dll')])
" "$zip" "$out"
# Chromium's own BSD-3-Clause licence goes next to the program on the test
# disk; the notices of the libraries it bundles are in Chromium's credits
# (chrome://credits).
curl -fsSL -o "$out/chrome-win/LICENSE.txt" \
    "https://raw.githubusercontent.com/chromium/chromium/837a64489f8e4cfae2bd43a7aa401dcd9fe0aa1f/LICENSE"
got=$(sha256sum "$out/chrome-win/LICENSE.txt" | cut -d' ' -f1)
if [ "$got" != "$LICENSE_SHA256" ]; then
    echo "chromium-browser: Chromium's LICENSE is $got, pinned $LICENSE_SHA256" >&2
    exit 1
fi
echo "==> $out/chrome-win (Chromium r$REVISION)"
