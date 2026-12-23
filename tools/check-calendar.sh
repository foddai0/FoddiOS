#!/usr/bin/env bash
# Checks the boot test of the Calendar app (roadmap A10): what the stand-in
# services were asked to change (tools/calendar_standin.py), what the app
# kept on the disk, and that no password, token or private address is there.
# Usage: tools/check-calendar.sh <disk image> <server log> <password>
set -euo pipefail
img="$1" log="$2" password="$3"
dir="::/FoddiOS/calendar"

fail() {
    echo "FAIL: calendar: $1"
    exit 1
}
has() {
    grep -qF -- "$2" <<<"$1" || fail "$3"
}

asked="$(cat "$log")"
has "$asked" "event saved: 'Dentista alle dieci', 1 part(s)" "the new title did not reach the CalDAV server"
has "$asked" "event saved: 'Palestra', 1 part(s)" "the day left out did not reach the CalDAV server"
has "$asked" "Graph event changed: subject" "the new title did not reach Microsoft, or more than it was sent"
! grep -q "password" <<<"$asked" || fail "$(grep password <<<"$asked" | head -1)"

conf="$(mtype -i "$img" "$dir/calendars.conf")"
has "$conf" "|caldav|foddios.test|https://foddios.test:8457/.well-known/caldav|anna" "the CalDAV account was not kept"
has "$conf" "|microsoft|Microsoft|" "the Microsoft account was not kept"
has "$conf" "|link|Google|foddios.test|" "the published calendar was not kept"
has "$conf" "|show|write|Università|" "the imported calendar was not kept"
has "$conf" "|show|read|Compleanni|" "a read-only calendar can be changed"

has "$(mtype -i "$img" "$dir/4.ics")" "EXDATE;TZID=Europe/Rome:" "the day left out is not in the copy on the disk"
has "$(mtype -i "$img" "$dir/1.ics")" "SUMMARY:Cena con Anna" "the new event was not kept"
has "$(mtype -i "$img" "$dir/reminders")" "Esame di fisica" "the reminder of the exam was not kept"

# Everything the app wrote, looked at for secrets.
all=""
while read -r f; do
    all+="$(mtype -i "$img" "$f" | tr -d '\0')"$'\n'
done < <(mdir -b -i "$img" "$dir")
for secret in "$password" "/feed/private"; do
    ! grep -qF -- "$secret" <<<"$all" || fail "a secret is on the disk"
done
# Sealed by authd, and nowhere else on the disk.
[[ -n "$(mdir -b -i "$img" ::/FoddiOS/secrets)" ]] || fail "the accounts will not stay signed in"
for secret in "$password" "/feed/private"; do
    ! grep -qaF -- "$secret" "$img" || fail "a secret can be read on the disk"
done
echo "calendar: the servers and the disk have what they should"
