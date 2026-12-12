#!/usr/bin/env bash
# Prints the version line built into the initrd (`/boot/version`):
#   <version> <build> <commit>
# The version comes from the VERSION file; the build number is the
# commit time in seconds since 1970 (it grows with every commit on main,
# and the updater compares it); FODDIOS_BUILD overrides it (tests).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION="$(tr -d ' \n' < "$ROOT/VERSION")"
BUILD="${FODDIOS_BUILD:-$(git -C "$ROOT" log -1 --format=%ct 2>/dev/null || echo 0)}"
COMMIT="$(git -C "$ROOT" rev-parse --short=12 HEAD 2>/dev/null || echo unknown)"
echo "$VERSION $BUILD $COMMIT"
