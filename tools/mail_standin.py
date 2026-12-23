"""Stand-in mail services for the boot test of the Mail app
(tools/nethelper.py runs them on 127.0.0.1):

- an IMAP server (RFC 9051, RFC 3501) with TLS on port 8458, for the user
  "anna@foddios.test": folders with their special uses, UIDs, searches,
  flags, moves and new messages;
- a mail submission server (RFC 6409) on port 8587 that takes a password
  only after STARTTLS;
- the calls of Microsoft Graph that the Mail app makes, for
  tools/calendar_standin.py, which serves /graph over HTTPS.

Nothing leaves the test: what is sent only goes to a log. The password is
made by the Makefile for each run (build/mail-test-password). The messages
are dated around today, whatever day the test runs."""

import base64
import datetime
import email
import email.message
import email.policy
import email.utils
import json
import os
import re
import secrets
import socketserver
import struct
import threading
import urllib.parse
import zlib

BUILD = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "build")
PASSWORD = os.path.join(BUILD, "mail-test-password")
# What the services were asked to do, for tools/check-mail.sh.
LOG = os.path.join(BUILD, "mail-test-server.log")
USER = "anna@foddios.test"
CLIENT = "stand-in-mail"
SCOPE = "https://graph.microsoft.com/Mail.ReadWrite https://graph.microsoft.com/Mail.Send offline_access"


def log(text):
    with open(LOG, "a", encoding="utf-8") as f:
        f.write(text + "\n")


def password_is(user, password):
    with open(PASSWORD, encoding="utf-8") as f:
        ok = user == USER and password == f.read().strip()
    if not ok:
        log("wrong password")
    elif password != BOX.password:
        # Each boot test has a password of its own: the next one (UEFI after
        # BIOS) must not find the messages already read.
        BOX.password = password
        BOX.reset_imap()
    return ok


def when(hours_ago):
    return datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(hours=hours_ago)


def message(sender, to, subject, text, hours_ago, html=None, files=(), invite=None):
    m = email.message.EmailMessage(policy=email.policy.SMTP)
    m["From"], m["To"], m["Subject"] = sender, to, subject
    m["Date"] = email.utils.format_datetime(when(hours_ago))
    m["Message-ID"] = f"<{secrets.token_hex(8)}@foddios.test>"
    if html:
        # Only HTML, as many shops send.
        m.set_content(html, subtype="html")
    else:
        m.set_content(text)
    if invite:
        m.add_attachment(invite, subtype="calendar", params={"method": "REQUEST"}, filename="invito.ics")
    for name, data, main, sub in files:
        m.add_attachment(data, maintype=main, subtype=sub, filename=name)
    return m.as_bytes()


def picture():
    """A small PNG, drawn here."""
    rows = b"".join(b"\0" + bytes(v for x in range(64) for v in (13, 148, 100 + x)) for _ in range(40))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 64, 40, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def invite():
    day = datetime.date.today() + datetime.timedelta(days=3)
    return ("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//stand-in//EN\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\n"
            f"UID:invito@stand-in\r\nDTSTAMP:20260101T000000Z\r\nDTSTART:{day:%Y%m%d}T090000Z\r\n"
            f"DTEND:{day:%Y%m%d}T100000Z\r\nSUMMARY:Riunione di progetto\r\nLOCATION:Sala B\r\n"
            "ORGANIZER:mailto:marco@foddios.test\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n")


class Folder:
    def __init__(self, name, use, messages=()):
        self.name, self.use = name, use
        self.validity = 1000 + zlib.crc32(name.encode()) % 1000
        self.next = 1
        self.items = []
        for raw, flags in messages:
            self.add(raw, flags)

    def add(self, raw, flags):
        self.items.append({"uid": self.next, "raw": raw, "flags": set(flags)})
        self.next += 1


class Mailbox:
    """What is in the two mailboxes; a new sign-in starts over."""

    def __init__(self):
        self.lock = threading.Lock()
        self.password = None
        self.reset_imap()
        self.reset_graph()
        self.access, self.refresh, self.device, self.polls = set(), set(), None, 0

    def reset_imap(self):
        # What goes wrong once: a message that is not given at first, and a
        # connection lost before a message is marked as read.
        self.refuse, self.hang_up = "Riunione di progetto", "Foto della gita"
        # Comes at the first sign-in after a draft was kept: at the second
        # start of the boot test, while the app is closed.
        self.late = message("Giulia Cossu <giulia@foddios.test>", f"Anna Serra <{USER}>", "Cena di sabato",
                            "Ciao Anna,\n\nci vediamo sabato alle otto?\n\nGiulia\n", 0)
        me = f"Anna Serra <{USER}>"
        old = [(message(f"Notiziario {i} <notizie@foddios.test>", me, f"Notiziario numero {i}",
                        f"Le notizie della settimana, numero {i}.\n", 24 * (40 - i)), ["\\Seen"]) for i in range(1, 31)]
        inbox = old + [
            (message("Università <segreteria@foddios.test>", me, "Iscrizione agli esami di gennaio",
                     "Gentile studentessa,\n\nle iscrizioni agli esami aprono il 2 gennaio.\n\nLa segreteria\n", 30),
             ["\\Seen", "\\Flagged"]),
            (message("Negozio <ordini@foddios.test>", me, "Il tuo ordine è partito", "", 20,
                     html="<html><head><style>p{color:red}</style></head><body><h1>Il tuo ordine è partito</h1>"
                          "<p>Segui il pacco <a href=\"https://spedizioni.foddios.test/pacco/42\">da questa pagina</a>.</p>"
                          "<img src=\"https://foddios.test:8457/pixel.png\" width=1 height=1></body></html>"),
             ["\\Seen"]),
            (message("Marco Piras <marco@foddios.test>", me, "Riunione di progetto",
                     "Ciao Anna,\n\nti mando l'invito per la riunione.\n\nMarco\n", 5, invite=invite()), []),
            (message("Laura Melis <laura@foddios.test>", me, "Foto della gita",
                     "Ecco la foto della gita!\n\nUn abbraccio,\nLaura\n", 3,
                     files=[("gita.png", picture(), "image", "png")]), []),
            (message("Studio dentistico <studio@foddios.test>", me, "Conferma appuntamento",
                     "Gentile Anna,\n\nle confermiamo l'appuntamento di venerdì alle 15:30 in via Roma 12.\n"
                     "Porti la tessera sanitaria.\n\nLo studio\n", 1), []),
        ]
        self.folders = [
            Folder("INBOX", "", inbox),
            Folder("Bozze", "\\Drafts"),
            Folder("Posta inviata", "\\Sent"),
            Folder("Archivio", "\\Archive"),
            Folder("Spam", "\\Junk"),
            Folder("Cestino", "\\Trash"),
            Folder("Casa &AOg- lavoro", ""),
        ]

    def reset_graph(self):
        me = "Anna Serra <anna.serra@foddios.test>"
        self.graph = {
            "m1=": {"folder": "in=", "read": False, "flag": "notFlagged", "at": when(2),
                    "raw": message("Direzione <direzione@foddios.test>", me, "Turni della prossima settimana",
                                   "Buongiorno,\n\ni turni sono nella bacheca.\n", 2)},
            "m2=": {"folder": "in=", "read": True, "flag": "notFlagged", "at": when(50),
                    "raw": message("Assistenza <assistenza@foddios.test>", me, "Richiesta chiusa",
                                   "La richiesta è stata chiusa.\n", 50)},
        }

    def folder(self, name):
        return next((f for f in self.folders if f.name == name), None)


BOX = Mailbox()


def text_of(raw):
    m = email.message_from_bytes(raw, policy=email.policy.default)
    body = m.get_body(preferencelist=("plain", "html"))
    return m, (body.get_content() if body else "")


def describe(raw):
    """One line on a message that came in, for the log."""
    m, text = text_of(raw)
    files = [f"{a.get_filename()} ({len(a.get_payload(decode=True))} bytes)" for a in m.iter_attachments()]
    first = text.strip().splitlines()[0] if text.strip() else ""
    return (f"from {m['From']} to {m['To']} cc {m['Cc']} bcc {m['Bcc']} subject '{m['Subject']}' "
            f"text '{first}' files {files} reply {'yes' if m['In-Reply-To'] else 'no'}")


class Lines(socketserver.StreamRequestHandler):
    timeout = 300

    def out(self, text):
        self.wfile.write(text.encode() + b"\r\n")
        self.wfile.flush()


# ---- IMAP

def imap_words(line):
    """The words of a command; quoted strings without their quotes, lists
    and sections in one piece."""
    out = re.findall(r'"((?:[^"\\]|\\.)*)"|(\([^)]*(?:\([^)]*\)[^)]*)*\))|(\S+)', line)
    return [re.sub(r"\\(.)", r"\1", q) if q else (p or w) for q, p, w in out]


class ImapHandler(Lines):
    def handle(self):
        self.user, self.folder = None, None
        self.out("* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] stand-in ready")
        while True:
            line = self.rfile.readline(65536)
            if not line:
                return
            tag, _, rest = line.decode().rstrip("\r\n").partition(" ")
            extra = b""
            size = re.search(r"\{(\d+)\}$", rest)
            if size:
                self.out("+ go on")
                extra = self.rfile.read(int(size.group(1)))
                self.rfile.readline()
            words = imap_words(rest)
            if words[0].upper() == "UID":
                name, words = "uid_" + words[1].lower(), words[2:]
            else:
                name, words = words[0].lower(), words[1:]
            if self.user is None and name not in ("capability", "authenticate", "noop", "logout"):
                self.out(f"{tag} NO sign in first")
                continue
            if name == "uid_store" and "+" in words[1] and self.once("hang_up", words):
                log("imap: connection lost before a change")
                return
            if name == "uid_fetch" and "BODY.PEEK[])" in rest.upper() and self.once("refuse", words):
                self.out(f"{tag} NO [UNAVAILABLE] not now")
                continue
            run = getattr(self, "do_" + name, None)
            with BOX.lock:
                answer = run(words, extra) if run else "BAD what?"
            self.out(f"{tag} {answer or 'OK done'}")
            if name == "logout":
                return

    def do_capability(self, words, extra):
        more = " SPECIAL-USE UIDPLUS MOVE" if self.user else ""
        self.out("* CAPABILITY IMAP4rev1 AUTH=PLAIN" + more)

    def do_authenticate(self, words, extra):
        self.out("+ ")
        _, user, password = base64.b64decode(self.rfile.readline()).decode().split("\0")
        if not password_is(user, password):
            return "NO [AUTHENTICATIONFAILED] no"
        self.user = user
        if BOX.late and BOX.folder("Bozze").items:
            BOX.folder("INBOX").add(BOX.late, [])
            BOX.late = None

    def do_noop(self, words, extra):
        pass

    def do_logout(self, words, extra):
        self.out("* BYE until later")

    def do_list(self, words, extra):
        for f in BOX.folders:
            self.out(f'* LIST (\\HasNoChildren{" " + f.use if f.use else ""}) "/" "{f.name}"')

    def do_select(self, words, extra):
        self.folder = BOX.folder(words[0])
        if not self.folder:
            return "NO [NONEXISTENT] no such folder"
        self.out(f"* {len(self.folder.items)} EXISTS")
        self.out("* FLAGS (\\Seen \\Flagged \\Answered \\Deleted \\Draft)")
        self.out(f"* OK [UIDVALIDITY {self.folder.validity}] valid")
        self.out(f"* OK [UIDNEXT {self.folder.next}] next")
        return "OK [READ-WRITE] open"

    def chosen(self, which, uid):
        """(number, message) of the messages in a set such as 3:5,9."""
        out = []
        for part in which.split(","):
            a, _, b = part.partition(":")
            a, b = int(a), int(b or a)
            out += [(n, m) for n, m in enumerate(self.folder.items, 1) if a <= (m["uid"] if uid else n) <= b]
        return out

    def fetch(self, words, uid):
        what = " ".join(words[1:]).upper()
        for n, m in self.chosen(words[0], uid):
            head = f"* {n} FETCH (UID {m['uid']}"
            if "FLAGS" in what:
                head += f" FLAGS ({' '.join(sorted(m['flags']))})"
            if "INTERNALDATE" in what:
                sent = email.utils.parsedate_to_datetime(email.message_from_bytes(m["raw"])["Date"])
                head += f' INTERNALDATE "{sent:%d-%b-%Y %H:%M:%S %z}"'
            if "BODY.PEEK[]" in what:
                name, data = "BODY[]", m["raw"]
            else:
                names = re.search(r"HEADER\.FIELDS \(([^)]*)\)", what).group(1).split()
                parsed = email.message_from_bytes(m["raw"])
                data = b"".join(f"{k}: {v}\r\n".encode() for k, v in parsed.items() if k.upper() in names) + b"\r\n"
                name = f"BODY[HEADER.FIELDS ({' '.join(names)})]"
            self.wfile.write(f"{head} {name} {{{len(data)}}}\r\n".encode() + data + b")\r\n")

    def do_fetch(self, words, extra):
        self.fetch(words, False)

    def do_uid_fetch(self, words, extra):
        self.fetch(words, True)

    def do_uid_search(self, words, extra):
        want = (extra.decode() if extra else words[-1]).lower()
        found = []
        for m in self.folder.items:
            parsed, text = text_of(m["raw"])
            if want in f"{parsed['From']} {parsed['Subject']} {text}".lower():
                found.append(str(m["uid"]))
        self.out(" ".join(["* SEARCH"] + found))

    def do_uid_store(self, words, extra):
        flags = words[2].strip("()").split()
        for _, m in self.chosen(words[0], True):
            (m["flags"].update if words[1].startswith("+") else m["flags"].difference_update)(flags)
            log(f"imap: {words[1][0]}{' '.join(flags)} on '{self.subject(m)}'")

    def once(self, fault, words):
        """Whether to fail now, the only time, for the message in `fault`."""
        name = getattr(BOX, fault)
        if name is None or not self.folder or name not in [self.subject(m) for _, m in self.chosen(words[0], True)]:
            return False
        setattr(BOX, fault, None)
        return True

    def subject(self, m):
        return email.message_from_bytes(m["raw"], policy=email.policy.default)["Subject"]

    def do_uid_move(self, words, extra):
        to = BOX.folder(words[1])
        if not to:
            return "NO [TRYCREATE] no such folder"
        for _, m in self.chosen(words[0], True):
            self.folder.items.remove(m)
            to.add(m["raw"], m["flags"])
            log(f"imap: '{self.subject(m)}' moved to {to.name}")

    def do_uid_expunge(self, words, extra):
        for _, m in self.chosen(words[0], True):
            if "\\Deleted" in m["flags"]:
                self.folder.items.remove(m)
                log(f"imap: '{self.subject(m)}' deleted for good")

    def do_append(self, words, extra):
        to = BOX.folder(words[0])
        if not to:
            return "NO [TRYCREATE] no such folder"
        to.add(extra, words[1].strip("()").split())
        log(f"imap: kept in {to.name}: {describe(extra)}")


# ---- sending

class SubmissionHandler(Lines):
    def handle(self):
        tls = user = sender = None
        to = []
        self.out("220 stand-in ready")
        while True:
            line = self.rfile.readline(65536).decode().rstrip("\r\n")
            word = line.upper()
            if not line or word == "QUIT":
                return self.out("221 bye") if line else None
            if word.startswith("EHLO"):
                self.out("250-foddios.test")
                self.out("250 AUTH LOGIN PLAIN" if tls else "250 STARTTLS")
            elif word == "STARTTLS" and not tls:
                self.out("220 go on")
                tls = self.connection = self.server.tls.wrap_socket(self.connection, server_side=True)
                self.rfile, self.wfile = tls.makefile("rb"), tls.makefile("wb")
            elif word.startswith("AUTH PLAIN ") and tls:
                _, name, password = base64.b64decode(line[11:]).decode().split("\0")
                user = name if password_is(name, password) else None
                self.out("235 welcome" if user else "535 no")
            elif not user:
                log("a command before the sign-in")
                self.out("530 sign in first")
            elif word.startswith("MAIL FROM:"):
                sender, to = line[10:], []
                self.out("250 ok")
            elif word.startswith("RCPT TO:"):
                known = line.endswith("@foddios.test>")
                to += [line[8:]] if known else []
                self.out("250 ok" if known else "550 no such user")
            elif word == "DATA" and to:
                self.out("354 go on")
                raw = b""
                while (row := self.rfile.readline()) not in (b".\r\n", b""):
                    raw += row[1:] if row.startswith(b".") else row
                log(f"smtp: {sender} to {' '.join(to)}: {describe(raw)}")
                self.out("250 taken")
            else:
                self.out("500 what?")


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = daemon_threads = True


class TlsServer(Server):
    def finish_request(self, request, address):
        # The handshake in the connection's own thread.
        super().finish_request(self.tls.wrap_socket(request, server_side=True), address)

    def handle_error(self, request, address):
        pass


def serve(tls):
    for port, kind, handler in ((8458, TlsServer, ImapHandler), (8587, Server, SubmissionHandler)):
        server = kind(("127.0.0.1", port), handler)
        server.tls = tls
        threading.Thread(target=server.serve_forever, daemon=True).start()


# ---- Microsoft

def graph(h, path, body):
    """Answers a call for the Mail app's registration; `h` is the handler
    of tools/calendar_standin.py."""
    if path in ("/devicecode", "/token"):
        form = {k: v[0] for k, v in urllib.parse.parse_qs(body.decode()).items()}
        if path == "/devicecode":
            if form.get("scope") != SCOPE:
                return h.json(400, {"error": "invalid_scope"})
            BOX.device, BOX.polls = secrets.token_hex(16), 0
            BOX.reset_graph()
            return h.json(200, {"device_code": BOX.device, "user_code": "POSTA2026",
                                "verification_uri": "https://microsoft.com/devicelogin",
                                "expires_in": 900, "interval": 1})
        if BOX.device and form.get("device_code") == BOX.device:
            BOX.polls += 1
            if BOX.polls < 2:
                return h.json(400, {"error": "authorization_pending"})
            BOX.device = None
        elif form.get("refresh_token") in BOX.refresh:
            BOX.refresh.discard(form["refresh_token"])
        else:
            return h.json(400, {"error": "invalid_grant"})
        access, refresh = secrets.token_urlsafe(24), secrets.token_urlsafe(24)
        BOX.access.add(access)
        BOX.refresh.add(refresh)
        return h.json(200, {"token_type": "Bearer", "expires_in": 3600, "access_token": access,
                            "refresh_token": refresh})
    query = urllib.parse.parse_qs(urllib.parse.urlsplit(h.path).query)
    names = {"inbox": ("in=", "Posta in arrivo"), "drafts": ("dr=", "Bozze"), "sentitems": ("se=", "Posta inviata"),
             "junkemail": ("ju=", "Posta indesiderata"), "deleteditems": ("de=", "Posta eliminata")}
    path = urllib.parse.unquote(path)
    if path == "/me/mailFolders":
        return h.json(200, {"value": [{"id": i, "displayName": n} for i, n in names.values()]
                            + [{"id": "pr=", "displayName": "Progetti"}]})
    m = re.fullmatch(r"/me/mailFolders/([^/]+)", path)
    if m:
        if m.group(1) not in names:
            return h.json(404, {"error": {"code": "ErrorItemNotFound"}})
        i, n = names[m.group(1)]
        return h.json(200, {"id": i, "displayName": n})
    m = re.fullmatch(r"/me/mailFolders/([^/]+)/messages", path)
    if m:
        want = query.get("$search", [""])[0].strip('"').lower()
        found = [(i, x) for i, x in BOX.graph.items() if x["folder"] == m.group(1)
                 and want in " ".join(str(v) for v in email.message_from_bytes(x["raw"]).values()).lower()]
        found.sort(key=lambda p: p[1]["at"], reverse=True)
        skip, top = int(query.get("$skip", ["0"])[0]), int(query.get("$top", ["10"])[0])
        return h.json(200, {"@odata.count": len(found), "value": [graph_item(i, x) for i, x in found[skip:skip + top]]})
    if path in ("/me/sendMail", "/me/messages") and h.command == "POST":
        raw = base64.b64decode(body, validate=True)
        log(f"graph: {'sent' if path.endswith('Mail') else 'draft'}: {describe(raw)}")
        folder = "se=" if path.endswith("Mail") else "dr="
        new = {"folder": folder, "read": True, "flag": "notFlagged", "at": when(0), "raw": raw}
        BOX.graph[f"n{len(BOX.graph)}="] = new
        return h.send(202) if folder == "se=" else h.json(201, {"id": "x"})
    m = re.fullmatch(r"/me/messages/([^/]+)(/\$value|/move)?", path)
    x = BOX.graph.get(m.group(1)) if m else None
    if not x:
        return h.json(404, {"error": {"code": "ErrorItemNotFound"}})
    if m.group(2) == "/$value":
        return h.send(200, x["raw"], "text/plain")
    if m.group(2) == "/move":
        x["folder"] = json.loads(body)["destinationId"]
        log(f"graph: {m.group(1)} moved to {x['folder']}")
        return h.json(201, graph_item(m.group(1), x))
    if h.command == "DELETE":
        del BOX.graph[m.group(1)]
        log(f"graph: {m.group(1)} deleted")
        return h.send(204)
    change = json.loads(body)
    x["read"] = change.get("isRead", x["read"])
    x["flag"] = change.get("flag", {}).get("flagStatus", x["flag"])
    log(f"graph: {m.group(1)} changed: {json.dumps(change)}")
    h.json(200, graph_item(m.group(1), x))


def graph_item(i, x):
    m = email.message_from_bytes(x["raw"], policy=email.policy.default)

    def person(v):
        name, address = email.utils.parseaddr(str(v))
        return {"emailAddress": {"name": name or address, "address": address}}
    return {"id": i, "from": person(m["From"]), "toRecipients": [person(m["To"])], "subject": m["Subject"],
            "receivedDateTime": f"{x['at']:%Y-%m-%dT%H:%M:%SZ}", "isRead": x["read"],
            "flag": {"flagStatus": x["flag"]}, "hasAttachments": any(m.iter_attachments())}


# ---- Claude, asked by the Mail app for an event

def event_answer(request, question):
    """What the stand-in for Claude answers, and why a request is wrong."""
    wrong = (len(request["messages"]) != 1 or request.get("tools") or "<message>" not in question
             or "Studio dentistico" in question or USER in question or "Conferma appuntamento" not in question)
    if wrong:
        return "Event request malformed."
    day = datetime.date.today()
    day += datetime.timedelta(days=(4 - day.weekday()) % 7 or 7)
    return json.dumps({"title": "Dentista", "date": f"{day:%Y-%m-%d}", "start": "15:30", "end": "",
                       "place": "Via Roma 12", "notes": "Portare la tessera sanitaria."}, ensure_ascii=False)
