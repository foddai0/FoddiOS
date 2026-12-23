#!/usr/bin/env bash
# Checks the NTFS reader (libc/ntfs, ADR-0108) against volumes written by
# other software: NTFS-3G makes and fills them, through FUSE, and the
# reader must find the same files with the same bytes. Not part of
# `make test`: it needs root, /dev/fuse and the ntfs-3g package, and only
# works on image files it makes in a temporary directory.
# Usage: sudo tools/ntfs-reference.sh
set -euo pipefail

cd "$(dirname "$0")/.."
TMP="$(mktemp -d)"
trap 'mountpoint -q "$TMP/mnt" && umount "$TMP/mnt"; rm -rf "$TMP"' EXIT
mkdir "$TMP/mnt"
(cd libc/ntfs && cargo test --release --no-run --quiet --target-dir ../../build/host-target)

fill() {
    python3 - "$1" "$2" <<'PY'
import os, random, sys
root, compressed = sys.argv[1], sys.argv[2] == "compressed"
r = random.Random(37)
def put(name, data):
    path = os.path.join(root, name)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "wb") as f:
        f.write(data)
text = " ".join(r.choice("the quick brown fox jumps over a lazy dog and more".split()) for _ in range(60000)).encode()
mixed = b"".join(r.choice([bytes(5000), r.randbytes(7000), text[:20000]]) for _ in range(120))
os.makedirs(os.path.join(root, "packed"), exist_ok=True)
if compressed:
    # FILE_ATTRIBUTE_COMPRESSED on the directory: new files inherit it.
    os.setxattr(os.path.join(root, "packed"), "system.ntfs_attrib", (0x810).to_bytes(4, "little"))
for size in (0, 1, 500, 700, 4095, 4096, 4097, 65535, 65536, 65537, 1000003):
    put(f"sizes/{size}.bin", r.randbytes(size))
    put(f"packed/{size}.txt", (text * 4)[:size])
put("packed/mixed.bin", mixed)
put("packed/random.bin", r.randbytes(300000))
put("packed/zeros.bin", bytes(300000))
# Many names: a tree of index blocks, several levels deep.
for i in range(6000):
    put(f"many/A file with a rather long name, number {i * 7919 % 6000:05}.txt", b"%d" % i)
for name in ("Città è già più.txt", "日本語のファイル.txt", "emoji 🦊.txt", "MiXeD CaSe.TXT", "ß ẞ ÿ Ÿ ı İ.txt"):
    put(f"names/{name}", name.encode())
put("names/" + "n" * 251 + ".txt", b"long")
# Written in turns: hundreds of pieces, more than one record holds.
os.makedirs(os.path.join(root, "pieces"))
files = [open(os.path.join(root, f"pieces/{i}.bin"), "wb", buffering=0) for i in range(3)]
for _ in range(1500):
    for f in files:
        f.write(r.randbytes(4096))
        os.fsync(f.fileno()) if r.random() < 0.02 else None
for f in files:
    f.close()
# Holes.
with open(os.path.join(root, "holes.bin"), "wb") as f:
    for at in (0, 100000, 3000000, 9999999):
        f.seek(at)
        f.write(b"here")
    f.truncate(12000000)
# Removed files leave free records and index entries.
for i in range(0, 6000, 5):
    os.remove(os.path.join(root, f"many/A file with a rather long name, number {i:05}.txt"))
PY
}

check() {
    local name="$1" size="$2" options="$3" kind="$4"
    shift 4
    truncate -s "$size" "$TMP/$name.img"
    mkntfs -F -Q -q -L "Prova $name" "$@" "$TMP/$name.img" >/dev/null 2>&1
    ntfs-3g -o "$options" "$TMP/$name.img" "$TMP/mnt"
    fill "$TMP/mnt" "$kind"
    umount "$TMP/mnt"
    ntfs-3g -o "ro,$options" "$TMP/$name.img" "$TMP/mnt"
    echo "==> $name"
    (cd libc/ntfs && NTFS_IMAGE="$TMP/$name.img" NTFS_TREE="$TMP/mnt" cargo test --release --quiet \
        --target-dir ../../build/host-target reference -- --ignored --nocapture | grep -E "label|same|panicked|result")
    umount "$TMP/mnt"
    rm "$TMP/$name.img"
}

check clusters-4k 200M compression,streams_interface=none compressed
check clusters-512 200M compression,streams_interface=none compressed -c 512
check clusters-2k 200M compression,streams_interface=none compressed -c 2048
check clusters-64k 400M streams_interface=none plain -c 65536
check sectors-4k 200M streams_interface=none plain -s 4096 -c 4096
echo "==> The NTFS reader agrees with NTFS-3G"
