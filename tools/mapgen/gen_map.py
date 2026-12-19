#!/usr/bin/env python3
"""Packs Natural Earth vector data into the weather app's base map
(assets/maps/world-50m.fmap).

Natural Earth (https://www.naturalearthdata.com) is in the public domain.
Input: the GeoJSON files of the 1:50m scale from the natural-earth-vector
repository (https://github.com/nvkelso/natural-earth-vector, `geojson/`):
  ne_50m_land.geojson, ne_50m_lakes.geojson,
  ne_50m_admin_0_boundary_lines_land.geojson,
  ne_50m_populated_places_simple.geojson

Usage: gen_map.py <geojson dir> <out.fmap>

FMAP v1 (little endian), coordinates in hundredths of a degree (i16):
  header (8 bytes):   b"FMAP", u16 version=1, u16 layer count
  layer header (8):   u8 kind (0 land, 1 lakes, 2 borders, 3 places), u8 0,
                      u16 0, u32 item count
  ring (kinds 0-2):   u16 point count, i16 min lon, min lat, max lon, max lat,
                      then (i16 lon, i16 lat) per point; land and lake rings
                      are closed polygons, borders open lines
  place (kind 3):     i16 lon, i16 lat, u8 rank (Natural Earth scalerank,
                      0 = most important), u8 name length, UTF-8 name
"""
import json
import os
import struct
import sys

# Characters the UI fonts have (ASCII and Latin-1): places with other
# letters in their name are left out.
def drawable(name):
    return all(0x20 <= ord(c) < 0x7F or 0xA0 <= ord(c) <= 0xFF for c in name)


def q(v):
    return int(round(v * 100))


def rings(path):
    with open(path) as f:
        data = json.load(f)
    out = []
    for feature in data["features"]:
        g = feature["geometry"]
        if g is None:
            continue
        t, c = g["type"], g["coordinates"]
        if t == "Polygon":
            out += c
        elif t == "MultiPolygon":
            for p in c:
                out += p
        elif t == "LineString":
            out.append(c)
        elif t == "MultiLineString":
            out += c
    return out


def pack_rings(kind, items):
    body = bytearray()
    count = 0
    for ring in items:
        pts = []
        for lon, lat in ring:
            p = (max(-18000, min(18000, q(lon))), max(-9000, min(9000, q(lat))))
            if not pts or pts[-1] != p:
                pts.append(p)
        if len(pts) < 2:
            continue
        # Long rings are split into open pieces only for lines; polygons
        # must fit (none of the 1:50m ones comes close).
        assert len(pts) < 65536, "ring too long"
        lons = [p[0] for p in pts]
        lats = [p[1] for p in pts]
        body += struct.pack("<Hhhhh", len(pts), min(lons), min(lats), max(lons), max(lats))
        for p in pts:
            body += struct.pack("<hh", *p)
        count += 1
    return struct.pack("<BBHI", kind, 0, 0, count) + body


def pack_places(path):
    with open(path) as f:
        data = json.load(f)
    body = bytearray()
    count = 0
    for feature in data["features"]:
        p = feature["properties"]
        name = p["name"]
        if not drawable(name):
            name = p.get("nameascii") or ""
        if not name or not drawable(name):
            continue
        raw = name.encode("utf-8")[:255]
        lon, lat = feature["geometry"]["coordinates"]
        body += struct.pack("<hhBB", q(lon), q(lat), min(255, int(p["scalerank"])), len(raw)) + raw
        count += 1
    return struct.pack("<BBHI", 3, 0, 0, count) + body


def main():
    src, out = sys.argv[1], sys.argv[2]
    layers = [
        pack_rings(0, rings(os.path.join(src, "ne_50m_land.geojson"))),
        pack_rings(1, rings(os.path.join(src, "ne_50m_lakes.geojson"))),
        pack_rings(2, rings(os.path.join(src, "ne_50m_admin_0_boundary_lines_land.geojson"))),
        pack_places(os.path.join(src, "ne_50m_populated_places_simple.geojson")),
    ]
    with open(out, "wb") as f:
        f.write(b"FMAP" + struct.pack("<HH", 1, len(layers)))
        for layer in layers:
            f.write(layer)


if __name__ == "__main__":
    main()
