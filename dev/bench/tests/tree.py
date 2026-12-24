"""A small process tree with known contents, for the sampler's test. Prints what it did to a file."""

import json
import os
import subprocess
import sys
import time

role = sys.argv[1]
if role == "root":
    out = sys.argv[2]
    me = [sys.executable, "-I", os.path.abspath(__file__)]
    hidden = subprocess.CREATE_NO_WINDOW
    facts = {"root": os.getpid(), "git": []}
    burner = subprocess.Popen([*me, "burn", "0.8"], stdout=subprocess.PIPE, creationflags=hidden)
    facts["burner"] = burner.pid
    for _ in range(12):
        git = subprocess.Popen(["git", "--version"], stdout=subprocess.DEVNULL, creationflags=hidden)
        git.wait()
        facts["git"].append(git.pid)
    # cmd ends at once and leaves its child behind.
    shell = subprocess.Popen(["cmd.exe", "/d", "/c", "start", "/b", "", *me, "sleep", "1.5"], creationflags=hidden)
    shell.wait()
    facts["shell"] = shell.pid
    away = subprocess.Popen([*me, "sleep", "2.5"], creationflags=hidden | subprocess.CREATE_BREAKAWAY_FROM_JOB)
    facts["away"] = away.pid
    facts["burned_ms"] = float(burner.communicate()[0])
    with open(out, "w") as f:
        json.dump(facts, f)
    time.sleep(1.5)
elif role == "burn":
    while time.process_time() < float(sys.argv[2]):
        pass
    print(time.process_time() * 1000)
else:
    time.sleep(float(sys.argv[2]))
