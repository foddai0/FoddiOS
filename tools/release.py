#!/usr/bin/env python3
"""Builds a signed FoddiOS update (ADR-0018) from an initrd.

    tools/release.py <initrd.tar> <key-file> <out-dir> [--build N] [--name X.Y.Z]
                     [--check-key <public-key-file>]
                     [--app <id>=<elf>:<version>]... [--app-build N]
                     [--keep-system <old manifest>] [--member <name>=<file>]...

Writes <out-dir>/initrd-<build>.tar and <out-dir>/manifest. The version
comes from the initrd's `version` member; --build and --name replace it
(the boot test uses them to make a newer copy of the same system). The
key file holds the Ed25519 private key as 64 hex digits; the release key
is never committed (tools/keys has only its public half; the test key
is made by tools/mktestkeys.sh in build/test-keys). Upload both files to <base>/stable/ on the update server.

Each --app adds a bundled app (ADR-0052): <out-dir>/app-<id>-<build>.elf and
an `app` line in the manifest. Its build is --app-build, or the system's.
--keep-system <old manifest> keeps the system lines of an earlier release
(an app-only update): the old system package must be uploaded again next
to the new manifest.

Each --member replaces one member of the initrd with a file (a fix to one
program, or the boot test's update that changes only some programs, which
FoddiOS applies without a restart, ADR-0053).
"""
import argparse
import hashlib
import io
import os
import tarfile

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("initrd")
    ap.add_argument("key")
    ap.add_argument("out")
    ap.add_argument("--build", type=int)
    ap.add_argument("--name")
    ap.add_argument("--check-key", help="public key file the private key must match")
    ap.add_argument("--app", action="append", default=[], help="<id>=<elf>:<version>")
    ap.add_argument("--app-build", type=int)
    ap.add_argument("--keep-system", help="manifest whose system lines to keep")
    ap.add_argument("--member", action="append", default=[], help="<name>=<file>")
    a = ap.parse_args()

    with tarfile.open(a.initrd, format=tarfile.USTAR_FORMAT) as src:
        members = [(m, src.extractfile(m).read() if m.isfile() else None) for m in src.getmembers()]
    replace = {}
    for spec in a.member:
        member, path = spec.split("=", 1)
        with open(path, "rb") as f:
            replace[member] = f.read()
    unknown = set(replace) - {m.name for m, _ in members}
    if unknown:
        raise SystemExit(f"release.py: no member {', '.join(sorted(unknown))} in {a.initrd}")
    version = next(d for m, d in members if m.name == "version").decode().split()
    if a.name:
        version[0] = a.name
    if a.build is not None:
        version[1] = str(a.build)
    line = " ".join(version)

    # Rebuild the archive the way the Makefile does (ustar, owner 0).
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as dst:
        for m, data in members:
            if m.name == "version":
                data = (line + "\n").encode()
                m.size = len(data)
            elif m.name in replace:
                data = replace[m.name]
                m.size = len(data)
            dst.addfile(m, io.BytesIO(data) if data is not None else None)
    package = buf.getvalue()

    os.makedirs(a.out, exist_ok=True)
    name = f"initrd-{version[1]}.tar"
    if a.keep_system:
        # An app-only update: the system lines of the earlier release.
        old = open(a.keep_system).read().splitlines()
        system = [l for l in old if l.split(" ", 1)[0] in ("version", "file", "size", "sha256")]
        if len(system) != 4:
            raise SystemExit(f"error: {a.keep_system} is not a manifest")
        body = "foddios-update 1\n" + "".join(l + "\n" for l in system)
        line = system[0].split(" ", 1)[1]
        version = line.split()
    else:
        with open(os.path.join(a.out, name), "wb") as f:
            f.write(package)
        body = (
            "foddios-update 1\n"
            f"version {line}\n"
            f"file {name}\n"
            f"size {len(package)}\n"
            f"sha256 {hashlib.sha256(package).hexdigest()}\n"
        )
    app_build = a.app_build if a.app_build is not None else int(version[1])
    for spec in a.app:
        app_id, rest = spec.split("=", 1)
        elf, app_version = rest.rsplit(":", 1)
        data = open(elf, "rb").read()
        file = f"app-{app_id}-{app_build}.elf"
        with open(os.path.join(a.out, file), "wb") as f:
            f.write(data)
        body += f"app {app_id} {app_version} {app_build} {file} {len(data)} {hashlib.sha256(data).hexdigest()}\n"
    key = Ed25519PrivateKey.from_private_bytes(bytes.fromhex(open(a.key).read().strip()))
    if a.check_key:
        from cryptography.hazmat.primitives import serialization
        public = key.public_key().public_bytes(
            serialization.Encoding.Raw, serialization.PublicFormat.Raw).hex()
        if public != open(a.check_key).read().strip():
            raise SystemExit(f"error: {a.key} is not the private half of {a.check_key}")
    signature = key.sign(body.encode()).hex()
    with open(os.path.join(a.out, "manifest"), "w") as f:
        f.write(body + f"signature {signature}\n")
    print(f"==> {a.out}/manifest and {name}: FoddiOS {line}, {len(package)} bytes")


if __name__ == "__main__":
    main()
