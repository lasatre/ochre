"""The rows `work-log.json` opens: the turn, its first thought and its first tool call, on one line.
Usage: work_rows.py <home>/ochre.sqlite <thread id>"""

import json
import sqlite3
import sys

path, thread = sys.argv[1].replace("\\", "/"), sys.argv[2]
db = sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=5)
rows = [(kind, json.loads(body)) for kind, body in db.execute("select kind, body from entities")]
db.close()
mine = sorted((b["id"], kind, b) for kind, b in rows if b.get("thread_id") == thread)
turn = next(id for id, kind, _ in mine if kind == "turn")
first = lambda wanted: next(id for id, kind, b in mine if kind == "item" and b["kind"]["type"] == wanted)
print(turn, first("reasoning"), first("tool-call"))
