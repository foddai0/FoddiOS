#!/usr/bin/env bash
# The merge gate (tools/local-gate.sh) inside the pinned build container, for
# machines without the Linux packages, such as Windows with Docker Desktop.
# See docs/LOCAL-GATE.md.
#
#   tools/docker-gate.sh [REF]     (REF defaults to HEAD)
#
# The commit is cloned from this repository's .git (mounted read-only) into a
# Docker volume, so the working tree is never touched, line endings are
# Linux ones whatever core.autocrlf says, and build outputs stay out of
# synced folders. The volumes keep the Rust toolchain, cargo downloads and
# build caches between runs.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
REF="${1:-HEAD}"
COMMIT="$(git rev-parse --verify "$REF^{commit}")"
if [[ "$REF" == HEAD && -n "$(git status --porcelain --untracked-files=no)" ]]; then
    echo "docker-gate: note: uncommitted changes are not checked, only $COMMIT" >&2
fi

GIT_DIR_ABS="$(cd "$(git rev-parse --git-common-dir)" && { pwd -W 2>/dev/null || pwd; })"
IMAGE="${FODDIOS_IMAGE:-foddios-build}"
PREFIX="${FODDIOS_GATE_VOLUME:-foddios-gate}"

# Git Bash on Windows rewrites arguments that look like paths; Docker needs
# them as written.
export MSYS_NO_PATHCONV=1

docker build -q -t "$IMAGE" tools/docker >/dev/null

ACCEL_ARGS=()
if [[ "${FODDIOS_GATE_KVM:-1}" == 1 ]] \
    && docker run --rm --device /dev/kvm "$IMAGE" test -w /dev/kvm 2>/dev/null; then
    ACCEL_ARGS=(--device /dev/kvm -e QEMU_ACCEL=kvm)
    echo "docker-gate: QEMU runs with KVM"
else
    echo "docker-gate: no /dev/kvm in Docker, QEMU emulates the CPU (slower; see docs/LOCAL-GATE.md)"
fi

docker run --rm --init "${ACCEL_ARGS[@]}" \
    --mount "type=bind,src=$GIT_DIR_ABS,dst=/repo.git,readonly" \
    --mount "type=volume,src=$PREFIX-work,dst=/work" \
    --mount "type=volume,src=$PREFIX-cargo,dst=/opt/cargo" \
    --mount "type=volume,src=$PREFIX-rustup,dst=/opt/rustup" \
    -e COMMIT="$COMMIT" -e TEST_FW \
    -w /work "$IMAGE" bash -euo pipefail -c '
        git config --global --add safe.directory "*"
        git config --global advice.detachedHead false
        if [[ ! -d /work/foddios/.git ]]; then
            git clone --quiet --no-checkout /repo.git /work/foddios
        fi
        cd /work/foddios
        git fetch --quiet /repo.git "$COMMIT"
        git checkout --quiet --force --detach "$COMMIT"
        # Fresh tree, but keep the cargo target dirs and the Limine build.
        git clean -ffdxq -e target/ -e /build/limine/
        tools/local-gate.sh
    '
