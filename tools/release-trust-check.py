#!/usr/bin/env python3
"""Checks that a release build trusts nothing of the build machine (LEG5).

The boot tests use a test root CA (`build/test-keys/root.der`) for the
`foddios.test` servers and a test update key (`build/test-keys/test-update.pub`).
Both are made on each build machine by `tools/mktestkeys.sh`. A release
image must carry neither of them, so this script looks for their bytes in every
file it is given (and in every file under a folder it is given). With
`--expect`, it checks the opposite: that a test build does carry them, which
shows that the search finds them.

Usage: release-trust-check.py [--expect] PATH...
"""

import os
import sys


def needles(root):
    der = open(os.path.join(root, "build/test-keys/root.der"), "rb").read()
    key_hex = open(os.path.join(root, "build/test-keys/test-update.pub")).read().strip()
    return {"the test root CA": der, "the test update key": bytes.fromhex(key_hex)}


def files(paths):
    for p in paths:
        if os.path.isdir(p):
            for d, _, names in os.walk(p):
                for n in sorted(names):
                    yield os.path.join(d, n)
        elif os.path.isfile(p):
            yield p


def main():
    args = sys.argv[1:]
    expect = "--expect" in args
    paths = [a for a in args if a != "--expect"]
    if not paths:
        print(__doc__.strip().splitlines()[-1])
        return 2
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    wanted = needles(root)
    found = {name: [] for name in wanted}
    count = 0
    for f in files(paths):
        count += 1
        data = open(f, "rb").read()
        for name, needle in wanted.items():
            if needle in data:
                found[name].append(f)
    if count == 0:
        print("FAIL: no files to check")
        return 1
    bad = False
    for name, where in found.items():
        if expect and not where:
            print(f"FAIL: {name} is in none of the {count} files")
            bad = True
        elif not expect and where:
            print(f"FAIL: {name} is in " + ", ".join(where))
            bad = True
    if bad:
        return 1
    if expect:
        print(f"release-trust-check: the test root CA and the test update key "
              f"are among the {count} files")
    else:
        print(f"release-trust-check: {count} files carry neither the test root CA "
              f"nor the test update key")
    return 0


if __name__ == "__main__":
    sys.exit(main())
