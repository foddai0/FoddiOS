#!/usr/bin/env python3
"""Drives the web administration panel from the host.

Waits for webadmin's setup code in the serial log, then talks to the panel
through the QEMU port forward on 127.0.0.1:`port`: setup (wrong code, then
the right one), overview, file listing, download, new folder, upload of a
300 KB file and its download, a refused upload without the panel's header,
delete, sign out, a wrong password and signing in again.

Usage: webadmin-check.py <serial-log> <port>
"""
import http.client
import os
import re
import sys
import time

PASSWORD = "foddios-test-pw"


def wait_for_code(log, limit=150):
    end = time.time() + limit
    while time.time() < end:
        try:
            with open(log, "rb") as f:
                m = re.search(rb"webadmin: setup code (\d{8})", f.read())
                if m:
                    return m.group(1).decode()
        except FileNotFoundError:
            pass
        time.sleep(0.5)
    return None


class Panel:
    def __init__(self, port):
        self.port = port
        self.cookie = None
        self.conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)

    def request(self, method, path, body=None, headers=None, lang="en"):
        h = {"Accept-Language": lang, "Origin": f"http://127.0.0.1:{self.port}"}
        if self.cookie:
            h["Cookie"] = self.cookie
        if isinstance(body, str):
            body = body.encode()
            h["Content-Type"] = "application/x-www-form-urlencoded"
        h.update(headers or {})
        for attempt in range(2):
            try:
                self.conn.request(method, path, body=body, headers=h)
                r = self.conn.getresponse()
                data = r.read()
                break
            except (http.client.HTTPException, OSError):
                # The server may close idle keep-alive connections.
                self.conn.close()
                self.conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=60)
                if attempt == 1:
                    raise
        cookie = r.getheader("Set-Cookie")
        if cookie:
            value = cookie.split(";")[0]
            self.cookie = None if value.endswith("=") else value
        return r.status, r.getheader("Location"), data


def check(cond, what):
    if not cond:
        print(f"FAILED: {what}")
        sys.exit(1)
    print(f"ok: {what}")


def main():
    log, port = sys.argv[1], int(sys.argv[2])
    code = wait_for_code(log)
    check(code is not None, "setup code printed")
    p = Panel(port)
    status, _, page = p.request("GET", "/", lang="it-IT,it;q=0.9")
    check(status == 200 and "Codice di configurazione".encode() in page, "setup page in Italian")
    status, _, page = p.request("POST", "/setup", f"code=00000000&password={PASSWORD}&password2={PASSWORD}")
    check(status == 400 and b"setup code is not correct" in page, "wrong setup code refused")
    status, _, _ = p.request("POST", "/files/?op=mkdir", "name=x", headers={"Origin": "http://evil.example"})
    check(status == 403, "form from another origin refused")
    status, loc, _ = p.request("POST", "/setup", f"code={code}&password={PASSWORD}&password2={PASSWORD}")
    check(status == 303 and loc == "/" and p.cookie, "password set, signed in")
    status, _, page = p.request("GET", "/")
    check(status == 200 and b"10.0.2.15" in page and b"Mounted" in page, "overview shows the address and the disk")
    check(b"\\\\10.0.2.15\\Disk" in page, "overview shows the network share")
    check(b" free of " in page, "overview shows the free space")
    status, _, page = p.request("GET", "/files/")
    check(status == 200 and b"hello.txt" in page and b"FoddiOS" not in page.split(b"<main>")[1].split(b"</h1>")[1],
          "listing shows hello.txt and hides FoddiOS")
    status, _, data = p.request("GET", "/files/hello.txt")
    check(status == 200 and "Ciao dal disco di FoddiOS!".encode() in data, "download hello.txt")
    status, _, _ = p.request("GET", "/files/FoddiOS/admin")
    check(status == 403, "system folder refused")
    status, _, _ = p.request("GET", "/files/../x")
    check(status in (403, 404), "dot-dot refused")
    status, loc, _ = p.request("POST", "/files/?op=mkdir", "name=Dal%20web")
    check(status == 303 and loc == "/files/", "new folder")
    blob = os.urandom(300_000)
    status, _, _ = p.request("PUT", "/files/Dal%20web/dati.bin", blob, headers={"X-Foddi-Upload": "1"})
    check(status == 201, "upload 300 KB")
    status, _, data = p.request("GET", "/files/Dal%20web/dati.bin?download=1")
    check(status == 200 and data == blob, "download the upload back")
    note = "Caricato dal pannello web di FoddiOS\n".encode()
    status, _, _ = p.request("PUT", "/files/Dal%20web/nota.txt", note, headers={"X-Foddi-Upload": "1"})
    check(status == 201, "upload a note")
    status, _, _ = p.request("PUT", "/files/Dal%20web/x.txt", b"no")
    check(status == 403, "upload without the panel's header refused")
    status, _, page = p.request("GET", "/files/Dal%20web/")
    check(status == 200 and b"dati.bin" in page and b"nota.txt" in page, "folder listing")
    status, loc, _ = p.request("POST", "/files/Dal%20web/dati.bin?op=delete", "")
    check(status == 303 and loc == "/files/Dal%20web/", "delete a file")
    status, _, _ = p.request("POST", "/files/Dal%20web?op=delete", "")
    check(status == 409, "non-empty folder not deleted")
    status, loc, _ = p.request("POST", "/logout", "")
    check(status == 303 and p.cookie is None, "signed out")
    status, loc, _ = p.request("GET", "/files/")
    check(status == 303 and loc == "/", "files need a session")
    status, _, page = p.request("POST", "/login", "password=wrong-password")
    check(status == 401 and b"Wrong password" in page, "wrong password refused")
    status, loc, _ = p.request("POST", "/login", f"password={PASSWORD}")
    check(status == 303 and p.cookie, "signed in again")
    status, _, _ = p.request("GET", "/files/Dal%20web/nota.txt")
    check(status == 200, "session works")
    print("webadmin-check: all checks passed")
    return 0


sys.exit(main())
