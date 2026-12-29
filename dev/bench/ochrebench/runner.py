"""Runs the blocks in turns and writes every single value down as it comes.

One round of a block starts the apps in the order A B B A. A slow drift of the PC then hits both alike,
and each app is measured twice under equal conditions, which shows how far it differs from itself.

`results.jsonl` holds one JSON object per line. The values of a start count only once its `done` line is
there, so a run that was cut off goes on where it stopped and never counts half a start.
"""

import json
import os
import time
from datetime import date
from pathlib import Path

from .drive import Failed

ORDER = (0, 1, 1, 0)
TRIES = 6


class Busy(RuntimeError):
    pass


class Results:
    def __init__(self, folder):
        self.path = Path(folder) / "results.jsonl"
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.done = {tuple(e["key"]) for e in self.read() if e["e"] == "done"}

    def read(self):
        if not self.path.exists():
            return []
        out = []
        for line in self.path.read_text(encoding="utf-8").splitlines():
            try:
                out.append(json.loads(line))
            except json.JSONDecodeError:
                continue  # the line the abort cut in two
        return out

    def write(self, lines):
        # A cut-off last line must not swallow the next one.
        whole = not self.path.exists() or self.path.stat().st_size == 0 or self.path.read_bytes()[-1:] == b"\n"
        with open(self.path, "a", encoding="utf-8", newline="\n") as f:
            if not whole:
                f.write("\n")
            for line in lines:
                f.write(json.dumps(line, ensure_ascii=False) + "\n")
            f.flush()
            os.fsync(f.fileno())

    def head(self, **facts):
        """What this folder's run is. A folder is not reused for a run with another content."""
        old = next((e for e in self.read() if e["e"] == "head"), None)
        if old is None:
            self.write([{"e": "head", "date": str(date.today()), **facts}])
        elif {k: old.get(k) for k in facts} != facts:
            changed = [k for k in facts if old.get(k) != facts[k]]
            raise SystemExit(f"this folder holds another run ({', '.join(changed)} differ); use a new --out")


def one_start(app, block, plan, number):
    """One start of one app. Gives its lines, or raises `Busy`."""
    lines = []

    def note(measure, value, why=None):
        line = {"e": "value", "block": block.name, "app": app.name, "measure": measure, "value": value}
        lines.append({**line, "why": why} if value is None else line)

    try:
        session = app.start(f"{block.name}-{number}")
    except Failed as e:
        for measure in block.gives:
            note(measure, None, f"it did not start: {e}")
        return lines, []
    later = None
    try:
        later = block.run(session, note, plan)
    except Failed as e:
        given = {line["measure"] for line in lines}
        for measure in block.gives:
            if measure not in given:
                note(measure, None, str(e))
    finally:
        trace = session.close()
    if (load := session.outside(trace)) > app.busy_limit:
        raise Busy(f"other programs used {load:.0f} % of the CPU")
    if later:
        later(trace)
    return lines, trace.problems(*session.whole)


def run(apps, plan, results, say=print, pause=20, only=None, screen_on=lambda: True):
    """Runs everything of `plan` that `results` does not have yet."""
    blocks = [b for b in plan.blocks if not only or b.name in only]
    total = sum(b.rounds for b in blocks) * len(ORDER)
    at = 0
    for block in blocks:
        for round_ in range(block.rounds):
            for position, which in enumerate(ORDER):
                at += 1
                app, key = apps[which], (block.name, round_, position)
                if key in results.done:
                    continue
                for attempt in range(1, TRIES + 1):
                    say(f"[{at}/{total}] {block.name}, round {round_ + 1} of {block.rounds}: {app.title}")
                    try:
                        lines, problems = one_start(app, block, plan, f"{round_}-{position}-{attempt}")
                        if not screen_on():
                            raise Busy("the screen was off")
                        break
                    except Busy as e:
                        say(f"  thrown away: {e}")
                        results.write([{"e": "discarded", "key": key, "app": app.name, "why": str(e)}])
                        if attempt == TRIES:
                            raise SystemExit("The PC is not quiet. Close what is running and start the same command again; it goes on here.")
                        time.sleep(pause)
                # The first start of each app meets cold caches, so its times are kept apart.
                first = block.name == "start" and round_ == 0 and position < 2
                results.write([{**line, "key": key, "first": first} for line in lines]
                              + [{"e": "problem", "key": key, "app": app.name, "why": p} for p in problems]
                              + [{"e": "done", "key": key, "app": app.name}])
                results.done.add(key)
