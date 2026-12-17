#!/usr/bin/env bash
# The merge gate (see CONTRIBUTING.md): `make lint` and the full `make test`
# (BIOS and UEFI) on the committed tree. Prints the commit it checked.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
    echo "local-gate: commit or stash your changes first; the gate checks a commit" >&2
    exit 1
fi
COMMIT="$(git rev-parse HEAD)"
START="$(date +%s)"
tools/check-private.sh
make lint
make test
echo "local-gate: make lint and make test (BIOS + UEFI) passed on $COMMIT in $(( ($(date +%s) - START) / 60 )) min"
