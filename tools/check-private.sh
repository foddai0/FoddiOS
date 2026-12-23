#!/usr/bin/env bash
# Refuses commits that would put a key or a personal e-mail address into the
# repository (ADR-0043). Run by tools/pre-push and tools/local-gate.sh, and
# by hand before every push. Checks:
#  1. every commit not yet on the remote is authored and committed with the
#     project's GitHub noreply identity (FODDIOS_IDENTITY);
#  2. no file in the tree holds a private key, an API key or a token;
#  3. no line added by those commits holds an e-mail address other than a
#     noreply, example or test address (the third-party licence texts in
#     assets/ are exempt: their authors' addresses are part of the notice).
# Usage: tools/check-private.sh [revisions]   (default: HEAD --not --remotes)
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

IDENTITY="${FODDIOS_IDENTITY:-326096321+foddai0@users.noreply.github.com}"
fail=0
if [[ $# -gt 0 ]]; then RANGE=("$@"); else RANGE=(HEAD --not --remotes); fi

# 1. Author and committer of each new commit.
while IFS='|' read -r sha author committer; do
    [[ -z "$sha" ]] && continue
    for who in "$author" "$committer"; do
        if [[ "$who" != "$IDENTITY" ]]; then
            echo "check-private: commit ${sha:0:12} uses the e-mail <$who>; only <$IDENTITY> may appear" >&2
            fail=1
        fi
    done
done < <(git log --format='%H|%ae|%ce' "${RANGE[@]}")

# 2. Keys and tokens anywhere in the tree (this script and the legal
#    reviewer's checklist name the patterns, so they are skipped).
KEYS='-----BEGIN ([A-Z]+ )*PRIVATE KEY-----|sk-ant-[A-Za-z0-9_-]{6,}|sk-(proj-|svcacct-)?[A-Za-z0-9_-]{32,}|gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[abpr]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{35}|GOCSPX-[A-Za-z0-9_-]{20,}|ya29\.[A-Za-z0-9_-]{20,}|1//0[A-Za-z0-9_-]{30,}|[0-9]{6,}-[a-z0-9]{32}\.apps\.googleusercontent\.com|sl\.(u\.)?[A-Za-z0-9_-]{60,}|BACKUP_OAUTH_[A-Z_]+ *[:?]?= *["'\'']?[A-Za-z0-9_-]{8,}'
rc=0
git grep -n -I -E -e "$KEYS" -- . ':!tools/check-private.sh' ':!.claude/agents/legal-reviewer.md' >&2 || rc=$?
if [[ $rc -eq 0 ]]; then
    echo "check-private: the lines above look like keys or tokens; test keys are made at build time (ADR-0030)" >&2
    fail=1
elif [[ $rc -ne 1 ]]; then
    echo "check-private: git grep failed" >&2
    exit 2
fi
if git ls-files | grep -E '\.(key|pem|p12|pfx|jks|keystore)$|(^|/)\.env(\..*)?$|(^|/)id_(rsa|ecdsa|ed25519)$|(^|/)cloud-registrations\.mk$' >&2; then
    echo "check-private: key or environment files are tracked (above)" >&2
    fail=1
fi

# 3. E-mail addresses added by the new commits.
EMAIL='[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}'
ALLOWED='users\.noreply\.github\.com|noreply@github\.com|@example\.(org|com|net)|\.test\b|\.example\b'
added=$(git log -p --format= "${RANGE[@]}" -- . ':!assets/licenses/' ':!assets/fonts/*.txt' ':!assets/icons/LICENSE' ':!tools/check-private.sh' \
    | grep -E '^\+[^+]' | grep -o -E "$EMAIL" | grep -v -E "$ALLOWED" | sort -u || true)
if [[ -n "$added" ]]; then
    echo "check-private: new e-mail addresses in the changes: $added" >&2
    fail=1
fi

if [[ $fail -ne 0 ]]; then
    echo "check-private: refused (see ADR-0043)" >&2
    exit 1
fi
echo "check-private: no keys, no personal e-mail addresses"
