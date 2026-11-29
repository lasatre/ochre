"""Generate crates/hermit/assets/hermit.ico for the Hermit Windows builds.

Draws the same flat hermit-crab artwork as assets/hermit.svg directly with
Pillow (no SVG rasterizer needed) on a large canvas, then writes a
multi-size .ico containing 16, 24, 32, 48, 64 and 256 px frames.

Requires: Pillow (python -m pip install pillow)

Usage:
    python packaging/make_icon.py [output.ico]

The default output is <rust-root>/crates/hermit/assets/hermit.ico.
"""

import math
import sys
from pathlib import Path

from PIL import Image, ImageDraw

# Design grid: every coordinate below lives on a 64x64 canvas, matching
# assets/hermit.svg. It is rendered at SUPERSAMPLE * 64 px, then reduced.
GRID = 64.0
SUPERSAMPLE = 16
ICO_SIZES = [16, 24, 32, 48, 64, 256]

BG = (15, 76, 92, 255)  # deep teal card
SHELL = (242, 166, 90, 255)  # sandy shell
GROOVE = (196, 112, 47, 255)  # darker shell spiral
OPENING = (122, 68, 25, 255)  # dark shell mouth
CRAB = (214, 40, 40, 255)  # red crab
WHITE = (255, 255, 255, 255)
PUPIL = (26, 26, 26, 255)


def spiral_points(cx, cy, turns, r0, r1, steps=96):
    """Archimedean spiral, same polyline as the SVG."""
    return [
        (
            cx + (r0 + (r1 - r0) * i / steps) * math.cos(2 * math.pi * turns * i / steps),
            cy + (r0 + (r1 - r0) * i / steps) * math.sin(2 * math.pi * turns * i / steps),
        )
        for i in range(steps + 1)
    ]


def render(scale):
    scale = int(scale)
    s = scale / GRID
    img = Image.new("RGBA", (scale, scale), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)

    def box(x, y, w, h):
        return [x * s, y * s, (x + w) * s, (y + h) * s]

    # Card background (rounded square, transparent corners).
    d.rounded_rectangle(box(2, 2, 60, 60), radius=14 * s, fill=BG)

    # Spiral shell with a darker groove.
    d.ellipse(box(41 - 16.5, 40 - 16.5, 33, 33), fill=SHELL)
    pts = [(x * s, y * s) for x, y in spiral_points(40.5, 40.0, 3.2, 1.2, 13.0)]
    d.line(pts, fill=GROOVE, width=max(1, round(2.4 * s)), joint="curve")

    # Dark opening of the shell.
    d.ellipse(box(26.5 - 5.5, 42 - 6.5, 11, 13), fill=OPENING)

    # Raised claw with a pincer notch cut out of it.
    d.ellipse(box(10.5 - 3.4, 32.5 - 3.4, 6.8, 6.8), fill=CRAB)
    d.polygon([(5.6 * s, 28.4 * s), (12.2 * s, 31.0 * s), (8.4 * s, 34.6 * s)], fill=BG)

    # Crab body emerging from the opening.
    d.ellipse(box(17.5 - 7.5, 38.5 - 6.2, 15, 12.4), fill=CRAB)

    # Eye stalks and eyes.
    for x0, y0, x1, y1 in [(14.5, 34, 13.0, 27.5), (20.5, 34, 22.0, 27.5)]:
        d.line([(x0 * s, y0 * s), (x1 * s, y1 * s)], fill=CRAB, width=max(1, round(1.6 * s)))
    d.ellipse(box(12.8 - 2.7, 25.8 - 2.7, 5.4, 5.4), fill=WHITE)
    d.ellipse(box(22.2 - 2.7, 25.8 - 2.7, 5.4, 5.4), fill=WHITE)
    d.ellipse(box(13.3 - 1.3, 26.2 - 1.3, 2.6, 2.6), fill=PUPIL)
    d.ellipse(box(21.7 - 1.3, 26.2 - 1.3, 2.6, 2.6), fill=PUPIL)

    return img


def main():
    out = Path(sys.argv[1]) if len(sys.argv) > 1 else (
        Path(__file__).resolve().parent.parent / "crates" / "hermit" / "assets" / "hermit.ico"
    )
    big = render(GRID * SUPERSAMPLE)  # 1024 px master
    master = big.resize((ICO_SIZES[-1], ICO_SIZES[-1]), Image.LANCZOS)
    out.parent.mkdir(parents=True, exist_ok=True)
    master.save(out, format="ICO", sizes=[(n, n) for n in ICO_SIZES])
    print(f"wrote {out} with sizes {ICO_SIZES}")


if __name__ == "__main__":
    main()
