"""The benchmark's command line. `python bench.py --help`; see README.md."""

import argparse
import ctypes
import json
import os
import shutil
import subprocess
import sys
import time
import winreg
from datetime import date
from pathlib import Path

from ochrebench import apps, drive, guard, helper, isolate, measures, report, runner, seed

PROGRAMS = Path(os.path.expanduser("~")) / "AppData/Local/Programs"


def say(text):
    print(text, flush=True)


def shell(script, **variables):
    out = subprocess.run(["powershell.exe", "-NoProfile", "-Command", script], env={**os.environ, **variables}, capture_output=True, text=True, creationflags=helper.NO_WINDOW)
    return out.stdout.strip()


def pc():
    """The PC by processor, graphics card, memory and Windows version, and by nothing else."""
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
        cpu = " ".join(winreg.QueryValueEx(key, "ProcessorNameString")[0].split())
    gpu = " + ".join(sorted({x.strip() for x in shell("(Get-CimInstance Win32_VideoController).Name").splitlines() if x.strip()}))

    class Memory(ctypes.Structure):
        _fields_ = [("length", ctypes.c_ulong), ("load", ctypes.c_ulong)] + [(n, ctypes.c_ulonglong) for n in "total free page_total page_free virtual virtual_free extended".split()]

    memory = Memory(length=ctypes.sizeof(Memory))
    ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(memory))
    v = sys.getwindowsversion()
    return f"{cpu}, {gpu}, {round(memory.total / 2**30)} GB, Windows {'11' if v.build >= 22000 else '10'} build {v.build}"


def find_program(given, folder, pattern):
    if given:
        path = Path(given)
    else:
        found = [p for p in (PROGRAMS / folder).glob(pattern) if "uninst" not in p.name.lower()]
        path = found[0] if len(found) == 1 else None
    if not path or not path.is_file():
        raise SystemExit(f"no program {pattern} in {PROGRAMS / folder}; name it with --{'t3' if folder == 't3code' else 'ochre'}")
    return path.resolve()


def preflight(o):
    """What must hold before a window opens. Everything wrong is listed at once."""
    wrong = []
    if any(k in os.environ for k in ("OCHRE_MCP_TOKEN", "OCHRE_HOME", "CLAUDECODE", "T3CODE_HOME")):
        wrong.append("this was started from inside Ochre, T3 Code or an agent; start it from a plain terminal")
    for program in (o.t3, o.ochre):
        folder = str(program.parent)
        if running := shell("(Get-Process | Where-Object { $_.Path -and $_.Path.StartsWith($env:BENCH_DIR + '\\', 'OrdinalIgnoreCase') }).Name", BENCH_DIR=folder):
            wrong.append(f"{', '.join(sorted(set(running.split())))} is running; close the app first, the benchmark never closes a program it did not start")

    class Power(ctypes.Structure):
        _fields_ = [("line", ctypes.c_ubyte), ("flag", ctypes.c_ubyte), ("percent", ctypes.c_ubyte), ("saver", ctypes.c_ubyte), ("life", ctypes.c_ulong), ("full", ctypes.c_ulong)]

    power = Power()
    ctypes.windll.kernel32.GetSystemPowerStatus(ctypes.byref(power))
    if power.line == 0:
        wrong.append("the PC runs on its battery")
    if not o.claude.is_file():
        wrong.append(f"no claude program at {o.claude}")
    if wrong:
        raise SystemExit("Not started:\n" + "\n".join(f"- {w}" for w in wrong))


def warn(o, minutes):
    if not o.windows:
        raise SystemExit("This opens windows of both apps on this screen again and again. Add --windows to allow it.")
    say(f"\nWindows of T3 Code and Ochre will open and close on this screen for about {minutes:.0f} minutes. Do not use the PC meanwhile.")
    if o.real_input:
        say("With --real-input the pointer moves and keys are pressed for real, but only while a measured window is in front.")
    say("Both apps run in a folder of their own, with a made-up login and a local server instead of the real one. Ctrl+C stops everything.")
    for left in range(o.countdown, 0, -1):
        print(f"\rStarting in {left:2} s ", end="", flush=True)
        time.sleep(1)
    print()


def make_seed(out, size, number):
    file = Path(out) / "seed.json"
    if file.exists():
        info = json.loads(file.read_text(encoding="utf-8"))
        if (info["size"], info["number"]) != (size, number):
            raise SystemExit(f"{out} holds another seed; use another folder")
        seed.check_fresh(info)
        return info
    say(f"Making the {size} database (number {number}) ...")
    return seed.make(Path(out), size, number)


def set_up(o):
    """Data, first starts and the map. Skipped if this folder already has them."""
    out = isolate.check_scratch(o.out)
    info = make_seed(out / "seed", o.size, o.number)
    apis = {name: apps.Api(out / "raw" / f"api-{name}.jsonl") for name in ("t3", "ochre")}
    both = [kind(exe, out, info, apis[kind.name], o.claude, o.real_input) for kind, exe in ((apps.T3, o.t3), (apps.Ochre, o.ochre))]
    results = runner.Results(out)
    for app in both:
        if app.map_file.exists():
            continue
        say(f"{app.title} {app.version}: first start")
        shutil.rmtree(app.run, ignore_errors=True)
        extra = app.prepare(out / "seed", say)
        seed.write_claude_sessions(info, app.env()["CLAUDE_CONFIG_DIR"])
        # T3 brings the database up to its own version here, and both apps build what they keep.
        session = app.start("first", restore=False)
        session.settle(o.warm)
        session.close()
        app.keep()
        say(f"{app.title}: finding the controls")
        session = app.start("map", *app.map_arguments())
        try:
            session.settle(5)
            found = drive.make_map(session.window, app.reader(session))
            hz = session.window.about["hz"]
        finally:
            session.close()
        found["hz"] = hz
        extra += [("size.program", apps.folder_size(app.exe.parent) / 1e6), ("size.data", apps.folder_size(app.clean) / 1e6)]
        key = ["setup", 0, app.name]
        results.write([{"e": "value", "block": "setup", "app": app.name, "measure": m, "value": v, "key": key, "first": False} for m, v in extra] + [{"e": "done", "key": key, "app": app.name}])
        app.map_file.write_text(json.dumps(found, indent=1))
    maps = [app.map for app in both]
    common = sorted(n for n in set(maps[0]) & set(maps[1]) if n.startswith("thread:") and n != "thread:000")
    for app, map_ in zip(both, maps):
        app.map_file.write_text(json.dumps({**map_, "common": common}, indent=1))
        missing = [c for c in [*drive.CONTROLS, "thread:000"] if c not in map_]
        if missing:
            say(f"{app.title}: not found, so the measures that need them will be reported as failed: {', '.join(missing)}")
    if not common:
        raise SystemExit("the two apps show no thread in common; look at the two map.json files")
    return out, both, apis, results


def finish(apis):
    for api in apis.values():
        api.close()


def smoke(o):
    """One careful start of each app, and what it changed outside its folder."""
    preflight(o)
    warn(o, 4)
    before = guard.look()
    apis = {}
    try:
        out, both, apis, _ = set_up(o)
        for app in both:
            session = app.start("smoke")
            try:
                say(f"{app.title}: started in {session.started.get('ready', float('nan')):.0f} ms; {len(app.map)} controls found")
                for name in (session.threads[0], "long", "settings"):
                    try:
                        say(f"  open {name}: {session.open(name):.0f} ms")
                    except drive.Failed as e:
                        say(f"  open {name}: failed, {e}")
            finally:
                trace = session.close()
            say("  processes:")
            for line in sorted({f"    {p['group']:<12} {p['chain']}" for p in trace.listing()}):
                say(line)
            for problem in trace.problems(*session.whole):
                say(f"  problem: {problem}")
            if trace.end and trace.end["left"]:
                say(f"  still running after the end: {trace.end['left']}")
    finally:
        finish(apis)
        time.sleep(2)
        found = guard.changes(before, guard.look())
        say("\nChanged outside the benchmark's folder while it ran (by the apps or by anything else on this PC):" if found else "\nNothing changed in the places outside the folder that are watched.")
        for line in found:
            say(f"  {line}")


def measure(o):
    preflight(o)
    plan = measures.plan(o.plan)
    warn(o, plan.seconds() / 60 + 3)
    # The screen must stay on and the PC awake, for as long as this process lives.
    ctypes.windll.kernel32.SetThreadExecutionState(0x80000003)
    apis = {}
    try:
        out, both, apis, results = set_up(o)
        results.head(versions={a.name: a.version for a in both}, pc=pc(), plan=plan.name, size=o.size, number=o.number, hz=both[0].map["hz"], real_input=o.real_input)
        runner.run(both, plan, results, say=say, only=o.only)
        for why in apps.check_same_work({name: api.lines() for name, api in apis.items()}):
            results.write([{"e": "problem", "key": ["setup", 0, "t3"], "app": "both", "why": f"the agents did not get the same work: {why} (T3 Code against Ochre)"}])
    finally:
        finish(apis)
    report.write(out)
    say(f"\nReport: {out / 'report.md'} and {out / 'report.html'}")


def dry_run(o):
    from ochrebench import standin

    out = Path(o.out)
    results = runner.Results(out)
    results.head(versions={"t3": "stand-in", "ochre": "stand-in"}, date=str(date.today()), pc=pc(), plan="dry", size="none", hz=60)
    pair = [standin.StandIn("t3", "stand-in, quick", out, tool=True), standin.StandIn("ochre", "stand-in, slow and failing", out, slow=4, memory=90, fails=["diff"])]
    runner.run(pair, measures.plan("dry"), results, say=say)
    report.write(out)
    say(f"Report: {out / 'report.md'}")


def main():
    p = argparse.ArgumentParser(description="Measures Ochre against T3 Code's desktop app.")
    commands = p.add_subparsers(dest="command", required=True)
    c = commands.add_parser("seed", help="make the made-up database and its projects")
    c.add_argument("--out", required=True)
    c.add_argument("--size", choices=seed.SIZES, default="small")
    c.add_argument("--number", type=int, default=1)
    c = commands.add_parser("dry-run", help="run everything against two stand-in programs, without a window")
    c.add_argument("--out", required=True)
    c = commands.add_parser("report", help="write the report of a run again")
    c.add_argument("--out", required=True)
    for name, text in (("smoke", "start each app once and list what it changed outside its folder"), ("run", "measure")):
        c = commands.add_parser(name, help=text)
        c.add_argument("--out", required=True, help="an empty folder outside your profile, or one to go on in")
        c.add_argument("--size", choices=seed.SIZES, default="small")
        c.add_argument("--number", type=int, default=1)
        c.add_argument("--t3", help="T3 Code's program, if not in the usual place")
        c.add_argument("--ochre", help="ochre-app.exe, if not in the usual place")
        c.add_argument("--claude", type=Path, default=Path(os.path.expanduser("~")) / ".local/bin/claude.exe")
        c.add_argument("--windows", action="store_true", help="allow windows to open on this screen")
        c.add_argument("--real-input", action="store_true", help="move the real pointer and press real keys")
        c.add_argument("--countdown", type=int, default=15)
        c.add_argument("--warm", type=float, default=30, help="seconds the first start of each app gets")
        if name == "run":
            which = c.add_mutually_exclusive_group()
            which.add_argument("--quick", dest="plan", action="store_const", const="quick", help="under 10 minutes, few repeats")
            which.add_argument("--full", dest="plan", action="store_const", const="full", help="about 4 hours")
            which.add_argument("--leak", dest="plan", action="store_const", const="leak", help="an hour of use per start, about 4 hours")
            c.add_argument("--only", nargs="+", help="only these blocks: start use rest agents1 agents4 agents10")
            c.set_defaults(plan="quick")
    o = p.parse_args()
    if o.command == "seed":
        info = make_seed(isolate.check_scratch(o.out), o.size, o.number)
        say(json.dumps({"projects": len(info["projects"]), "threads": len(info["threads"]), "content_sha256": info["content_sha256"]}))
    elif o.command == "report":
        report.write(o.out)
    elif o.command == "dry-run":
        dry_run(o)
    else:
        o.t3 = find_program(o.t3, "t3code", "*.exe")
        o.ochre = find_program(o.ochre, "Ochre", "ochre-app.exe")
        (smoke if o.command == "smoke" else measure)(o)


if __name__ == "__main__":
    main()
