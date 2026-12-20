#!/usr/bin/env bash
# The no-advertising rule check (WF2, ADR-0066; C2 and C14 of
# docs/research/windows-feedback/README.md). Run by `make lint`. Fails when
#  1. a user-visible string in a catalog (locale/*.txt and each bundled
#     app's locale/*.txt) matches a promotional phrase of
#     tools/respect/promo-words.txt (an advert, an upsell, pressure), or
#  2. the system's code names an internet host that is not listed in
#     tools/respect/outbound-hosts.txt, so no new outbound connection
#     arrives without a reviewed entry saying which service makes it and
#     when (the list WF3's "What FoddiOS sends" page is built from).
# Hosts are looked for in string literals of every Rust source of the
# repository (comments and test code skipped), and in URL defaults
# of the Makefile that are built into images. Locale keys (such as
# `settings.net`) and reserved test names (.test, example.com) are not
# hosts. The check sees host names written in the code: hosts reached by a
# redirect or named by a server must be added to the list by hand.
# Usage: tools/check-respect.sh [catalogs...]   (default: every catalog)
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

WORDS=tools/respect/promo-words.txt
HOSTS=tools/respect/outbound-hosts.txt
fail=0
if [[ $# -gt 0 ]]; then CATALOGS=("$@"); else mapfile -t CATALOGS < <(git ls-files -- 'locale/*.txt' '*/locale/*.txt'); fi

# 1. Promotional phrases in the catalogs' values.
patterns=$(grep -v -E '^[[:space:]]*(#|$)' "$WORDS")
for f in "${CATALOGS[@]}"; do
    hits=$(grep -n -E '^[^#=[:space:]][^=]*=' "$f" | sed -E 's/^([0-9]+):([^=]*[^= ]) *= ?/\1 \2 /' \
        | grep -i -E -f <(printf '%s\n' "$patterns") || true)
    # Match the value only: drop line number and key before matching again.
    while read -r line key value; do
        [[ -z "${line:-}" ]] && continue
        if printf '%s\n' "$value" | grep -q -i -E -f <(printf '%s\n' "$patterns"); then
            echo "check-respect: $f:$line: $key reads as advertising: $value" >&2
            fail=1
        fi
    done <<<"$hits"
done

# 2. Internet hosts named by the system's code.
TLDS='com|org|net|io|gov|dev|ai|eu|app|cloud|co|me|edu|info|it|de|uk|fr|ch|us'
keys=$(git ls-files -- 'locale/*.txt' '*/locale/*.txt' | xargs sed -n -E 's/^([^#=[:space:]][^=[:space:]]*)[[:space:]]*=.*/\1/p')
listed=$(grep -v -E '^[[:space:]]*(#|$)' "$HOSTS" | awk '{print $1}')
found=$(
    git ls-files -- '*.rs' | grep -v -E '(^|/)tests?(\.rs$|/)' | while read -r f; do
        awk -v f="$f" '/^[[:space:]]*#\[cfg\(test\)\]/ { exit }
            /^[[:space:]]*(\/\/|\*)/ { next }
            { print f "\t" $0 }' "$f"
    done | perl -ne 'my ($f, $l) = split /\t/, $_, 2;
        while ($l =~ m{"(?:https?://)?((?:[a-z0-9-]+\.)+(?:'"$TLDS"'))(?=["/:])}g) { print "$1\t$f\n" }'
    grep -h -o -E '^[A-Z_]+ *\??= *https?://[a-z0-9.-]+' Makefile | sed -E 's#.*https?://##; s#$#\tMakefile#'
)
while IFS=$'\t' read -r host file; do
    [[ -z "${host:-}" ]] && continue
    if grep -q -E '(^|\.)(example\.(com|org|net)|localhost)$' <<<"$host"; then continue; fi
    if grep -q -x -F "$host" <<<"$listed"; then continue; fi
    if grep -q -E "^$(sed 's/\./\\./g' <<<"$host")(\.|$)" <<<"$keys"; then continue; fi
    echo "check-respect: $file names the host $host, which is not in $HOSTS (say which service contacts it and when)" >&2
    fail=1
done < <(sort -u <<<"$found")

if [[ $fail -ne 0 ]]; then
    echo "check-respect: refused (see ADR-0066 and CONTRIBUTING.md)" >&2
    exit 1
fi
echo "check-respect: no advertising in the catalogs, every outbound host listed"
