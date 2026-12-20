#!/usr/bin/env bash
# Checks the container image store on a disk image after the desktop boot
# test (ADR-0056): every blob of test/hello that the stand-in registry
# lists in build/registry-expected.txt is stored under its digest with the
# right content, the image list names it, and neither the refused layers
# (build/registry-refused.txt) nor a leftover .part file were kept.
set -euo pipefail
img="$1"
expected="build/registry-expected.txt"
dir="::/FoddiOS/containers/blobs/sha256"
stored="$(mdir -b -i "$img" "$dir" | sed 's#.*/##')"
want=0
while read -r digest; do
    [ -n "$digest" ] || continue
    hex="${digest#sha256:}"
    want=$((want + 1))
    if ! grep -qx "$hex" <<<"$stored"; then
        echo "FAIL: container store: $digest is missing"
        exit 1
    fi
    got="$(mtype -i "$img" "$dir/$hex" | sha256sum | cut -d' ' -f1)"
    if [ "$got" != "$hex" ]; then
        echo "FAIL: container store: $digest has other content"
        exit 1
    fi
done <"$expected"
# Blobs that passed their check (the configurations of the refused images)
# may stay as cache; the refused layers and unfinished downloads may not.
while read -r digest; do
    [ -n "$digest" ] || continue
    if grep -qx "${digest#sha256:}" <<<"$stored"; then
        echo "FAIL: container store: the refused layer $digest was kept"
        exit 1
    fi
done <build/registry-refused.txt
if grep -q '\.part$' <<<"$stored"; then
    echo "FAIL: container store: an unfinished download was left"
    exit 1
fi
if ! mtype -i "$img" ::/FoddiOS/containers/images | grep -q "^registry.foddios.test:8456/test/hello:1 sha256:"; then
    echo "FAIL: container store: test/hello is not in the image list"
    exit 1
fi
if mtype -i "$img" ::/FoddiOS/containers/images | grep -q "test/bad\|test/escape"; then
    echo "FAIL: container store: a refused image is in the image list"
    exit 1
fi
echo "container store: $want blobs checked"
