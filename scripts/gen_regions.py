#!/usr/bin/env python3
"""Build data/regions.txt (US states + countries) from Natural Earth 1:50m GeoJSON.

Natural Earth is public domain: https://www.naturalearthdata.com/about/terms-of-use/
Inputs, from https://github.com/nvkelso/natural-earth-vector/tree/master/geojson :
    ne_50m_admin_0_countries.geojson  ne_50m_admin_1_states_provinces.geojson

usage: python3 -I scripts/gen_regions.py COUNTRIES.geojson STATES.geojson data/regions.txt

Output: one ring per line, `LABEL|lon,lat lon,lat ...` in hundredths of a degree.
"""
import json
import sys


def simplify(pts, tol):
    """Douglas-Peucker."""
    keep = [False] * len(pts)
    keep[0] = keep[-1] = True
    stack = [(0, len(pts) - 1)]
    while stack:
        a, b = stack.pop()
        (x1, y1), (x2, y2) = pts[a], pts[b]
        dx, dy = x2 - x1, y2 - y1
        length = (dx * dx + dy * dy) ** 0.5
        best, at = 0.0, None
        for i in range(a + 1, b):
            x, y = pts[i]
            if length:
                d = abs(dy * (x - x1) - dx * (y - y1)) / length
            else:
                d = ((x - x1) ** 2 + (y - y1) ** 2) ** 0.5
            if d > best:
                best, at = d, i
        if at is not None and best > tol:
            keep[at] = True
            stack += [(a, at), (at, b)]
    return [p for p, k in zip(pts, keep) if k]


def rings(geometry):
    polys = geometry["coordinates"]
    if geometry["type"] == "Polygon":
        polys = [polys]
    for poly in polys:
        yield from poly


def emit(out, label, geometry, tol):
    for ring in rings(geometry):
        pts = simplify(ring, tol)
        if len(pts) < 4:  # tiny island: keep its bounding box
            xs, ys = [p[0] for p in ring], [p[1] for p in ring]
            pts = [(min(xs), min(ys)), (max(xs), min(ys)), (max(xs), max(ys)), (min(xs), max(ys))]
        coords = " ".join(f"{round(x * 100)},{round(y * 100)}" for x, y in pts)
        out.write(f"{label}|{coords}\n")


def main(countries, states, dest):
    with open(dest, "w", encoding="utf-8") as out:
        for f in json.load(open(states, encoding="utf-8"))["features"]:
            p = f["properties"]
            if p.get("iso_a2") == "US" and p.get("postal"):
                emit(out, p["postal"], f["geometry"], 0.03)
        for f in json.load(open(countries, encoding="utf-8"))["features"]:
            p = f["properties"]
            if p["ADM0_A3"] != "USA":  # covered by the states
                emit(out, p["NAME"], f["geometry"], 0.08)


if __name__ == "__main__":
    main(*sys.argv[1:4])
