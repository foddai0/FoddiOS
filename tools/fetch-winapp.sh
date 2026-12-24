#!/bin/sh
# Downloads the official installer of a real Windows program, listed with
# its pinned SHA-256 in tools/real-apps/installers.txt, into
# build/real-apps/ (ADR-0113). The file is kept only there and on the test
# disk of `make real-apps-disk`: never in the repository or on an image.
#
#   tools/fetch-winapp.sh NAME...        fetch and check (all when no NAME)
#   tools/fetch-winapp.sh --pin NAME...  fetch and print the sums to pin
#
# A file already in build/real-apps/ with the pinned sum is not fetched
# again. When osslsigncode is installed, the Authenticode signature is
# checked too and its signer printed.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
list=${FETCH_WINAPP_LIST:-$root/tools/real-apps/installers.txt}
out=$root/build/real-apps
pin=0
if [ "${1:-}" = "--pin" ]; then
    pin=1
    shift
fi
mkdir -p "$out"

names=$*
if [ -z "$names" ]; then
    names=$(grep -v '^#' "$list" | awk 'NF { print $1 }')
fi

status=0
for name in $names; do
    line=$(grep -v '^#' "$list" | awk -v n="$name" '$1 == n')
    if [ -z "$line" ]; then
        echo "fetch-winapp: $name is not in $list" >&2
        exit 2
    fi
    set -- $line
    file=$2 sum=$3 url=$4
    dest=$out/$file
    if [ "$pin" = 0 ] && [ -f "$dest" ] && [ "$sum" != unpinned ] \
        && [ "$(sha256sum "$dest" | cut -d' ' -f1)" = "$sum" ]; then
        echo "fetch-winapp: $name: $file already here"
        continue
    fi
    : > "$dest.part"
    curl -fsSL --retry 3 -o "$dest.part" "$url"
    got=$(sha256sum "$dest.part" | cut -d' ' -f1)
    if command -v osslsigncode >/dev/null 2>&1; then
        osslsigncode verify -in "$dest.part" 2>/dev/null | grep -m1 'Subject:' \
            | sed "s/^/fetch-winapp: $name: signed by /" || echo "fetch-winapp: $name: no valid signature" >&2
    fi
    if [ "$pin" = 1 ]; then
        mv "$dest.part" "$dest"
        echo "fetch-winapp: $name: $file $got ($(wc -c < "$dest") bytes): pin this sum"
    elif [ "$got" = "$sum" ]; then
        mv "$dest.part" "$dest"
        echo "fetch-winapp: $name: $file ok ($(wc -c < "$dest") bytes)"
    else
        rm -f "$dest.part"
        echo "fetch-winapp: $name: $file has sum $got, pinned $sum (a new release? see $list)" >&2
        status=1
    fi
done
exit $status
