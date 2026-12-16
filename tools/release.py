#!/usr/bin/env python3
"""Builds a signed FoddiOS update (ADR-0018) from an initrd.

    tools/release.py <initrd.tar> <key-file> <out-dir> [--build N] [--name X.Y.Z]
                     [--check-key <public-key-file>]

Writes <out-dir>/initrd-<build>.tar and <out-dir>/manifest. The version
comes from the initrd's `version` member; --build and --name replace it
(the boot test uses them to make a newer copy of the same system). The
key file holds the Ed25519 private key as 64 hex digits; the release key
is never committed (tools/keys has only its public half; the test key
is made by tools/mktestkeys.sh in build/test-keys). Upload both files to <base>/stable/ on the update server.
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
    a = ap.parse_args()

    with tarfile.open(a.initrd, format=tarfile.USTAR_FORMAT) as src:
        members = [(m, src.extractfile(m).read() if m.isfile() else None) for m in src.getmembers()]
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
            dst.addfile(m, io.BytesIO(data) if data is not None else None)
    package = buf.getvalue()

    os.makedirs(a.out, exist_ok=True)
    name = f"initrd-{version[1]}.tar"
    with open(os.path.join(a.out, name), "wb") as f:
        f.write(package)
    body = (
        "foddios-update 1\n"
        f"version {line}\n"
        f"file {name}\n"
        f"size {len(package)}\n"
        f"sha256 {hashlib.sha256(package).hexdigest()}\n"
    )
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
