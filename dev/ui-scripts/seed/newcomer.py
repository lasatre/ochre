"""Makes a newcomer's profile: a T3 Code database and Claude Code sessions, all made up.

newcomer.py <profile folder> <folder for the projects> [t3] [sessions]
"""

import json
import os
import re
import sqlite3
import sys
import time
import uuid

profile, work, *wanted = sys.argv[1:]
STAMP = "2026-12-01T12:00:00.000Z"


def folder(name):
    path = os.path.join(work, name)
    os.makedirs(os.path.join(path, ".git"), exist_ok=True)
    with open(os.path.join(path, ".git", "HEAD"), "w", encoding="utf-8", newline="\n") as f:
        f.write("ref: refs/heads/main\n")
    return path


def t3():
    # The tables the importer reads, from T3's migrations; ochre-import's tests have them too.
    tests = os.path.join(os.path.dirname(__file__), "../../../crates/ochre-import/src/tests.rs")
    with open(tests, encoding="utf-8") as f:
        tables = re.findall(r'"(CREATE TABLE [^"]+)"', f.read())
    home = os.path.join(profile, ".t3", "userdata")
    os.makedirs(home, exist_ok=True)
    db = sqlite3.connect(os.path.join(home, "statev2.sqlite"))
    for table in tables:
        db.execute(table)
    for project, name in (("p1", "garden-planner"), ("p2", "recipe-box")):
        db.execute(
            "INSERT INTO projection_projects VALUES (?, ?, ?, NULL, '[]', ?, ?, NULL)",
            (project, name, folder(name), STAMP, STAMP),
        )
    threads = (
        ("t1", "p1", "Plan the vegetable beds"),
        ("t2", "p1", "Water only on dry days"),
        ("t3", "p2", "Scale a recipe to six people"),
    )
    for thread, project, title in threads:
        db.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title,"
            " default_provider, runtime_mode, interaction_mode, created_at, updated_at,"
            " payload_json) VALUES (?, ?, ?, 'claudeAgent', 'full-access', 'default', ?, ?, ?)",
            (thread, project, title, STAMP, STAMP, json.dumps({"id": thread})),
        )
    db.commit()
    db.close()


def sessions():
    home = os.path.join(profile, ".claude", "projects")
    found = (("weather-widget", 4), ("tiny-synth", 3), ("notes", 1))
    for days, (name, count) in enumerate(found, start=1):
        cwd = folder(name)
        os.makedirs(os.path.join(home, name), exist_ok=True)
        for n in range(count):
            session = str(uuid.uuid5(uuid.NAMESPACE_URL, f"{name}/{n}"))
            common = {"sessionId": session, "cwd": cwd, "timestamp": STAMP}
            said = {"role": "user", "content": f"Look at part {n} of {name}"}
            reply = {
                "role": "assistant",
                "model": "claude-sonnet-4-5",
                "content": [{"type": "text", "text": "Done."}],
            }
            lines = (
                {"type": "user", "uuid": f"{session}-u", "message": said, **common},
                {"type": "assistant", "uuid": f"{session}-a", "message": reply, **common},
            )
            path = os.path.join(home, name, f"{session}.jsonl")
            with open(path, "w", encoding="utf-8", newline="\n") as f:
                f.writelines(json.dumps(line) + "\n" for line in lines)
            # Newest first is the order they are listed and imported in.
            at = time.time() - days * 86_400 - n
            os.utime(path, (at, at))


for kind, make in (("t3", t3), ("sessions", sessions)):
    if not wanted or kind in wanted:
        make()
