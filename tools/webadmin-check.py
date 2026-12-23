#!/usr/bin/env python3
"""Drives the web administration panel from the host.

Waits for webadmin's setup code in the serial log, then talks to the panel
through the QEMU port forward on 127.0.0.1:`port`: setup (wrong code, then
the right one), overview, file listing, download, new folder, upload of a
300 KB file and its download, a refused upload without the panel's header,
delete, sign out, a wrong password and signing in again.

Then accounts (S6): a group and two users, two shared folders with
different access; each user signs in and sees and changes only what
they were given. The users' passwords are made at random and written
to `<serial-log>.users` for smb-check.py and nfs-check.py.

With a third argument, the same panel over HTTPS on 127.0.0.1:`tls-port`:
the certificate is the one whose fingerprint webadmin logged, a client
that trusts it connects, signs in, uploads and downloads; "HTTPS only"
sends plain HTTP there, and is turned off again.

Usage: webadmin-check.py <serial-log> <port> [<tls-port>]
"""
import hashlib
import http.client
import json
import os
import re
import secrets
import ssl
import sys
import time

# The administrator password of the test machine: made up for each run by
# the Makefile, never kept in the repository.
PASSWORD = os.environ.get("FODDIOS_TEST_PASSWORD") or sys.exit("set FODDIOS_TEST_PASSWORD (the Makefile does)")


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
    def __init__(self, port, tls=None):
        self.port = port
        self.tls = tls
        self.cookie = None
        self.conn = self.connect()

    def connect(self):
        if self.tls:
            return http.client.HTTPSConnection("127.0.0.1", self.port, timeout=60, context=self.tls)
        return http.client.HTTPConnection("127.0.0.1", self.port, timeout=60)

    def request(self, method, path, body=None, headers=None, lang="en"):
        scheme = "https" if self.tls else "http"
        h = {"Accept-Language": lang, "Origin": f"{scheme}://127.0.0.1:{self.port}"}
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
                self.conn = self.connect()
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


def form(**fields):
    from urllib.parse import urlencode
    return urlencode(fields)


def check_accounts(log, p, port):
    """Users, groups and shared folders, as the administrator `p` sets
    them up and as each user then sees them."""
    users = {"anna": secrets.token_urlsafe(12), "bruno": secrets.token_urlsafe(12)}
    with open(log + ".users", "w") as f:
        json.dump(users, f)
    status, _, page = p.request("GET", "/users")
    check(status == 200 and b"<b>admin</b>" in page, "users page lists admin")
    status, loc, _ = p.request("POST", "/users?op=group-add", form(name="famiglia"))
    check(status == 303 and loc == "/users", "group added")
    for name, pw in users.items():
        status, loc, _ = p.request("POST", "/users?op=add", form(name=name, password=pw, password2=pw))
        check(status == 303 and loc == "/users", f"user {name} added")
    status, _, page = p.request("POST", "/users?op=add", form(name="Anna", password="x" * 8, password2="x" * 8))
    check(status == 400 and b"already taken" in page, "same name refused")
    status, _, page = p.request("POST", "/users?op=add", form(name="../x", password="x" * 8, password2="x" * 8))
    check(status == 400, "bad user name refused")
    # Slots: admin 0, anna 1, bruno 2; group famiglia 0.
    status, loc, _ = p.request("POST", "/users?op=groups&u=2", form(g0="on"))
    check(status == 303, "bruno joins famiglia")
    status, _, page = p.request("GET", "/users")
    check(b'<td><b>famiglia</b></td><td class="muted">bruno</td>' in page, "group lists bruno")
    status, loc, _ = p.request("POST", "/manage/?op=add", form(name="Anna", on="disk", path="Utenti/anna"))
    check(status == 303 and loc == "/manage/Anna", "shared folder Anna made")
    status, loc, _ = p.request("POST", "/manage/Anna?op=save", form(u1="write", u2="none", g0="none"))
    check(status == 303, "Anna: read and write for anna only")
    status, loc, _ = p.request("POST", "/manage/?op=add", form(name="Foto", on="disk", path="Foto"))
    check(status == 303, "shared folder Foto made")
    status, loc, _ = p.request("POST", "/manage/Foto?op=save", form(u1="write", u2="none", g0="read", nfs="on"))
    check(status == 303, "Foto: anna writes, famiglia reads, NFS on")
    status, _, page = p.request("POST", "/manage/?op=add", form(name="Sistema", on="disk", path="FoddiOS"))
    check(status == 400, "system folder cannot be shared")
    status, _, page = p.request("GET", "/manage/")
    check(status == 200 and b"Utenti/anna" in page and b"@famiglia (read only)" in page, "sharing page")

    anna = Panel(port)
    status, loc, _ = anna.request("POST", "/login", form(user="anna", password=users["anna"]))
    check(status == 303 and anna.cookie, "anna signs in")
    status, loc, _ = anna.request("GET", "/")
    check(status == 303 and loc == "/shares/", "anna goes to her shared folders")
    status, _, page = anna.request("GET", "/shares/")
    check(status == 200 and b"/shares/Anna/" in page and b"/shares/Foto/" in page, "anna sees Anna and Foto")
    check(b"/files/" not in page and b"/users" not in page, "anna has no administrator tabs")
    for path in ("/files/", "/users", "/manage/"):
        status, _, _ = anna.request("GET", path)
        check(status == 403, f"anna cannot open {path}")
    note = "Il diario di Anna\n".encode()
    status, _, _ = anna.request("PUT", "/shares/Anna/diario.txt", note, headers={"X-Foddi-Upload": "1"})
    check(status == 201, "anna uploads to Anna")
    status, _, data = anna.request("GET", "/shares/Anna/diario.txt")
    check(status == 200 and data == note, "anna reads it back")
    status, _, _ = anna.request("PUT", "/shares/Foto/mare.txt", b"Foto del mare\n", headers={"X-Foddi-Upload": "1"})
    check(status == 201, "anna uploads to Foto")
    status, _, _ = anna.request("GET", "/shares/Anna/../Foto/mare.txt")
    check(status in (403, 404), "dot-dot out of a share refused")

    bruno = Panel(port)
    status, _, _ = bruno.request("POST", "/login", form(user="bruno", password=users["anna"]))
    check(status == 401, "bruno with anna's password refused")
    status, _, _ = bruno.request("POST", "/login", form(user="bruno", password=users["bruno"]))
    check(status == 303 and bruno.cookie, "bruno signs in")
    status, _, page = bruno.request("GET", "/shares/")
    check(b"/shares/Foto/" in page and b"/shares/Anna/" not in page, "bruno only sees Foto")
    status, _, page = bruno.request("GET", "/shares/Foto/")
    check(status == 200 and b"mare.txt" in page and b"op=delete" not in page, "Foto is read only for bruno")
    status, _, _ = bruno.request("PUT", "/shares/Foto/bruno.txt", b"no", headers={"X-Foddi-Upload": "1"})
    check(status == 403, "bruno cannot upload to Foto")
    status, _, _ = bruno.request("POST", "/shares/Foto/mare.txt?op=delete", "")
    check(status == 403, "bruno cannot delete in Foto")
    status, _, _ = bruno.request("GET", "/shares/Anna/diario.txt")
    check(status == 404, "bruno cannot open Anna")
    # bruno changes his password; the old one stops working.
    new = secrets.token_urlsafe(12)
    status, _, _ = bruno.request("POST", "/password", form(current=users["bruno"], password=new, password2=new))
    check(status == 303 and bruno.cookie, "bruno changes his password")
    users["bruno"] = new
    with open(log + ".users", "w") as f:
        json.dump(users, f)
    status, _, _ = Panel(port).request("POST", "/login", form(user="bruno", password=new))
    check(status == 303, "the new password works")


def check_https(log, port, http_port):
    with open(log, "rb") as f:
        m = re.search(rb"webadmin: certificate SHA-256 ([0-9A-F:]{95})", f.read())
    check(m is not None, "certificate fingerprint logged")
    pem = ssl.get_server_certificate(("127.0.0.1", port))
    der = ssl.PEM_cert_to_DER_cert(pem)
    fp = ":".join(f"{b:02X}" for b in hashlib.sha256(der).digest())
    check(fp == m.group(1).decode(), "HTTPS serves the logged certificate")
    try:
        from cryptography import x509
        cert = x509.load_der_x509_certificate(der)
        ips = [str(i) for i in cert.extensions.get_extension_for_class(x509.SubjectAlternativeName)
               .value.get_values_for_type(x509.IPAddress)]
        check("10.0.2.15" in ips, "certificate names the server's address")
    except ImportError:
        print("skip: python cryptography not installed")
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    ctx.check_hostname = False  # the forward is 127.0.0.1, the name 10.0.2.15
    ctx.load_verify_locations(cadata=pem)
    p = Panel(port, ctx)
    status, loc, _ = p.request("POST", "/login", f"password={PASSWORD}")
    check(status == 303 and p.cookie, "signed in over HTTPS")
    status, _, page = p.request("GET", "/")
    check(status == 200 and b"https://10.0.2.15" in page and m.group(1) in page,
          "overview over HTTPS shows the address and the fingerprint")
    check(p.conn.sock.version() == "TLSv1.3", "TLS 1.3")
    blob = os.urandom(200_000)
    status, _, _ = p.request("PUT", "/files/Dal%20web/sicuro.bin", blob, headers={"X-Foddi-Upload": "1"})
    check(status == 201, "upload 200 KB over HTTPS")
    status, _, data = p.request("GET", "/files/Dal%20web/sicuro.bin?download=1")
    check(status == 200 and data == blob, "download it back over HTTPS")
    status, loc, _ = p.request("POST", "/files/Dal%20web/sicuro.bin?op=delete", "")
    check(status == 303, "delete it over HTTPS")
    # HTTPS only: plain HTTP is sent to the encrypted address.
    plain = Panel(http_port)
    status, loc, _ = plain.request("POST", "/login", f"password={PASSWORD}")
    check(status == 303 and plain.cookie, "signed in over HTTP")
    status, loc, _ = plain.request("POST", "/security", "https_only=on")
    check(status == 303 and loc == "https://10.0.2.15/", "HTTPS only turned on")
    status, loc, _ = plain.request("GET", "/files/Dal%20web/?x=1")
    check(status == 301 and loc == "https://10.0.2.15/files/Dal%20web/?x=1", "plain HTTP redirected")
    status, _, _ = plain.request("POST", "/login", f"password={PASSWORD}")
    check(status == 403, "forms over plain HTTP refused")
    status, _, page = p.request("GET", "/")
    check(status == 200 and b"Allow plain HTTP too" in page, "overview shows HTTPS only")
    status, loc, _ = p.request("POST", "/security", "https_only=off")
    check(status == 303, "HTTPS only turned off over HTTPS")
    status, _, _ = plain.request("GET", "/")
    check(status == 200, "plain HTTP answers again")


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
    check(status == 401 and b"Wrong user name or password" in page, "wrong password refused")
    status, loc, _ = p.request("POST", "/login", f"password={PASSWORD}")
    check(status == 303 and p.cookie, "signed in again")
    status, _, _ = p.request("GET", "/files/Dal%20web/nota.txt")
    check(status == 200, "session works")
    check_accounts(log, p, port)
    if len(sys.argv) > 3:
        check_https(log, int(sys.argv[3]), port)
    print("webadmin-check: all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
