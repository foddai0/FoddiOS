"""Stand-in calendar services for the boot test of the Calendar app
(tools/nethelper.py serves them over HTTPS on 127.0.0.1:8457):

- a CalDAV server (RFC 4791) with the user "anna" and two calendars, one
  of them read-only: found from /.well-known/caldav, with ETags that are
  checked on every change;
- a published calendar at /feed/private/basic.ics, as a Google "secret
  address" is: no sign-in, `If-None-Match` answered with 304;
- Microsoft's device sign-in and the few calls of Microsoft Graph that the
  app makes, under /graph. The first question whether the user has finished
  gets "authorization_pending", the second one the token.

The password is made by the Makefile for each run
(build/calendar-test-password); tokens are random and live in memory. The
events are around today, whatever day the test runs.

Run as a program, it writes what the test finds on its disk: a calendar
file to import, and reminders of which one is due.

Usage: calendar_standin.py <calendar.ics> <reminders>"""

import base64
import datetime
import http.server
import json
import os
import re
import secrets
import sys
import time
import urllib.parse

import mail_standin

BUILD = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "build")
PASSWORD = os.path.join(BUILD, "calendar-test-password")
# What the services were asked to change, for tools/check-calendar.sh.
LOG = os.path.join(BUILD, "calendar-test-server.log")


def log(text):
    with open(LOG, "a", encoding="utf-8") as f:
        f.write(text + "\n")


def day(n=0):
    """Monday of this week, and n days."""
    today = datetime.date.today()
    return today + datetime.timedelta(days=n - today.weekday())


def ics(uid, title, start, end, extra=""):
    """An event of the week; times are strings such as "T100000", in Rome."""
    def field(name, v):
        d, t = v
        return f"{name};TZID=Europe/Rome:{d:%Y%m%d}{t}" if t else f"{name};VALUE=DATE:{d:%Y%m%d}"
    return ("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//stand-in//EN\r\nBEGIN:VEVENT\r\n"
            f"UID:{uid}\r\nDTSTAMP:20260101T000000Z\r\n{field('DTSTART', start)}\r\n{field('DTEND', end)}\r\n"
            f"SUMMARY:{title}\r\n{extra}END:VEVENT\r\nEND:VCALENDAR\r\n")


class State:
    def __init__(self):
        self.reset_dav()
        self.polls = 0
        self.device = None
        self.refresh = set()
        self.access = set()
        self.graph = {}
        self.reset_graph()

    def reset_dav(self):
        self.files = {}
        self.put("/dav/anna/home/1.ics", ics("one@stand-in", "Dentista", (day(2), "T100000"), (day(2), "T110000"),
                                             "LOCATION:Via Roma 1\r\n"))
        self.put("/dav/anna/home/2.ics", ics("two@stand-in", "Palestra", (day(0), "T080000"), (day(0), "T090000"),
                                             "RRULE:FREQ=WEEKLY;BYDAY=MO,TH\r\n"))
        self.put("/dav/anna/shared/1.ics", ics("three@stand-in", "Compleanno di Bruno", (day(4), ""), (day(5), "")))

    def put(self, path, text):
        self.files[path] = (text, '"' + secrets.token_hex(6) + '"')
        return self.files[path][1]

    def reset_graph(self):
        self.graph = {}
        self.add({"subject": "Riunione settimanale", "isAllDay": False,
                  "start": {"dateTime": f"{day(1)}T08:30:00", "timeZone": "UTC"},
                  "end": {"dateTime": f"{day(1)}T10:30:00", "timeZone": "UTC"},
                  "location": {"displayName": "Sala 2"}, "isReminderOn": True, "reminderMinutesBeforeStart": 15})

    def add(self, e):
        e = dict({"isCancelled": False, "attendees": [], "bodyPreview": ""}, **e)
        e["id"] = "AAMk" + secrets.token_hex(8) + "="
        self.graph[e["id"]] = e
        return e


STATE = State()


def multistatus(responses):
    out = ('<?xml version="1.0" encoding="utf-8"?><D:multistatus xmlns:D="DAV:" '
           'xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:A="http://apple.com/ns/ical/">')
    for href, prop in responses:
        out += (f"<D:response><D:href>{href}</D:href><D:propstat><D:prop>{prop}</D:prop>"
                "<D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>")
    return (out + "</D:multistatus>").encode()


def escape(s):
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def collection(name, color, write):
    may = "<D:privilege><D:read/></D:privilege>" + ("<D:privilege><D:write/></D:privilege>" if write else "")
    return ("<D:resourcetype><D:collection/><C:calendar/></D:resourcetype>"
            f"<D:displayname>{name}</D:displayname><A:calendar-color>{color}</A:calendar-color>"
            f"<D:current-user-privilege-set>{may}</D:current-user-privilege-set>"
            '<C:supported-calendar-component-set><C:comp name="VEVENT"/></C:supported-calendar-component-set>')


class CalendarHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send(self, status, body=b"", ctype="application/xml; charset=utf-8", headers=()):
        self.send_response(status)
        if body:
            self.send_header("Content-Type", ctype)
        for k, v in headers:
            self.send_header(k, v)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def json(self, status, obj):
        self.send(status, json.dumps(obj).encode(), "application/json")

    def handle_all(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        path = urllib.parse.urlsplit(self.path).path
        if path == "/feed/private/basic.ics":
            return self.feed()
        if path.startswith("/graph/"):
            # Each app has a registration of its own, and its tokens open
            # nothing of the other's.
            mail = (b"client_id=" + mail_standin.CLIENT.encode() in body.split(b"&")
                    or self.headers.get("Authorization", "").removeprefix("Bearer ") in mail_standin.BOX.access)
            if mail:
                with mail_standin.BOX.lock:
                    return mail_standin.graph(self, path[len("/graph"):], body)
            return self.graph(path[len("/graph"):], body.decode())
        if path == "/.well-known/caldav" or path.startswith("/dav/"):
            return self.dav(path, body.decode())
        self.send(404)

    do_GET = do_PUT = do_POST = do_PATCH = do_DELETE = do_PROPFIND = do_REPORT = handle_all

    # ---- a published calendar

    def feed(self):
        if self.headers.get("Authorization"):
            log("a password was sent to the published calendar")
            return self.send(400)
        tag = f'"{day()}"'
        if self.headers.get("If-None-Match") == tag:
            return self.send(304)
        text = ics("feed@stand-in", "Consegna progetto", (day(3), ""), (day(5), ""))
        text = text.replace("PRODID", "X-WR-CALNAME:Famiglia\r\nPRODID", 1)
        self.send(200, text.encode(), "text/calendar; charset=utf-8", [("ETag", tag)])

    # ---- CalDAV

    def dav(self, path, body):
        with open(PASSWORD) as f:
            want = "Basic " + base64.b64encode(b"anna:" + f.read().strip().encode()).decode()
        if self.headers.get("Authorization") != want:
            log("wrong password")
            return self.send(401, headers=[("WWW-Authenticate", 'Basic realm="stand-in"')])
        if path == "/.well-known/caldav":
            STATE.reset_dav()
            return self.send(301, headers=[("Location", "/dav/")])
        if self.command == "PROPFIND":
            if path == "/dav/":
                return self.multi([(path, "<D:current-user-principal><D:href>/dav/anna/</D:href></D:current-user-principal>")])
            if path == "/dav/anna/" and self.headers.get("Depth") == "0":
                return self.multi([(path, "<C:calendar-home-set><D:href>/dav/anna/</D:href></C:calendar-home-set>")])
            if path == "/dav/anna/":
                return self.multi([(path, "<D:resourcetype><D:collection/></D:resourcetype>"),
                                   ("/dav/anna/home/", collection("Casa", "#16A34AFF", True)),
                                   ("/dav/anna/shared/", collection("Compleanni", "#DB2777FF", False))])
            return self.send(404)
        if self.command == "REPORT":
            hrefs = re.findall(r"<d:href>([^<]+)</d:href>", body)
            if "calendar-multiget" in body:
                return self.multi([(h, f"<D:getetag>{STATE.files[h][1]}</D:getetag>"
                                       f"<C:calendar-data>{escape(STATE.files[h][0])}</C:calendar-data>")
                                   for h in hrefs if h in STATE.files])
            return self.multi([(h, f"<D:getetag>{f[1]}</D:getetag>") for h, f in STATE.files.items() if h.startswith(path)])
        if not path.startswith("/dav/anna/home/") or not path.endswith(".ics"):
            return self.send(403)
        have = STATE.files.get(path)
        if (self.headers.get("If-None-Match") == "*" and have) or \
                (self.headers.get("If-Match") and (not have or have[1] != self.headers["If-Match"])):
            return self.send(412)
        if self.command == "DELETE":
            STATE.files.pop(path, None)
            log("event deleted")
            return self.send(204)
        if self.command == "PUT" and body.startswith("BEGIN:VCALENDAR\r\n") and "\r\nMETHOD:" not in body:
            STATE.put(path, body)
            title = re.search(r"\r\nSUMMARY:([^\r]*)", body)
            log(f"event saved: '{title.group(1) if title else ''}', {body.count('BEGIN:VEVENT')} part(s)")
            return self.send(204 if have else 201)
        self.send(400)

    def multi(self, responses):
        self.send(207, multistatus(responses))

    # ---- Microsoft

    def graph(self, path, body):
        if path in ("/devicecode", "/token"):
            form = {k: v[0] for k, v in urllib.parse.parse_qs(body).items()}
            if form.get("client_id") != "stand-in":
                return self.json(400, {"error": "invalid_client"})
            if path == "/devicecode":
                if form.get("scope") != "https://graph.microsoft.com/Calendars.ReadWrite offline_access":
                    return self.json(400, {"error": "invalid_scope"})
                STATE.device, STATE.polls = secrets.token_hex(16), 0
                STATE.reset_graph()
                return self.json(200, {"device_code": STATE.device, "user_code": "FODDI2026",
                                       "verification_uri": "https://microsoft.com/devicelogin",
                                       "expires_in": 900, "interval": 1})
            if form.get("grant_type") == "refresh_token" and form.get("refresh_token") in STATE.refresh:
                # A new one each time, as Microsoft does.
                STATE.refresh.discard(form["refresh_token"])
                return self.tokens()
            if STATE.device and form.get("device_code") == STATE.device:
                STATE.polls += 1
                if STATE.polls < 2:
                    return self.json(400, {"error": "authorization_pending"})
                STATE.device = None
                return self.tokens()
            return self.json(400, {"error": "invalid_grant"})
        if self.headers.get("Authorization", "").removeprefix("Bearer ") not in STATE.access:
            return self.json(401, {"error": {"code": "InvalidAuthenticationToken"}})
        if path == "/me/calendars":
            return self.json(200, {"value": [{"id": "work=", "name": "Lavoro", "hexColor": "#0EA5E9", "canEdit": True}]})
        if path == "/me/calendars/work%3D/calendarView":
            return self.json(200, {"value": list(STATE.graph.values())})
        if path == "/me/calendars/work%3D/events" and self.command == "POST":
            e = STATE.add(json.loads(body))
            log(f"Graph event created: '{e['subject']}'")
            return self.json(201, e)
        m = re.fullmatch(r"/me/events/(.+)", path)
        e = STATE.graph.get(urllib.parse.unquote(m.group(1))) if m else None
        if not e:
            return self.json(404, {"error": {"code": "ErrorItemNotFound"}})
        if self.command == "DELETE":
            del STATE.graph[e["id"]]
            log("Graph event deleted")
            return self.send(204)
        change = json.loads(body)
        e.update(change)
        log(f"Graph event changed: {', '.join(sorted(change))}")
        self.json(200, e)

    def tokens(self):
        access, refresh = secrets.token_urlsafe(24), secrets.token_urlsafe(24)
        STATE.access.add(access)
        STATE.refresh.add(refresh)
        self.json(200, {"token_type": "Bearer", "expires_in": 3600, "access_token": access, "refresh_token": refresh})


def exported_calendar():
    """A calendar as a university would export it: a lecture every week,
    a repeated title with accents, a reminder, a holiday over two weeks."""
    events = [
        ics("lecture@stand-in", "Analisi matematica", (day(0), "T090000"), (day(0), "T110000"),
            "LOCATION:Aula Magna\r\nRRULE:FREQ=WEEKLY\r\n"),
        ics("lab@stand-in", "Laboratorio di città", (day(0), "T100000"), (day(0), "T123000")),
        ics("office@stand-in", "Ricevimento", (day(2), "T150000"), (day(2), "T153000")),
        ics("exam@stand-in", "Esame di fisica", (day(11), "T100000"), (day(11), "T120000"),
            "BEGIN:VALARM\r\nACTION:DISPLAY\r\nTRIGGER:-PT1H\r\nEND:VALARM\r\n"),
        ics("holiday@stand-in", "Vacanza in montagna", (day(5), ""), (day(9), "")),
    ]
    body = "".join(re.search(r"BEGIN:VEVENT.*END:VEVENT\r\n", e, re.S).group(0) for e in events)
    return ("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//stand-in//EN\r\nX-WR-CALNAME:Università\r\n"
            + body + "END:VCALENDAR\r\n")


if __name__ == "__main__":
    with open(sys.argv[1], "w", newline="", encoding="utf-8") as out:
        out.write(exported_calendar())
    now = int(time.time())
    with open(sys.argv[2], "w", newline="", encoding="utf-8") as out:
        out.write(f"{now - 86400}\t{now - 80000}\tFinito ieri\n")
        out.write(f"{now - 600}\t{now + 7200}\tDentista in centro\n")
        out.write(f"{now + 86400}\t{now + 90000}\tDomani\n")
