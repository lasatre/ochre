"""Makes a headless script wait for the host's answers instead of the virtual clock.

usage: await_keys.py <script.json> <baseline tree> [mark]

The window asks the host for git state and file lists in the background; under load they
arrive after a fast virtual clock has moved on. When the recorded tree holds an element that
only exists once an answer came (`git-quick`, the git actions of the details card), an event
that waits for that element (`wait_s`: real seconds, clock stopped) goes in just before the
mark the tree is taken at, or at the end of the script."""
import json
import os
import sys

# Elements that mount only once the host answered, by the element whose presence in the
# recorded tree says the answer is part of it.
KEYS = {
    "git-quick": "git-quick",
    "repository-branch-0": "repository-section-0",
    "repository-branch-1": "repository-branch-1",
    # The diff panel's header comes with the branch the host reads.
    "diff-head": "diff-head",
    # The composer offers Send again once the turn it started is over.
    "composer-send": "composer-send",
    "actions-import-0": "actions-import-0",
    # A finished turn's empty changed-files row (`OCHRE_UI_SETTLE_MARKS=1`, set by run-all.sh):
    # the row comes after the turn's last snapshot and its diff.
    "diff-settled": "diff-settled",
}

script, base = sys.argv[1], sys.argv[2]
mark = sys.argv[3] if len(sys.argv) > 3 else ""
if not os.path.exists(base):
    sys.exit(0)
tree = open(base, encoding="utf-8").read()
keys = [k for k, shown in KEYS.items() if f'"key": "{shown}"' in tree]
# A branch button has its key only once the host named the branch (`OCHRE_UI_SETTLE_MARKS`).
keys += [k for k in ("branch-trigger", "details-branch") if f'"key": "{k}"' in tree]
data = json.load(open(script, encoding="utf-8"))
events = data["events"]
# A tap on a branch button or on a listed pull request waits for it too.
for e in events:
    key = e.get("key") or ""
    if e.get("type") == "tap" and key.startswith(("branch-trigger", "details-branch", "pr-row-")):
        e.setdefault("wait_s", 30)
at = None
for i, e in enumerate(events):
    if e.get("type") == "mark" and e.get("name") == mark and mark:
        at = i
        break
if at is None and events and events[-1].get("type") == "mark":
    at = len(events) - 1
if at is None:
    # The end of a script is where its last event lies: a later event would run the clock on.
    t = max((e["t"] for e in events), default=0.0)
    at = len(events)
else:
    t = events[at]["t"] - 0.001
waits = [{"t": t, "type": "mark", "name": "settled", "key": k, "wait_s": 30} for k in keys]
events[at:at] = waits
# What the answer set moving comes to rest before the tree is taken, unless the mark lies in the
# middle of a drag. The Windows trees were recorded without this pause.
dragging = any(e["t"] + e.get("dur", 0) > t for e in events[:at] if e.get("type") == "drag")
if waits and not dragging and sys.platform == "linux":
    for e in events[at + len(waits) :]:
        e["t"] += 1.0
    if at + len(waits) == len(events):
        events.append({"t": t + 1.0, "type": "mark", "name": "rested"})
json.dump(data, open(script, "w", encoding="utf-8", newline="\n"))
