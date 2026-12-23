#!/usr/bin/env python3
"""Turns Lucide icons into stroke data for foddi-gfx (libc/gfx/src/icons.rs).

Lucide (https://lucide.dev, ISC license, see assets/icons/LICENSE) draws
every icon with 2-unit round strokes on a 24x24 grid. This script reads
the SVG files of the `lucide-static` npm package (`package/icons`), flattens each
element (paths with lines, curves and arcs, circles, ellipses, rectangles
with rounded corners, lines, polylines) into polylines and writes them as
Rust constants in 1/64 units. foddi-gfx draws a polyline stroke by
measuring each pixel's distance to it, which gives the round caps and
joins of the originals.

Usage: gen_icons.py <icons dir> <out.rs>
Get the input (icons generated from version 1.90.0) with:
  curl -sO https://registry.npmjs.org/lucide-static/-/lucide-static-1.90.0.tgz
  tar xzf lucide-static-1.90.0.tgz package/icons
"""

import math
import os
import xml.etree.ElementTree as ET
import re
import sys

# Icons FoddiOS uses: Lucide name -> Rust constant name.
ICONS = [
    # Apps and places
    "house", "folder", "folder-open", "folder-plus", "file", "file-text", "file-plus",
    "file-image", "file-code", "file-archive", "file-audio", "file-video", "hard-drive",
    "disc", "image", "music", "video", "download", "monitor", "settings", "info",
    "sparkles", "hand", "app-window", "layout-grid", "terminal", "star",
    # Commands
    "arrow-left", "arrow-right", "arrow-up", "rotate-cw", "search", "plus", "scissors",
    "copy", "clipboard-paste", "pencil", "share-2", "trash-2", "arrow-up-down", "list",
    "ellipsis", "panel-right", "chevron-right", "chevron-down", "chevron-left", "chevron-up", "check",
    "x", "minus", "square", "external-link", "log-out", "lock", "lock-open", "power", "moon", "rotate-ccw",
    "eye", "eye-off", "key-round", "copy-check", "circle-alert", "circle-check",
    # Settings sections
    "user", "user-round", "users", "bluetooth", "wifi", "wifi-off", "globe", "network",
    "paintbrush", "palette", "clock", "languages", "accessibility", "shield", "shield-check",
    "refresh-cw", "volume-1", "volume-2", "volume-x", "mic", "bell", "battery", "cpu", "memory-stick", "keyboard",
    "mouse-pointer-2", "mouse", "sun", "sun-moon", "monitor-smartphone", "bot",
    "brain", "message-circle", "layers", "sliders-horizontal", "calendar",
    "picture-in-picture", "type", "server", "package",
    # Weather and Calculator
    "calculator", "cloud", "cloud-sun", "cloud-moon", "cloud-rain", "cloud-drizzle",
    "cloud-snow", "cloud-lightning", "cloud-fog", "wind", "droplets", "thermometer",
    "umbrella", "map-pin", "navigation-2", "gauge", "sunrise", "sunset", "map", "delete",
    # Games
    "gamepad-2",
    # Mail
    "mail", "mail-open", "inbox", "send", "reply", "reply-all", "forward", "archive",
    "paperclip", "calendar-plus",
]

UNIT = 64  # fixed-point units per icon unit
TOL = 0.05  # flattening tolerance in icon units


def const_name(name):
    return re.sub(r"[^A-Z0-9]", "_", name.upper())


def flatten_cubic(p0, p1, p2, p3):
    n = max(2, int(math.ceil(math.dist(p0, p1) + math.dist(p1, p2) + math.dist(p2, p3)) * 3))
    pts = []
    for i in range(1, n + 1):
        t = i / n
        u = 1 - t
        pts.append((
            u * u * u * p0[0] + 3 * u * u * t * p1[0] + 3 * u * t * t * p2[0] + t * t * t * p3[0],
            u * u * u * p0[1] + 3 * u * u * t * p1[1] + 3 * u * t * t * p2[1] + t * t * t * p3[1],
        ))
    return pts


def flatten_quad(p0, p1, p2):
    c1 = (p0[0] + 2 / 3 * (p1[0] - p0[0]), p0[1] + 2 / 3 * (p1[1] - p0[1]))
    c2 = (p2[0] + 2 / 3 * (p1[0] - p2[0]), p2[1] + 2 / 3 * (p1[1] - p2[1]))
    return flatten_cubic(p0, c1, c2, p2)


def flatten_arc(p0, rx, ry, phi, large, sweep, p1):
    """SVG elliptical arc (W3C SVG 1.1, appendix F.6.5)."""
    if p0 == p1:
        return []
    if rx == 0 or ry == 0:
        return [p1]
    rx, ry = abs(rx), abs(ry)
    cphi, sphi = math.cos(math.radians(phi)), math.sin(math.radians(phi))
    dx, dy = (p0[0] - p1[0]) / 2, (p0[1] - p1[1]) / 2
    x1p = cphi * dx + sphi * dy
    y1p = -sphi * dx + cphi * dy
    lam = x1p * x1p / (rx * rx) + y1p * y1p / (ry * ry)
    if lam > 1:
        rx *= math.sqrt(lam)
        ry *= math.sqrt(lam)
    num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p
    den = rx * rx * y1p * y1p + ry * ry * x1p * x1p
    co = math.sqrt(max(0.0, num / den)) if den else 0.0
    if large == sweep:
        co = -co
    cxp, cyp = co * rx * y1p / ry, -co * ry * x1p / rx
    cx = cphi * cxp - sphi * cyp + (p0[0] + p1[0]) / 2
    cy = sphi * cxp + cphi * cyp + (p0[1] + p1[1]) / 2

    def angle(ux, uy, vx, vy):
        a = math.atan2(ux * vy - uy * vx, ux * vx + uy * vy)
        return a

    t1 = angle(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry)
    dt = angle((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry)
    if not sweep and dt > 0:
        dt -= 2 * math.pi
    elif sweep and dt < 0:
        dt += 2 * math.pi
    n = max(2, int(math.ceil(abs(dt) * max(rx, ry) * 4)))
    pts = []
    for i in range(1, n + 1):
        t = t1 + dt * i / n
        x, y = rx * math.cos(t), ry * math.sin(t)
        pts.append((cphi * x - sphi * y + cx, sphi * x + cphi * y + cy))
    pts[-1] = p1
    return pts


def parse_path(d):
    tokens = re.findall(r"[MmLlHhVvCcSsQqTtAaZz]|-?(?:\d+\.?\d*|\.\d+)(?:e-?\d+)?", d)
    polys, cur = [], []
    pos = start = (0.0, 0.0)
    last_ctrl = None
    cmd = None
    i = 0

    def num():
        nonlocal i
        v = float(tokens[i])
        i += 1
        return v

    def flag():
        # Arc flags may be written without separators ("0 01.5 2").
        nonlocal i
        t = tokens[i]
        if len(t) > 1 and t[0] in "01" and not t.startswith("0."):
            tokens[i] = t[1:]
            return int(t[0])
        i += 1
        return int(float(t))

    while i < len(tokens):
        if re.match(r"[A-Za-z]", tokens[i]):
            cmd = tokens[i]
            i += 1
            if cmd in "Zz":
                if cur:
                    cur.append(start)
                    polys.append(cur)
                cur = []
                pos = start
                last_ctrl = None
                continue
        rel = cmd.islower()
        c = cmd.upper()
        ox, oy = pos if rel else (0.0, 0.0)
        if c == "M":
            if cur and len(cur) > 1:
                polys.append(cur)
            pos = (ox + num(), oy + num())
            start = pos
            cur = [pos]
            cmd = "l" if rel else "L"
            last_ctrl = None
            continue
        if not cur:
            cur = [pos]
        if c == "L":
            pos = (ox + num(), oy + num())
            cur.append(pos)
            last_ctrl = None
        elif c == "H":
            pos = ((pos[0] if rel else 0) + num(), pos[1])
            cur.append(pos)
            last_ctrl = None
        elif c == "V":
            pos = (pos[0], (pos[1] if rel else 0) + num())
            cur.append(pos)
            last_ctrl = None
        elif c in "CS":
            if c == "C":
                p1 = (ox + num(), oy + num())
            else:
                p1 = (2 * pos[0] - last_ctrl[0], 2 * pos[1] - last_ctrl[1]) if last_ctrl and last_ctrl[2] == "c" else pos
            p2 = (ox + num(), oy + num())
            p3 = (ox + num(), oy + num())
            cur += flatten_cubic(pos, p1[:2], p2, p3)
            last_ctrl = (p2[0], p2[1], "c")
            pos = p3
        elif c in "QT":
            if c == "Q":
                p1 = (ox + num(), oy + num())
            else:
                p1 = (2 * pos[0] - last_ctrl[0], 2 * pos[1] - last_ctrl[1]) if last_ctrl and last_ctrl[2] == "q" else pos
            p2 = (ox + num(), oy + num())
            cur += flatten_quad(pos, p1[:2], p2)
            last_ctrl = (p1[0], p1[1], "q")
            pos = p2
        elif c == "A":
            rx, ry, phi = num(), num(), num()
            large, sweep = flag(), flag()
            p1 = (ox + num(), oy + num())
            cur += flatten_arc(pos, rx, ry, phi, large, sweep, p1)
            pos = p1
            last_ctrl = None
        else:
            raise ValueError(f"unknown path command {cmd}")
    if cur and len(cur) > 1:
        polys.append(cur)
    return polys


def ellipse(cx, cy, rx, ry):
    n = max(12, int(math.ceil(2 * math.pi * max(rx, ry) * 3)))
    return [[(cx + rx * math.cos(2 * math.pi * i / n), cy + ry * math.sin(2 * math.pi * i / n)) for i in range(n + 1)]]


def rect(a):
    x, y, w, h = (float(a.get(k, 0)) for k in ("x", "y", "width", "height"))
    rx = float(a.get("rx", a.get("ry", 0)))
    ry = float(a.get("ry", rx))
    rx, ry = min(rx, w / 2), min(ry, h / 2)
    if rx == 0:
        return [[(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)]]
    d = (f"M{x + rx} {y}H{x + w - rx}A{rx} {ry} 0 0 1 {x + w} {y + ry}V{y + h - ry}"
         f"A{rx} {ry} 0 0 1 {x + w - rx} {y + h}H{x + rx}A{rx} {ry} 0 0 1 {x} {y + h - ry}"
         f"V{y + ry}A{rx} {ry} 0 0 1 {x + rx} {y}Z")
    return parse_path(d)


def element(kind, a):
    if kind == "path":
        return parse_path(a["d"])
    if kind == "circle":
        r = float(a["r"])
        return ellipse(float(a["cx"]), float(a["cy"]), r, r)
    if kind == "ellipse":
        return ellipse(float(a["cx"]), float(a["cy"]), float(a["rx"]), float(a["ry"]))
    if kind == "rect":
        return rect(a)
    if kind == "line":
        return [[(float(a["x1"]), float(a["y1"])), (float(a["x2"]), float(a["y2"]))]]
    if kind in ("polyline", "polygon"):
        v = [float(t) for t in re.findall(r"-?(?:\d+\.?\d*|\.\d+)", a["points"])]
        pts = list(zip(v[::2], v[1::2]))
        if kind == "polygon":
            pts.append(pts[0])
        return [pts]
    raise ValueError(kind)


def simplify(poly):
    """Drops points closer than TOL to the previous kept one."""
    out = [poly[0]]
    for p in poly[1:-1]:
        if math.dist(p, out[-1]) >= TOL:
            out.append(p)
    out.append(poly[-1])
    return out


def main():
    lines = [
        "//! Lucide icons (https://lucide.dev, ISC license: assets/icons/LICENSE),",
        "//! flattened into polylines by tools/icongen/gen_icons.py. Generated: do",
        "//! not edit. Format: for each polyline, its point count, then x, y",
        f"//! pairs in 1/{UNIT} units of the 24x24 grid.",
        "",
        "use crate::icon::Icon;",
        "",
    ]
    for name in ICONS:
        data = []
        root = ET.parse(os.path.join(sys.argv[1], name + ".svg")).getroot()
        for el in root:
            kind, a = el.tag.split("}")[-1], el.attrib
            for poly in element(kind, a):
                poly = simplify(poly)
                data.append(len(poly))
                for x, y in poly:
                    data += [round(x * UNIT), round(y * UNIT)]
        body = ", ".join(str(v) for v in data)
        lines.append(f"pub const {const_name(name)}: Icon = Icon(&[{body}]);")
    open(sys.argv[2], "w").write("\n".join(lines) + "\n")


main()
