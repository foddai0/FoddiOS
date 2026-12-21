#!/bin/sh
# Fetches pinned sources of real open-source Windows programs and builds
# them, unmodified, with MinGW-w64 for the winrun test (make test-winapps,
# ADR-0086). Nothing fetched here is stored in the repository or put on the
# FoddiOS image: the programs go only onto the test disk.
#
#   tools/win-apps.sh OUTDIR
#
# Each program is cloned at a release tag and checked against the commit
# that tag pointed to when it was pinned, so a moved tag stops the build.
# The sources stay in OUTDIR/src (with their licences) between runs.
set -eu

out=${1:?usage: tools/win-apps.sh OUTDIR}
src=$out/src
mkdir -p "$src"
CC="x86_64-w64-mingw32-gcc -O2 -s"

# name, repository, tag, commit, licence file.
fetch() {
    name=$1 url=$2 tag=$3 commit=$4
    dir=$src/$name
    if [ ! -d "$dir/.git" ] || [ "$(git -C "$dir" rev-parse HEAD)" != "$commit" ]; then
        rm -rf "$dir"
        git -c advice.detachedHead=false clone -q --depth 1 --branch "$tag" "$url" "$dir"
    fi
    got=$(git -C "$dir" rev-parse HEAD)
    if [ "$got" != "$commit" ]; then
        echo "win-apps: $name $tag is $got, pinned $commit" >&2
        exit 1
    fi
}

fetch lua https://github.com/lua/lua.git v5.4.7 1ab3208a1fceb12fca8f24ba57d6e13c5bff15e3
fetch zlib https://github.com/madler/zlib.git v1.3.1 51b7f2abdade71cd9bb0e7a373ef2610ec6f9daf
fetch bzip2 https://gitlab.com/bzip2/bzip2.git bzip2-1.0.8 6a8690fc8d26c815e798c588f796eabe9d684cf0

# Lua: the interpreter, from every source file but the test library and the
# one-file build (as Lua's own makefile does).
l=$src/lua
# shellcheck disable=SC2046
$CC -std=gnu99 -o "$out/lua.exe" $(ls "$l"/*.c | grep -v -e '/ltests\.c$' -e '/onelua\.c$')

# zlib: its own test program and its gzip example.
z=$src/zlib
zsrc=""
for f in adler32 compress crc32 deflate gzclose gzlib gzread gzwrite infback inffast inflate inftrees trees uncompr zutil; do
    zsrc="$zsrc $z/$f.c"
done
# shellcheck disable=SC2086
$CC -I"$z" -o "$out/example.exe" "$z/test/example.c" $zsrc
# shellcheck disable=SC2086
$CC -I"$z" -o "$out/minigzip.exe" "$z/test/minigzip.c" $zsrc

# bzip2: the command-line program, from the same files as its Makefile.
b=$src/bzip2
$CC -D_FILE_OFFSET_BITS=64 -o "$out/bzip2.exe" \
    "$b/blocksort.c" "$b/huffman.c" "$b/crctable.c" "$b/randtable.c" \
    "$b/compress.c" "$b/decompress.c" "$b/bzlib.c" "$b/bzip2.c"
