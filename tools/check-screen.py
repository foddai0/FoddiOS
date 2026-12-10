#!/usr/bin/env python3
"""Checks pixels of a QEMU screenshot (binary PPM).

Usage: check-screen.py <file.ppm> <check>...
Checks:
  X,Y=RRGGBB     the pixel at (X, Y) has exactly that colour
  has=RRGGBB     at least 100 pixels have that colour
Optionally writes a PNG next to the PPM when Pillow is available.
"""
import sys


def load(path):
    with open(path, "rb") as f:
        data = f.read()
    parts = data.split(maxsplit=4)
    assert parts[0] == b"P6", "not a binary PPM"
    w, h, maxval = int(parts[1]), int(parts[2]), int(parts[3])
    assert maxval == 255
    return w, h, parts[4]


def main():
    path, *checks = sys.argv[1:]
    w, h, px = load(path)
    ok = True
    for check in checks:
        key, want = check.split("=")
        want = want.lower()
        if key == "has":
            target = bytes.fromhex(want)
            count = sum(1 for i in range(0, len(px), 3) if px[i:i + 3] == target)
            if count < 100:
                print(f"check-screen: {path}: only {count} pixels of #{want}")
                ok = False
        else:
            x, y = (int(v) for v in key.split(","))
            i = (y * w + x) * 3
            got = px[i:i + 3].hex()
            if got != want:
                print(f"check-screen: {path}: pixel {x},{y} is #{got}, wanted #{want}")
                ok = False
    try:
        from PIL import Image
        Image.frombytes("RGB", (w, h), px).save(path[:-4] + ".png")
    except ImportError:
        pass
    sys.exit(0 if ok else 1)


main()
