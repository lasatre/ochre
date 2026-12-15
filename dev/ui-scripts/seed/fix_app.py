"""Unwraps the MCP app output the engine demoted to a plain `result` (a tool's own output may
not carry the app key), so the seeded call shows as the app row the capture would have made.
Usage: fix_app.py <ochre.sqlite>; run while no owner has the home open."""
import json
import sqlite3
import sys

db = sqlite3.connect(sys.argv[1])


def unwrap(item):
    kind = item.get("kind", {})
    out = kind.get("output")
    if kind.get("type") != "tool-call" or not out or "ochreMcpApp" not in out:
        return False
    inner = json.loads(out).get("result", {})
    if "ochreMcpApp" not in inner:
        return False
    kind["output"] = json.dumps(inner, separators=(",", ":"))
    return True


for table, key in (("entities", "body"), ("events", "body")):
    for row_id, body in db.execute(f"select rowid, {key} from {table} where {key} like '%ochreMcpApp%'").fetchall():
        data = json.loads(body)
        item = data if table == "entities" else data.get("item", {})
        if unwrap(item):
            db.execute(f"update {table} set {key} = ? where rowid = ?", (json.dumps(data, separators=(",", ":")), row_id))
db.commit()
