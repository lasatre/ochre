"""Generate every Ochre icon from one description of the mark.

The mark is an O drawn with a broad, flat stick of pigment held at 30 degrees.
On the left the stroke splits into threads; on the right they are one stroke
again. It is built only from ellipse arcs and two straight lines, so the SVG
and the bitmaps come from the same numbers.

Fine channels close up at small sizes, so there are three cuts:

    3 threads   40 px and up
    2 threads   24 to 39 px
    1 thread    below 24 px

Writes (relative to the repository root):
    crates/ochre/assets/ochre.svg, ochre.ico
    dev/web/icons/*.png

Requires: Pillow (python -m pip install pillow)

Usage:
    python packaging/make_icon.py [repository root]
"""

import math
import sys
from pathlib import Path

from PIL import Image, ImageDraw

OCHRE = "#DB9A2C"
MANGANESE = "#15120F"

NIB_ANGLE = 30.0
SUPERSAMPLE = 8
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]

# threads: nib width, channel width, skeleton half axes, pen radius
CUTS = {
    3: dict(nib=39.0, gap=6.2, a=28.0, b=44.0, pen=1.8),
    2: dict(nib=33.0, gap=8.0, a=29.0, b=44.0, pen=1.8),
    1: dict(nib=25.0, gap=0.0, a=33.0, b=44.0, pen=2.6),
}


def cut_for(px):
    return 3 if px >= 40 else 2 if px >= 24 else 1


def mark(threads, size, cx, cy):
    """Subpaths of the mark, its longer side `size`, centred on (cx, cy).

    The first subpath is the silhouette, the rest are holes in it. A subpath is
    a start point and segments: (x, y) for a line, or
    (x, y, rx, ry, sweep, ellipse centre) for an arc.
    """
    c = CUTS[threads]
    half, gap, pen = c["nib"] / 2, c["gap"], c["pen"]
    A, B, ai, bi = c["a"] + pen, c["b"] + pen, c["a"] - pen, c["b"] - pen

    subs = [((-half, -B), [(half, -B), (half, B, A, B, 1, half), (-half, B), (-half, -B, A, B, 1, -half)])]
    y = bi * math.sqrt(1 - (half / ai) ** 2)
    subs.append(((0, -y), [(0, y, ai, bi, 0, half), (0, -y, ai, bi, 0, -half)]))

    lost = (gap + 2 * pen) * (threads - 1)
    band = (c["nib"] - lost) / threads
    for i in range(threads - 1):
        e = -half + band + i * (band + gap + 2 * pen)  # right edge of this thread
        s = e + gap + 2 * pen  # left edge of the next

        def width(v):
            inner = e - ai * math.sqrt(max(0.0, 1 - (v / bi) ** 2))
            return s - A * math.sqrt(1 - (v / B) ** 2) - inner

        lo, hi = 0.0, bi  # the channel tapers to a point where its edges meet
        for _ in range(80):
            mid = (lo + hi) / 2
            lo, hi = (mid, hi) if width(mid) > 0 else (lo, mid)
        x = e - ai * math.sqrt(1 - (lo / bi) ** 2)
        subs.append(((x, -lo), [(x, lo, ai, bi, 0, e), (x, -lo, A, B, 1, s)]))

    t = math.radians(-NIB_ANGLE)
    ct, st = math.cos(t), math.sin(t)
    ext_x = half * abs(ct) + math.hypot(A * ct, B * st)
    ext_y = half * abs(st) + math.hypot(A * st, B * ct)
    k = size / (2 * max(ext_x, ext_y))

    def place(x, y):
        return (cx + k * (x * ct - y * st), cy + k * (x * st + y * ct))

    return subs, place, k


def svg_path(threads, size, cx, cy):
    subs, place, k = mark(threads, size, cx, cy)

    def num(v):
        return ("%.3f" % v).rstrip("0").rstrip(".")

    def pt(x, y):
        return " ".join(num(v) for v in place(x, y))

    out = ""
    for (x0, y0), segs in subs:
        out += "M" + pt(x0, y0)
        for s in segs:
            if len(s) == 2:
                out += "L" + pt(*s)
            else:
                x, y, rx, ry, sweep, _ = s
                out += f"A{num(rx * k)} {num(ry * k)} {num(-NIB_ANGLE)} 0 {sweep} {pt(x, y)}"
        out += "Z"
    return out


def polygons(threads, size, cx, cy, steps=160):
    subs, place, _ = mark(threads, size, cx, cy)
    polys = []
    for (px, py), segs in subs:
        pts = [(px, py)]
        for s in segs:
            if len(s) == 6:
                x, y, rx, ry, sweep, c = s
                a0 = math.atan2(py / ry, (px - c) / rx)
                a1 = math.atan2(y / ry, (x - c) / rx)
                if sweep and a1 <= a0:
                    a1 += 2 * math.pi
                if not sweep and a1 >= a0:
                    a1 -= 2 * math.pi
                for i in range(1, steps):
                    a = a0 + (a1 - a0) * i / steps
                    pts.append((c + rx * math.cos(a), ry * math.sin(a)))
            px, py = s[0], s[1]
            pts.append((px, py))
        polys.append([place(*p) for p in pts])
    return polys


def tile_metrics(px):
    """Inset, corner radius and mark size as fractions of the canvas."""
    if px < 24:
        return 0.0, 0.20, 0.82
    if px < 40:
        return 0.0, 0.21, 0.78
    return round(px * 2 / 64) / px, 14 / 64, 0.72  # whole pixels, for a crisp edge


def render(px, full_bleed=False):
    """The icon at px pixels. full_bleed fills the square, for masks applied later."""
    n = px * SUPERSAMPLE
    inset, radius, scale = (0.0, 0.0, 0.62) if full_bleed else tile_metrics(px)
    tile = Image.new("L", (n, n), 0)
    ImageDraw.Draw(tile).rounded_rectangle(
        [inset * n, inset * n, (1 - inset) * n - 1, (1 - inset) * n - 1], radius=radius * n, fill=255
    )
    ink = Image.new("L", (n, n), 0)
    draw = ImageDraw.Draw(ink)
    outline, *holes = polygons(cut_for(px), scale * n, n / 2, n / 2)
    draw.polygon(outline, fill=255)
    for hole in holes:
        draw.polygon(hole, fill=0)
    tile, ink = (m.resize((px, px), Image.BOX) for m in (tile, ink))
    img = Image.new("RGB", (px, px), OCHRE)
    img.paste(Image.new("RGB", (px, px), MANGANESE), mask=ink)
    if not full_bleed:
        img.putalpha(tile)
    return img


def svg():
    d = svg_path(3, 0.72 * 64, 32, 32)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="64" height="64">
  <title>Ochre</title>
  <rect x="2" y="2" width="60" height="60" rx="14" fill="{OCHRE}"/>
  <path fill="{MANGANESE}" fill-rule="evenodd" d="{d}"/>
</svg>
"""


def main():
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent
    assets, web = root / "crates/ochre/assets", root / "dev/web/icons"
    for folder in (assets, web):
        folder.mkdir(parents=True, exist_ok=True)

    (assets / "ochre.svg").write_text(svg(), encoding="utf-8", newline="\n")
    frames = [render(px) for px in ICO_SIZES]
    frames[-1].save(
        assets / "ochre.ico", format="ICO", sizes=[(px, px) for px in ICO_SIZES], append_images=frames[:-1]
    )
    for name, px, full_bleed in [
        ("favicon.png", 32, False),
        ("icon-192.png", 192, False),
        ("icon-512.png", 512, False),
        ("apple-touch-icon.png", 180, True),
        ("maskable-512.png", 512, True),
    ]:
        render(px, full_bleed).save(web / name)
    print(f"wrote icons under {root}")


if __name__ == "__main__":
    main()
