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
#
# By default the parts of `make test` (see the Makefile) run side by side,
# each in its own container with its own copy of the tree and its own
# network ports; FODDIOS_GATE_PARALLEL=0 runs tools/local-gate.sh instead.
set -euo pipefail

cd "$(git rev-parse --show-toplevel)"
REF="${1:-HEAD}"
COMMIT="$(git rev-parse --verify "$REF^{commit}")"
if [[ "$REF" == HEAD && -n "$(git status --porcelain --untracked-files=no)" ]]; then
    echo "docker-gate: note: uncommitted changes are not checked, only $COMMIT" >&2
fi

# No keys and no personal e-mail (ADR-0043), checked here on the host, where
# the remote-tracking branches are.
tools/check-private.sh "$COMMIT" --not --remotes

GIT_DIR_ABS="$(cd "$(git rev-parse --git-common-dir)" && { pwd -W 2>/dev/null || pwd; })"
IMAGE="${FODDIOS_IMAGE:-foddios-build}"
PREFIX="${FODDIOS_GATE_VOLUME:-foddios-gate}"
START="$(date +%s)"

# Git Bash on Windows rewrites arguments that look like paths; Docker needs
# them as written.
export MSYS_NO_PATHCONV=1

docker build -q -t "$IMAGE" tools/docker >/dev/null

# KVM only when asked (FODDIOS_GATE_KVM=1): the gate must give the cloud's
# verdict, and the R710 test fails under KVM on AMD (docs/BACKLOG.md H6).
ACCEL_ARGS=()
if [[ "${FODDIOS_GATE_KVM:-0}" == 1 ]] \
    && docker run --rm --device /dev/kvm "$IMAGE" test -w /dev/kvm 2>/dev/null; then
    ACCEL_ARGS=(--device /dev/kvm -e QEMU_ACCEL=kvm)
    echo "docker-gate: QEMU runs with KVM"
else
    echo "docker-gate: QEMU emulates the CPU (TCG; FODDIOS_GATE_KVM=1 tries KVM, see docs/LOCAL-GATE.md)"
fi

# Runs a bash script in the container, with the work volume and caches.
in_container() {
    docker run --rm --init "${ACCEL_ARGS[@]}" \
        --mount "type=bind,src=$GIT_DIR_ABS,dst=/repo.git,readonly" \
        --mount "type=volume,src=$PREFIX-work,dst=/work" \
        --mount "type=volume,src=$PREFIX-cargo,dst=/opt/cargo" \
        --mount "type=volume,src=$PREFIX-rustup,dst=/opt/rustup" \
        -e COMMIT="$COMMIT" -e TEST_FW \
        -w /work "$IMAGE" bash -euo pipefail -c "$1"
}

CHECKOUT='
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
'

# The boot test parts: the targets that the commit's `make test` recipe
# runs after test-host (each test-boot part once for each firmware), so a part added
# there is gated here too.
# The Makefile is read once into a variable: `git show | grep -q` under
# pipefail fails at random when grep exits before git has written it all.
MAKEFILE="$(git show "$COMMIT:Makefile")"
PARTS=()
while read -r target; do
    case "$target" in
        test-host) ;;
        test-boot | test-boot-*) PARTS+=("$target TEST_FW=bios" "$target TEST_FW=uefi") ;;
        *) PARTS+=("$target") ;;
    esac
done < <(printf '%s\n' "$MAKEFILE" | sed -n '/^test: /,/^$/p' \
    | sed -n 's/^\t@\$(MAKE) --no-print-directory \([a-z0-9-]*\)$/\1/p')

# Commits from before the Makefile had test-deps can only run in sequence.
if [[ "${FODDIOS_GATE_PARALLEL:-1}" != 1 ]] || [[ "${#PARTS[@]}" == 0 ]] \
    || ! grep -q '^test-deps:' <<<"$MAKEFILE"; then
    in_container "$CHECKOUT tools/local-gate.sh"
    exit
fi

# 1. Lint, build everything the tests use, and the host tests.
in_container "$CHECKOUT"'
    make lint
    make test-deps
    make test-host
    for i in $(seq 1 '"${#PARTS[@]}"'); do rm -rf /work/part-$i; cp -a /work/foddios /work/part-$i; done
'

# 2. The boot tests, side by side. -o test-deps: each part uses what step 1
# built and remakes nothing.
LOGS="$(mktemp -d)"
PIDS=()
for i in "${!PARTS[@]}"; do
    in_container "cd /work/part-$((i + 1)) && make --no-print-directory -o test-deps ${PARTS[$i]}" \
        >"$LOGS/$i.log" 2>&1 &
    PIDS+=($!)
done
FAILED=0
for i in "${!PARTS[@]}"; do
    if wait "${PIDS[$i]}"; then
        echo "docker-gate: passed: make ${PARTS[$i]}"
    else
        echo "docker-gate: FAILED: make ${PARTS[$i]}; its last lines:"
        tail -n 40 "$LOGS/$i.log" | sed 's/^/    /'
        FAILED=1
    fi
done
echo "docker-gate: full logs in $LOGS"
if [[ "$FAILED" != 0 ]]; then
    exit 1
fi
echo "docker-gate: make lint and every part of make test (BIOS + UEFI) passed on $COMMIT in $(( ($(date +%s) - START) / 60 )) min"
