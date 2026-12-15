"""Gives the seeded scheduled tasks fixed ids, times and webhook token so a run's tree is
repeatable. Usage: fix_tasks.py <scheduled-tasks.json> (the owner must have stopped)."""

import json
import sys

ids = {"Daily review": "daily", "Hook": "hook", "Later": "later"}
path = sys.argv[1]
tasks = json.load(open(path, encoding="utf-8"))
for task in tasks:
    task["id"] = "scheduled-task:" + ids[task["title"]]
    task["created_at"] = task["updated_at"] = 1_700_000_000_000
    if task.get("next_run_at") is not None:
        task["next_run_at"] = 1_900_000_000_000
    if task.get("webhook_token"):
        task["webhook_token"] = "A" * 43
tasks.sort(key=lambda t: t["id"])
with open(path, "w", encoding="utf-8", newline="\n") as f:
    json.dump(tasks, f, indent=2)
