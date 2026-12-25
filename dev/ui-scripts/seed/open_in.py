"""open_in.py <settings.json> <count> on|off: adds `count` programs to "Open in"."""
import json, os, sys

path, count, buttons = sys.argv[1], int(sys.argv[2]), sys.argv[3] == "on"
WINDOWS = os.name == "nt"
SYSTEM = os.environ.get("SystemRoot", "C:\\Windows") + "\\" if WINDOWS else "/usr/bin/"
# Every computer has these, except the old editor.
PROGRAMS = [
    ("Notepad", "System32\\notepad.exe", ""),
    ("Old editor", "no-such-folder\\editor.exe", "{path}:{line}"),
    ("Command Prompt", "System32\\cmd.exe", "/k cd /d {path}"),
    ("Registry Editor", "regedit.exe", ""),
    ("Character Map", "System32\\charmap.exe", ""),
    ("Help", "hh.exe", ""),
    ("Task Manager", "System32\\Taskmgr.exe", ""),
] if WINDOWS else [
    ("Text viewer", "cat", ""),
    ("Old editor", "no-such-folder/editor", "{path}:{line}"),
    ("Shell", "sh", "-c {path}"),
    ("File list", "ls", ""),
    ("Word count", "wc", ""),
    ("Head", "head", ""),
    ("Tail", "tail", ""),
]
settings = json.load(open(path, encoding="utf-8")) if os.path.exists(path) else {}
settings["open_in"] = {
    "buttons": buttons,
    "programs": [
        {"id": f"custom-{i}", "name": name, "path": SYSTEM + file, "args": args}
        for i, (name, file, args) in enumerate(PROGRAMS[:count], 1)
    ],
}
json.dump(settings, open(path, "w", encoding="utf-8", newline="\n"))
