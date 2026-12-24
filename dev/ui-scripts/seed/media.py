"""Pictures, clips and the replies that show them, for reply-media.json and viewed-images.json.

media.py <workspace> <outside> <lists>: writes files into the workspace and into a folder outside
it, and one `replay-tools:` list per thread (reply, tools, links) into <lists>.
"""

import base64
import json
import shutil
import struct
import sys
import zlib
from pathlib import Path


def png(width, height, paint):
    rows = b"".join(
        b"\0" + b"".join(bytes(paint(x / width, y / height)) for x in range(width))
        for y in range(height)
    )

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def blend(a, b):
    return lambda x, y: [int(p + (q - p) * (x + y) / 2) for p, q in zip(a, b)]


here = Path(__file__).parent
work, outside, lists = (Path(p) for p in sys.argv[1:4])
for folder in (work / "shots", outside / "more shots", lists):
    folder.mkdir(parents=True, exist_ok=True)

wide = png(1200, 675, blend((40, 90, 200), (240, 150, 60)))
tall = png(300, 900, blend((30, 140, 90), (230, 230, 120)))
small = png(120, 80, blend((200, 60, 90), (90, 60, 200)))
(work / "shots" / "wide.png").write_bytes(wide)
(work / "shots" / "tall.png").write_bytes(tall)
(work / "shots" / "small.png").write_bytes(small)
(work / "shots" / "dark.png").write_bytes(png(240, 80, blend((20, 20, 30), (60, 60, 90))))
(work / "shots" / "light.png").write_bytes(png(240, 80, blend((250, 250, 250), (200, 210, 240))))
(work / "shots" / "not-a-picture.png").write_text("text")
(outside / "more shots" / "a b.png").write_bytes(small)
(outside / "outside.png").write_bytes(wide)
(outside / "notes.txt").write_text("first line\nsecond line\nthird line\n")
shutil.copy(here / "clip.mp4", outside / "clip.mp4")
shutil.copy(here / "tone.wav", outside / "tone.wav")
shutil.copy(here / "logo.svg", work / "shots" / "logo.svg")

out = outside.resolve().as_posix()
data = "data:image/png;base64," + base64.b64encode(small).decode()


def say(*parts):
    return {"say": "\n\n".join(parts)}


def write(name, calls):
    (lists / f"{name}.json").write_text(json.dumps(calls), encoding="utf-8")


write(
    "reply",
    [
        say(
            "One picture, by its whole path:",
            f"![The dashboard]({out}/outside.png)",
            "Several in a row, one with a space in its name, and one that is gone:",
            f"![small](shots/small.png) ![spaced](<{out}/more shots/a b.png>)"
            f" ![encoded]({out}/more%20shots/a%20b.png) ![data]({data}) ![gone](shots/gone.png)",
            "The source of the look:",
            '<picture>\n  <source media="(prefers-color-scheme: dark)" srcset="shots/dark.png">\n'
            '  <img alt="A strip" src="shots/light.png">\n</picture>',
        )
    ],
)
write(
    "failed",
    [
        say(
            "Gone:",
            "![The missing chart](shots/gone.png)",
            "Not a picture:",
            "![Broken](shots/not-a-picture.png)",
            "A file of another kind: ![the code](main.rs) and one ![small](shots/small.png) in a sentence.",
            "- ![In a list](shots/small.png)\n- ![logo](shots/logo.svg)",
        )
    ],
)
write(
    "clips",
    [
        say(
            f"![A clip]({out}/clip.mp4)",
            f"![A tone]({out}/tone.wav)",
            f"![Gone clip]({out}/gone.mp4)",
        )
    ],
)


def read(path, output="", **more):
    return {"name": "Read", "input": {"file_path": path}, "output": output, **more}


picture = [{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": base64.b64encode(small).decode()}}]
write(
    "tools",
    [
        {"name": "Bash", "input": {"command": "ls shots"}, "output": "wide.png tall.png"},
        read(f"{work.resolve().as_posix()}/shots/wide.png", picture),
        read("shots/tall.png", picture),
        read("shots/gone.png", picture),
        read("shots/wide.png", "No such file", is_error=True),
        say("Those are the screenshots."),
        read("shots/small.png", picture),
        say("And one on its own."),
        {"name": "mcp__browser__screenshot", "input": {"full": True}, "output": picture},
    ],
)
write(
    "live",
    [
        read("shots/wide.png", picture),
        read("shots/small.png", picture),
        {"name": "Read", "input": {"file_path": "shots/tall.png"}},
        {"sleep_ms": 600000},
    ],
)
write(
    "links",
    [
        say(
            f"[picture]({out}/outside.png)",
            f"[clip]({out}/clip.mp4)",
            f"[notes]({out}/notes.txt:2)",
            f"[tone]({out}/tone.wav)",
            f"[folder]({out})",
            "[inside](shots/small.png)",
            "[shots](shots)",
        )
    ],
)
