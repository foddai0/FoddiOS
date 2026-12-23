#!/usr/bin/env python3
"""Checks from the host that the permissions of folders on a FoddiFS volume
hold for everybody who comes over the network: the web panel, SMB and NFS.

Usage: permissions-check.py SERIAL_LOG PANEL_PORT SMB_PORT PORTMAP_PORT NFS_PORT

Runs while QEMU is up, on the disk test-foddifs leaves after its power cut
(the volume Archivio). The administrator shares the folder Casa of the
volume with anna and with the group famiglia (bruno is in it), both to read
and write, then gives folders inside it their own permissions:

  Casa            as the share: anna and bruno write
    Comune        nothing of its own: follows Casa
    Anna          anna writes, nobody else
      Lettere     nothing of its own: follows Anna
    Ricordi       anna writes, famiglia reads

Uses the clients of webadmin-check.py, smb-check.py and nfs-check.py.
"""

import importlib
import os
import pty
import re
import select
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
web = importlib.import_module("webadmin-check")
smb = importlib.import_module("smb-check")
nfs = importlib.import_module("nfs-check")
check, form = web.check, web.form
UPLOAD = {"X-Foddi-Upload": "1"}


def set_up(log, port):
    """The administrator's password, the users, the share and the folders;
    returns the signed-in panels and the users' passwords."""
    code = web.wait_for_code(log)
    check(code is not None, "setup code printed")
    p = web.Panel(port)
    status, _, _ = p.request("POST", "/setup", form(code=code, password=web.PASSWORD, password2=web.PASSWORD))
    check(status == 303 and p.cookie, "administrator signed in")
    check(nfs.wait_for(log, "disk-check: journal: done", 170), "the volume was checked after the power cut")
    users = {name: os.urandom(9).hex() for name in ("anna", "bruno")}
    p.request("POST", "/users?op=group-add", form(name="famiglia"))
    for name, pw in users.items():
        status, _, _ = p.request("POST", "/users?op=add", form(name=name, password=pw, password2=pw))
        check(status == 303, f"user {name} added")
    p.request("POST", "/users?op=groups&u=2", form(g0="on"))
    status, loc, _ = p.request("POST", "/manage/?op=add", form(name="Casa", on="Archivio", path="Casa"))
    check(status == 303 and loc == "/manage/Casa", "folder Casa of the volume shared")
    status, _, _ = p.request("POST", "/manage/Casa?op=save", form(u1="write", u2="none", g0="write", nfs="on"))
    check(status == 303, "anna and famiglia read and write in Casa")
    for at, name in (("", "Comune"), ("", "Anna"), ("Anna/", "Lettere"), ("", "Ricordi")):
        status, _, _ = p.request("POST", f"/shares/Casa/{at}?op=mkdir", form(name=name))
        check(status == 303, f"folder {at}{name} made")
    panels = {}
    for name, pw in users.items():
        panels[name] = web.Panel(port)
        status, _, _ = panels[name].request("POST", "/login", form(user=name, password=pw))
        check(status == 303 and panels[name].cookie, f"{name} signs in")
    for path in ("Comune/a.txt", "Anna/diario.txt", "Anna/Lettere/uno.txt", "Ricordi/mare.txt"):
        status, _, _ = panels["bruno"].request("PUT", f"/shares/Casa/{path}", b"Prima\n", headers=UPLOAD)
        check(status == 201, f"while all is open bruno writes {path}")
    return p, panels, users


def close_folders(p):
    status, _, page = p.request("GET", "/manage/Casa")
    check(status == 200 and b"?folder=Anna\"" in page and page.count(b"Same as above") == 3,
          "the share's page lists its three folders")
    status, loc, _ = p.request("POST", "/manage/Casa?op=folder&folder=Anna", form(u1="write", u2="none", g0="none", own="1"))
    check(status == 303 and loc == "/manage/Casa", "Anna: for anna only")
    status, _, _ = p.request("POST", "/manage/Casa?op=folder&folder=Ricordi", form(u1="write", u2="none", g0="read", own="1"))
    check(status == 303, "Ricordi: anna writes, famiglia reads")
    status, _, page = p.request("GET", "/manage/Casa")
    check(b"<td>anna</td>" in page and b"<td>anna, @famiglia (read only)</td>" in page, "the page shows who may open them")
    status, _, page = p.request("GET", "/manage/Casa?folder=Anna")
    check(status == 200 and b"?folder=Anna%2FLettere\"" in page and b"This folder has its own access" in page,
          "the page of the folder Anna")
    status, _, _ = p.request("GET", "/manage/Casa?folder=../Documenti")
    check(status == 404, "a folder outside the share refused")


def check_panel(panels):
    anna, bruno = panels["anna"], panels["bruno"]
    status, _, data = anna.request("GET", "/shares/Casa/Anna/Lettere/uno.txt")
    check(status == 200 and data == b"Prima\n", "panel: anna reads in Anna/Lettere")
    status, _, _ = anna.request("PUT", "/shares/Casa/Anna/diario.txt", b"Di Anna\n", headers=UPLOAD)
    check(status == 201, "panel: anna writes in Anna")
    for path in ("Anna/", "Anna/diario.txt", "Anna/Lettere/", "Anna/Lettere/uno.txt"):
        status, _, page = bruno.request("GET", f"/shares/Casa/{path}")
        check(status != 200 and b"Prima" not in page and b"Di Anna" not in page and b"uno.txt" not in page,
              f"panel: bruno cannot open {path}")
    status, _, _ = bruno.request("PUT", "/shares/Casa/Anna/bruno.txt", b"no", headers=UPLOAD)
    check(status != 201, "panel: bruno cannot write in Anna")
    status, _, _ = bruno.request("POST", "/shares/Casa/Anna/diario.txt?op=delete", "")
    check(status == 403, "panel: bruno cannot delete in Anna")
    status, _, data = bruno.request("GET", "/shares/Casa/Ricordi/mare.txt")
    check(status == 200 and data == b"Prima\n", "panel: bruno reads in Ricordi")
    status, _, _ = bruno.request("PUT", "/shares/Casa/Ricordi/mare.txt", b"no", headers=UPLOAD)
    check(status != 201, "panel: bruno cannot write in Ricordi")
    status, _, _ = bruno.request("PUT", "/shares/Casa/Comune/b.txt", b"Di Bruno\n", headers=UPLOAD)
    check(status == 201, "panel: bruno writes in Comune")
    status, _, _ = bruno.request("GET", "/manage/Casa?folder=Anna")
    check(status == 403, "panel: bruno cannot open the page of permissions")


def check_smb(port, users):
    def run(user, commands, cwd=None):
        return smb.smb(port, commands, user=user, password=users.get(user, smb.PASSWORD), share="Casa", cwd=cwd)

    with tempfile.TemporaryDirectory() as tmp:
        with open(os.path.join(tmp, "nuovo.txt"), "w") as f:
            f.write("Via SMB\n")
        rc, out = run("anna", r"cd Anna\Lettere; put nuovo.txt; get uno.txt uno.txt; ls", tmp)
        check(rc == 0 and "nuovo.txt" in out and os.path.exists(os.path.join(tmp, "uno.txt")), "SMB: anna reads and writes in Anna")
        for commands in (r"ls Anna\*", r"get Anna\diario.txt x.txt", r"get Anna\Lettere\uno.txt x.txt",
                         r"put nuovo.txt Anna\no.txt", r"del Anna\diario.txt", r"rename Anna\diario.txt Comune\preso.txt",
                         r"rename Anna Presa", r"put nuovo.txt Ricordi\no.txt", r"put nuovo.txt Ricordi\mare.txt",
                         r"del Ricordi\mare.txt"):
            rc, out = run("bruno", commands, tmp)
            check("ACCESS_DENIED" in out and not os.path.exists(os.path.join(tmp, "x.txt")), f"SMB: bruno refused: {commands}")
        rc, out = run("bruno", r"get Ricordi\mare.txt mare.txt; put nuovo.txt Comune\smb.txt; ls Comune\*", tmp)
        check(rc == 0 and open(os.path.join(tmp, "mare.txt")).read() == "Prima\n" and "smb.txt" in out,
              "SMB: bruno reads in Ricordi, writes in Comune")
        rc, out = run("admin", r"get Anna\diario.txt admin.txt", tmp)
        check(rc == 0 and open(os.path.join(tmp, "admin.txt")).read() == "Di Anna\n", "SMB: the administrator opens Anna")


def check_nfs(panel_port, pm_port, port, admin):
    ok, _ = nfs.panel_nfs(panel_port, "on")
    check(ok, "NFS turned on")

    def url(path):
        return f"nfs://127.0.0.1/{path}?nfsport={port}&mountport={port}&version=3"

    def cat(path):
        return nfs.libnfs(["nfs-cat", url(path)], port)

    rc, out = cat("Casa/Comune/a.txt")
    check(rc == 0 and b"Prima" in out, "NFS: Comune is open")
    # Through the share and through the volume.
    for path in ("Casa/Anna/diario.txt", "Casa/Anna/Lettere/uno.txt", "Casa/Ricordi/mare.txt",
                 "Archivio/Casa/Anna/diario.txt", "Archivio/Casa/Ricordi/mare.txt"):
        rc, out = cat(path)
        check(rc != 0 and b"Prima" not in out and b"Di Anna" not in out, f"NFS: {path} is closed")
    with tempfile.NamedTemporaryFile() as f:
        f.write(b"no")
        f.flush()
        rc, _ = nfs.libnfs(["nfs-cp", f.name, url("Casa/Anna/nfs.txt")], port)
        check(rc != 0, "NFS: nothing can be written in Anna")
    # Closed while a client goes on reading: at most some seconds later.
    status, _, _ = admin.request("POST", "/manage/Casa?op=folder&folder=Comune", form(u1="write", g0="write", own="1"))
    check(status == 303, "Comune: for anna and famiglia only")
    time.sleep(4)
    rc, out = cat("Casa/Comune/a.txt")
    check(rc != 0 and b"Prima" not in out, "NFS: Comune is closed now")


class SmbSession:
    """One smbclient kept connected to a share, on a terminal of its own:
    it shows its prompt only there."""

    def __init__(self, port, user, password, share):
        self.tty, side = pty.openpty()
        self.p = subprocess.Popen(
            ["smbclient", "//127.0.0.1/" + share, "-p", str(port), "-U", user + "%" + password, "-m", "SMB3_11",
             "--option=client min protocol=SMB2_02", "--option=client signing=required"],
            stdin=side, stdout=side, stderr=side, env=dict(os.environ, TERM="dumb"))
        os.close(side)
        self.answer("")

    def answer(self, command):
        """What smbclient prints after `command`, up to its next prompt."""
        out, end = "", time.time() + 30
        done = re.compile(re.escape(command) + r".*smb: [^\n]*> $", re.S)
        while not done.search(out) and time.time() < end:
            if select.select([self.tty], [], [], 1)[0]:
                try:
                    out += os.read(self.tty, 4096).decode(errors="replace")
                except OSError:  # smbclient ended
                    break
        return out

    def run(self, command):
        os.write(self.tty, command.encode() + b"\n")
        return self.answer(command)

    def end(self):
        self.p.kill()
        self.p.wait()
        os.close(self.tty)


def check_open_connections(admin, users, port):
    """A connection that is already there follows the changes of a share."""
    for name in ("Uno", "Due"):
        status, _, _ = admin.request("POST", "/manage/?op=add", form(name=name, on="Archivio", path=name))
        check(status == 303, f"folder {name} shared")
    admin.request("PUT", "/shares/Uno/uno.txt", b"Uno\n", headers=UPLOAD)
    admin.request("PUT", "/shares/Due/due.txt", b"Due\n", headers=UPLOAD)

    def sign_in():
        rc, _ = smb.smb(port, "ls", share="Casa")
        check(rc == 0, "the administrator connects")

    admin.request("POST", "/manage/Uno?op=save", form(u2="write"))
    s = SmbSession(port, "bruno", users["bruno"], "Uno")
    check("uno.txt" in s.run("ls") and "NT_STATUS" not in s.run("mkdir prima"), "SMB: bruno reads and writes in Uno")
    admin.request("POST", "/manage/Uno?op=save", form(u2="read"))
    sign_in()
    check("ACCESS_DENIED" in s.run("mkdir dopo") and "uno.txt" in s.run("ls"), "SMB: his open connection only reads now")
    # Uno is no longer shared; the list of shares changes.
    admin.request("POST", "/manage/Uno?op=remove", "")
    admin.request("POST", "/manage/?op=add", form(name="Tre", on="Archivio", path="Due"))
    sign_in()
    out = s.run("ls")
    check("due.txt" not in out and "NT_STATUS" in out, "SMB: his connection to Uno ended with the share")
    s.end()
    admin.request("POST", "/manage/Due?op=save", form(u2="write"))
    s = SmbSession(port, "bruno", users["bruno"], "Due")
    check("due.txt" in s.run("ls"), "SMB: bruno opens Due")
    admin.request("POST", "/manage/Due?op=save", form(u2="none"))
    sign_in()
    out = s.run("ls")
    check("due.txt" not in out and "NT_STATUS" in out, "SMB: his connection ended with his access")
    s.end()


def check_change(admin, panels, users, port):
    """Numbers are not reused, and a folder can follow the one above again."""
    pw = os.urandom(9).hex()
    status, _, _ = admin.request("POST", "/users?op=remove&u=1", "")
    check(status == 303, "anna removed")
    admin.request("POST", "/users?op=add", form(name="anna", password=pw, password2=pw))
    admin.request("POST", "/manage/Casa?op=save", form(u1="write", u2="none", g0="write", nfs="on"))
    status, _, page = admin.request("GET", "/manage/Casa?folder=Anna")
    check(status == 200, "the folder Anna is still there")
    other = web.Panel(port)
    status, _, _ = other.request("POST", "/login", form(user="anna", password=pw))
    check(status == 303, "a new user of the name anna signs in")
    status, _, _ = other.request("GET", "/shares/Casa/Comune/a.txt")
    check(status != 200, "the new anna does not get what the old one could open")
    status, _, _ = admin.request("POST", "/manage/Casa?op=folder&folder=Anna", form(own="0"))
    check(status == 303, "Anna follows Casa again")
    status, _, data = panels["bruno"].request("GET", "/shares/Casa/Anna/Lettere/uno.txt")
    check(status == 200 and data == b"Prima\n", "bruno opens Anna again")


def main():
    log, panel_port, smb_port, pm_port, nfs_port = sys.argv[1], *map(int, sys.argv[2:6])
    admin, panels, users = set_up(log, panel_port)
    close_folders(admin)
    check_panel(panels)
    check_smb(smb_port, users)
    check_nfs(panel_port, pm_port, nfs_port, admin)
    check_open_connections(admin, users, smb_port)
    check_change(admin, panels, users, panel_port)
    status, _, page = admin.request("GET", "/manage/Casa?folder=Ricordi", lang="it-IT,it;q=0.9")
    check(status == 200 and "Questa cartella ha un accesso proprio".encode() in page, "the page in Italian")
    print("permissions-check: all checks passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
