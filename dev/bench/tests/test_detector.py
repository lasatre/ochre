"""The change detector on drawn frames whose answer is known. Needs the built helper and Pillow."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image, ImageDraw

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from ochrebench import helper
from ochrebench.detector import Screen

W, H, STEP = 640, 400, 10
CONTENT = (160, 0, 480, 400)


def base():
    image = Image.new("RGBA", (W, H), (20, 20, 20, 255))
    draw = ImageDraw.Draw(image)
    for i in range(12):
        draw.text((10, 10 + i * 30), f"thread {i}", fill="white")
    return image


def page(image, lines, seed=0, color="white"):
    out = image.copy()
    draw = ImageDraw.Draw(out)
    for i in range(lines):
        draw.text((180, 12 + i * 22), f"line {i} of page {seed}: some words that fill the row", fill=color)
    return out


def caret(image, on):
    out = image.copy()
    if on:
        ImageDraw.Draw(out).rectangle((180, 380, 181, 394), fill="white")
    return out


def screen(frames):
    """Frames through the helper's own `diff`, the code that also reads the real window."""
    with tempfile.TemporaryDirectory() as folder:
        file = Path(folder, "frames.raw")
        with open(file, "wb") as f:
            for image in frames:
                f.write(image.tobytes("raw", "BGRA"))
        out = subprocess.run([helper.program(), "diff", str(W), str(H), str(STEP), file], capture_output=True, text=True, check=True).stdout
    return Screen([json.loads(line) for line in out.splitlines()])


class Detector(unittest.TestCase):
    def settle(self, frames, begin=95, rect=CONTENT):
        return screen(frames).settled(begin, len(frames) * STEP, rect)

    def test_instant(self):
        a, b = page(base(), 10, 1), page(base(), 14, 2)
        s = self.settle([a] * 13 + [b] * 70)
        self.assertEqual((s.first, s.done), (130, 130))

    def test_placeholder_then_content(self):
        a, gray, b = page(base(), 10, 1), page(base(), 14, 2, "gray"), page(base(), 14, 2)
        s = self.settle([a] * 12 + [base()] * 5 + [gray] * 8 + [b] * 70)
        self.assertEqual((s.first, s.done), (120, 250))

    def test_content_arriving_line_by_line(self):
        s = self.settle([page(base(), 9, 1)] * 10 + [page(base(), 2 + i, 2) for i in range(12)] + [page(base(), 13, 2)] * 70)
        self.assertEqual((s.first, s.done), (100, 210))

    def test_fade(self):
        a, b = page(base(), 10, 1), page(base(), 14, 2)
        s = self.settle([a] * 10 + [Image.blend(a, b, i / 8) for i in range(1, 9)] + [b] * 70)
        self.assertEqual((s.first, s.done), (100, 170))

    def test_right_content_that_goes_away_again(self):
        a, b = page(base(), 10, 1), page(base(), 14, 2)
        s = self.settle([a] * 10 + [b] * 3 + [base()] * 4 + [b] * 70)
        self.assertEqual((s.first, s.done), (100, 170))

    def test_a_caret_does_not_delay(self):
        a, b = page(base(), 10, 1), page(base(), 14, 2)
        s = self.settle([caret(a, i // 5 % 2) for i in range(11)] + [caret(b, i // 5 % 2) for i in range(120)])
        self.assertEqual((s.first, s.done), (110, 110))

    def test_work_elsewhere_is_ignored(self):
        a, b = page(base(), 10, 1), page(base(), 14, 2)
        frames = [a] * 10 + [b] * 90
        for i in range(10, 100):
            frames[i] = frames[i].copy()
            ImageDraw.Draw(frames[i]).rectangle((0, 0, 100, 390), fill=(i, i, i))
        self.assertEqual(self.settle(frames).done, 100)
        self.assertIn("still changing", self.settle(frames, rect=None).why)

    def test_nothing_happens(self):
        s = self.settle([page(base(), 10, 1)] * 80)
        self.assertEqual((s.first, s.done, s.why), (None, None, "nothing changed"))

    def test_never_rests(self):
        s = self.settle([page(base(), 4 + i % 9, i) for i in range(80)])
        self.assertIsNone(s.done)
        self.assertIn("still changing", s.why)

    def test_one_letter(self):
        a = base()
        b = a.copy()
        ImageDraw.Draw(b).text((200, 380), "x", fill="white")
        found = screen([a] * 14 + [b] * 10).first_change(95, (160, 370, 480, 30))
        self.assertEqual(found, 140)

    def test_cadence(self):
        frames = [page(base(), 10, i // 2) for i in range(60)]
        frames[30:42] = [frames[29]] * 12
        c = screen(frames).cadence(0, 600, CONTENT)
        self.assertEqual(c["longest_gap_ms"], 140)
        self.assertAlmostEqual(c["fps"], 24 / 0.6, delta=2)


if __name__ == "__main__":
    unittest.main()
