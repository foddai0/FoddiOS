#!/usr/bin/env bash
# Checks the boot test of the Mail app (roadmap A10): what the stand-in
# services were asked to do (tools/mail_standin.py), what is on the disk, and
# that neither a password nor a message is there.
# Usage: tools/check-mail.sh <disk image> <server log> <password>
set -euo pipefail
img="$1" log="$2" password="$3"

fail() {
    echo "FAIL: mail: $1"
    exit 1
}
has() {
    grep -qF -- "$2" <<<"$1" || fail "$3"
}
# The files of a folder of the disk and of those inside, as text.
all_of() {
    local f
    mdir -b -/ -i "$img" "$1" | while read -r f; do
        [[ "$f" == */ ]] || mtype -i "$img" "$f" | tr -d '\0'
    done
}

asked="$(cat "$log")"
has "$asked" "imap: connection lost before a change" "the connection was not lost once, as it should be"
has "$asked" "imap: +\\Seen on 'Foto della gita'" "the message was not marked as read after the connection was lost"
has "$asked" "imap: +\\Seen on 'Riunione di progetto'" "the message that opened at the second try was not marked as read"
has "$asked" "imap: +\\Seen on 'Cena di sabato'" "the message of the notification was not opened"
answer="from Anna Serra <anna@foddios.test> to Laura Melis <laura@foddios.test> cc None bcc None subject 'Re: Foto della gita' text 'Grazie, bella foto.' files ['gita.png (228 bytes)'] reply yes"
has "$asked" "smtp: <anna@foddios.test> to <laura@foddios.test> <marco@foddios.test>: $answer" "the answer did not go out as written, or shows the hidden receiver"
has "$asked" "imap: kept in Posta inviata: $answer" "no copy of the answer in the sent messages"
has "$asked" "graph: m1= changed: {\"isRead\": true}" "the Microsoft message was not marked as read"
has "$asked" "graph: sent: from Anna Serra <anna.serra@foddios.test> to Direzione <direzione@foddios.test> cc None bcc None subject 'Re: Turni della prossima settimana' text 'Ricevuto.'" "the answer did not go out through Microsoft"
has "$asked" "graph: m1= moved to de=" "the Microsoft message did not go to the trash"
has "$asked" "imap: kept in Bozze: from Anna Serra <anna@foddios.test> to marco@foddios.test cc None bcc None subject 'Pranzo' text 'Domani.'" "the draft was not kept"
! grep -qE "password|before the sign-in" <<<"$asked" || fail "$(grep -E "password|before the sign-in" <<<"$asked" | head -1)"

events="$(mtype -i "$img" ::/FoddiOS/calendar/1.ics)"
has "$events" "SUMMARY:Dentista" "the event Claude found is not in the calendar"
has "$events" "LOCATION:Via Roma 12" "the event Claude found has no place"
has "$events" "SUMMARY:Riunione di progetto" "the event of the invitation is not in the calendar"
! mtype -i "$img" ::/FoddiOS/calendar/incoming.ics >/dev/null 2>&1 || fail "the event handed over is still there"

# The account's folder: not ::/Users/User, the one Windows programs use
# while no name was chosen at setup (winrun env.rs user_name).
home="$(mdir -b -i "$img" ::/Users | grep -v '^::/Users/User/$' | head -1)"
mcopy -n -i "$img" "${home%/}/Downloads/gita.png" - | cmp -s -n 4 - <(printf '\x89PNG') || fail "the attachment was not saved"

kept="$(all_of ::/FoddiOS)"
has "$kept" "anna.serra@foddios.test" "the Microsoft account was not kept"
[[ "$(mtype -i "$img" ::/FoddiOS/mail/notices)" == "notices=on"$'\n'"seen=1|"* ]] || fail "the file of the notifications is not as it should be"
# The new message was told on the desktop: that is not kept either.
for secret in "$password" "Ecco la foto" "Ricevuto." "Giulia Cossu" "Cena di sabato"; do
    ! grep -qF -- "$secret" <<<"$kept" || fail "a password or a message is on the disk: ${secret:0:3}…"
done
# Sealed by authd, and nowhere else on the disk.
[[ -n "$(mdir -b -i "$img" ::/FoddiOS/secrets)" ]] || fail "the accounts will not stay signed in"
! grep -qaF -- "$password" "$img" || fail "the password can be read on the disk"
echo "mail: the servers and the disk have what they should"
