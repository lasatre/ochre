"""Waits until the owner of a home has recorded the closing checkpoint of every finished turn, which
the changed-files rows need. On a busy machine that takes many seconds; stopping the owner earlier
loses it for good. Usage: await_turns.py <home>/ochre.sqlite"""

import json
import sqlite3
import sys
import time


def missing(path):
    db = sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=5)
    try:
        turns = [json.loads(b) for (b,) in db.execute("select body from entities where kind = 'turn'")]
    finally:
        db.close()
    return [
        t["id"]
        for t in turns
        if t["status"]["state"] not in ("queued", "running")
        and t.get("checkpoint_before")
        and not t.get("checkpoint_after")
    ]


path = sys.argv[1].replace("\\", "/")
until = time.monotonic() + 120
while time.monotonic() < until:
    try:
        if not missing(path):
            sys.exit(0)
    except sqlite3.OperationalError:
        pass
    time.sleep(0.5)
print(f"some turns of {path} never got their closing checkpoint", file=sys.stderr)
