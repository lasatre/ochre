"""The two real apps: how each is started in its own folder, driven, and closed again.

Every start begins from the same copy of the app's data, so no start inherits what the one before did.
"""

import json
import os
import re
import shutil
import socket
import subprocess
import time
from contextlib import contextmanager
from pathlib import Path

from . import drive, groups, helper, isolate
from .drive import Failed
from .usage import Trace

PROMPT_LIMIT = 30


def file_version(path):
    # The path goes in as a variable: as text in the command its own characters could end the string.
    out = subprocess.run(
        ["powershell.exe", "-NoProfile", "-Command", "(Get-Item -LiteralPath $env:BENCH_FILE).VersionInfo.ProductVersion"],
        env={**os.environ, "BENCH_FILE": str(path)}, capture_output=True, text=True, creationflags=helper.NO_WINDOW,
    )
    return out.stdout.strip() or "unknown"


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def folder_size(folder):
    return sum(f.stat().st_size for f in Path(folder).rglob("*") if f.is_file())


# Tiles of 16 pixels that change at once when a panel, a file or the settings appear.
OPENED = 200


class App:
    busy_limit = 10 * (os.cpu_count() or 1)  # 10 % of the whole CPU, in percent of one core
    quiet = False  # name busy programs on the console, never in a file

    def __init__(self, exe, run, info, api, claude, real_input=False):
        self.exe, self.run, self.info, self.api, self.claude = Path(exe), isolate.check_scratch(run) / self.name, info, api, Path(claude)
        self.real_input = real_input
        self.version = file_version(exe)
        self.sorting = self.rules(str(self.exe.parent))
        self.map_file = self.run / "map.json"
        self.clean = self.run / "clean"
        self.raw = Path(run) / "raw"
        self.raw.mkdir(parents=True, exist_ok=True)

    @property
    def map(self):
        return json.loads(self.map_file.read_text()) if self.map_file.exists() else {}

    def restore(self):
        """Puts the app's data and the made-up projects back to how they were after the first start."""
        for folder in self.kept():
            isolate.remove(folder, self.run)
            shutil.copytree(self.clean / folder.name, folder)
        for project in self.info["projects"]:
            for note in Path(project["root"]).glob("bench-notes-*.md"):
                note.unlink()

    def keep(self):
        isolate.remove(self.clean, self.run)
        for folder in self.kept():
            shutil.copytree(folder, self.clean / folder.name, ignore=shutil.ignore_patterns("owner.lock", "endpoint.json", "server-runtime.json", "*.sock", "lockfile"))

    def kept(self):
        """The app's data and its profile: T3 Code remembers open panels and the last thread in the profile."""
        return [self.home, self.run / "user"]

    def launch(self, label, *arguments):
        env = self.env()
        isolate.assert_isolated(env, self.run)
        helper.wait_calm()
        return helper.Sampler([str(self.exe), *arguments], self.raw / f"{self.name}-{label}.jsonl", env, cwd=env["USERPROFILE"], gpu=2000, claim=[self.exe.parent], ignore=[self.api.pid], quiet=self.quiet)

    def start(self, label, *arguments, restore=True):
        if restore:
            self.restore()
        return Session(self, label, arguments)


class T3(App):
    name, title, rules = "t3", "T3 Code", staticmethod(groups.t3)

    @property
    def home(self):
        return self.run / "t3home"

    def env(self):
        return isolate.t3_env(self.run, self.api.port, [self.claude.parent])

    def prepare(self, seed, say):
        state = isolate.prepare_t3(self.run, self.claude)
        shutil.copy2(Path(seed) / "t3home/userdata/statev2.sqlite", state)
        return []

    def reader(self, session):
        return drive.t3_controls(self.port)

    def map_arguments(self):
        self.port = free_port()
        return [f"--remote-debugging-port={self.port}"]


class Ochre(App):
    name, title, rules = "ochre", "Ochre", staticmethod(groups.ochre)

    @property
    def home(self):
        return self.run / "ochre"

    def env(self):
        return isolate.ochre_env(self.run, self.api.port, [self.claude.parent], self.claude)

    def prepare(self, seed, say):
        """The import is itself a measure. It leaves Ochre's host running, which ends with the job."""
        isolate.prepare_ochre(self.run)
        env = self.env()
        isolate.assert_isolated(env, self.run)
        command = [str(self.exe.with_name("ochre.exe")), "import-t3", "--path", str(Path(seed) / "t3home/userdata/statev2.sqlite")]
        with helper.Sampler(command, self.raw / "ochre-import.jsonl", env, interval=100, quiet=True) as s:
            ended = s.wait(lambda e: e["e"] == "exit" and e["pid"] == s.started["pid"], 600)
        if not ended or ended["code"]:
            raise SystemExit(f"Ochre's import failed ({ended and ended['code']})")
        peak = max((sum(p[3] for p in e["p"]) for e in s.events if e["e"] == "s"), default=0)
        return [("import.time", (ended["at"] - s.started["t"]) / 1000), ("import.memory", peak / 1e6)]

    def reader(self, session):
        return drive.uia_controls

    def map_arguments(self):
        return []


class Running:
    """Agents at work, and a way to wait for the last one."""

    def __init__(self, session, load, since, answers):
        self.session, self.load, self.since, self.answers = session, load, since, answers

    def pieces(self):
        """What reached the agents: it must be the same under both apps."""
        return sum(e["pieces"] for e in self.session.app.api.requests(self.since))

    def wait(self):
        limit = time.perf_counter() + self.load.seconds * 1.5 + PROMPT_LIMIT
        while time.perf_counter() < limit:
            log = self.session.app.api.requests(self.since)
            if len(log) >= self.answers:
                time.sleep(1)
                return
            time.sleep(0.25)
        raise Failed(f"only {len(log)} of {self.answers} answers were asked for")


class Session:
    def __init__(self, app, label, arguments=()):
        self.app, self.window, self.opened = app, None, None
        self.map = app.map
        self.threads = self.map.get("common", [])
        self.sampler = app.launch(label, *arguments).__enter__()
        try:
            self.window = drive.Window(self.sampler.started["pid"], app.raw / f"{app.name}-{label}-window.jsonl", app.real_input)
            self.window.wait_shown()
            if at := os.environ.get("OCHRE_BENCH_AT"):
                x, y = map(int, at.split(","))
                left, top, right, bottom = self.window.about["rect"]
                self.window.do("place", x=x, y=y, w=right - left, h=bottom - top)
                inner = self.window.about["client"]
                self.window.about["client"] = [inner[0] + x - left, inner[1] + y - top, *inner[2:]]
            if app.real_input:
                try:
                    self.window.do("front")
                except Failed:
                    pass  # each real input checks it again and says so
            self.started = self._started()
        except Failed:
            self.close()
            raise

    def _started(self):
        begin = self.sampler.started["t"]
        lines = self.window.lines
        first = lines.wait(lambda e: e["e"] == "f", 30)
        if not first:
            raise Failed("the window showed no picture")
        # The window's own picture must rest for a second and a half: helpers start late.
        limit = time.perf_counter() + 60
        while time.perf_counter() < limit:
            time.sleep(0.1)
            now = time.perf_counter() * 1000
            screen = self.window.screen_from_start()
            if now - first["t"] > 1500 and screen.first_change(now - 1500, None, tolerance=3) is None:
                break
        out = {"window": first["t"] - begin}
        for name, rect in (("list", self.map.get("sidebar")), ("ready", None)):
            if rect or name == "ready":
                answer = screen.settled(first["t"] - 1, now, rect)
                if answer.done:
                    out[name] = answer.done - begin
        return out

    def _place(self, name):
        name = "thread:000" if name == "long" else name
        if name not in self.map:
            raise Failed(f"control not found: {name}")
        return self.map[name]

    def _timed(self, action, rect=None, at_least=0):
        t, answer = self.window.watch(action, rect)
        if answer.done is None:
            raise Failed(answer.why)
        # A row that only lights up under the pointer has not opened anything.
        if self.window.screen().first_change(t, rect, tolerance=at_least) is None:
            raise Failed("too little of the window changed")
        return answer.done - t

    def open(self, name):
        w = self.window
        if name == "long" or name.startswith("thread:"):
            self.text = None
            t, answer = w.watch(lambda: w.click(self._place(name)), self._place("content"))
            if "composer" in self.map:
                x, _, width, _ = self._place("composer")
                _, y, _, height = self._place("content")
                shown = w.screen().settled(t, time.perf_counter() * 1000, (x, y, width, height)).done
                self.text = shown and shown - t
            if answer.done is None:
                raise Failed(answer.why)
            return answer.done - t
        if name == "search":
            w.click(self._place("search"))
            time.sleep(0.5)
            return self._timed(lambda: w.do("text", text="Long history"), self._place("sidebar"))
        if name in ("diff", "file"):
            target = self._place("diff" if name == "diff" else "file")
            w.watch(lambda: w.click(self._place("panel")))
            if name == "file":
                w.watch(lambda: w.click(self._place("files")))
            return self._timed(lambda: w.click(target), at_least=OPENED)
        return self._timed(lambda: w.click(self._place(name)), at_least=OPENED)

    def conversation(self):
        """How long the thread opened last took until its conversation stood still."""
        if self.text is None:
            raise Failed("the conversation did not change or did not come to rest")
        return self.text

    def leave(self, name):
        w = self.window
        if name == "search":
            for _ in "Long history":
                w.do("key", vk=drive.VK["back"])
        elif name in ("diff", "file"):
            w.click(self._place("panel"))
        w.do("key", vk=drive.VK["escape"])
        time.sleep(1)

    def scroll(self, seconds):
        w, (x, y, width, height) = self.window, self._place("content")
        try:
            self.open("long")
        except Failed:
            pass  # it is open already, so nothing changes
        w._fold()
        begin, steps = time.perf_counter(), round(seconds * 30)
        for step in range(steps):
            # Up, half way back, up again and all the way down; one notch every 1/30 s. Going up for
            # half the time in one go reaches the top of the thread, where nothing can move.
            part = step / steps
            up = part < 0.3 or 0.45 <= part < 0.65
            w.do("wheel", x=round(x + width / 2), y=round(y + height / 2), delta=120 if up else -120)
            time.sleep(1 / 30)
        # Near the end the thread is back at its bottom and has nothing left to scroll.
        end = begin + (time.perf_counter() - begin) * 0.95
        seen = w.screen().cadence(begin * 1000, end * 1000, (x, y, width, height))
        if not seen:
            raise Failed("the thread did not scroll")
        return seen

    def type(self, letters):
        w, place, out = self.window, self._place("composer"), []
        w.click(place)
        time.sleep(0.5)
        for i in range(letters):
            w._fold()
            t = w.do("text", text="the quick brown fox "[i % 20])
            seen = None
            while seen is None and time.perf_counter() * 1000 - t < 1000:
                time.sleep(0.02)
                seen = w.screen().first_change(t, place)
            if seen is not None:
                out.append(seen - t)
            time.sleep(0.1)
        for _ in range(letters):
            w.do("key", vk=drive.VK["back"])
        # A space may leave no mark on the screen; most letters must.
        if len(out) < letters * 0.6:
            raise Failed(f"only {len(out)} of {letters} letters showed")
        return out

    def agents(self, load):
        w, api = self.window, self.app.api
        # The seed pins the first eight threads. A pinned row stays where it is when its agent starts.
        names = ["thread:000", *self.threads[:7]][: load.agents]
        if len(names) < load.agents:
            raise Failed(f"only {len(names)} threads are in view for {load.agents} agents")
        since = api.position()
        for name in names:
            w.watch(lambda n=name: w.click(self._place(n)), self._place("content"))
            w.click(self._place("composer"))
            time.sleep(0.2)
            w.do("text", text=load.prompt)
            time.sleep(0.2)
            w._fold()
            w.do("key", vk=drive.VK["enter"])
        rounds = re.search(r"work=(\d+)", load.prompt)
        running = Running(self, load, since, load.agents * (int(rounds[1]) + 1 if rounds else 1))
        # The thread opened last is the one in view.
        if api.first_piece(since, load.agents, PROMPT_LIMIT) is None:
            raise Failed("the agents did not ask for anything")
        return running

    def settle(self, seconds):
        """Waits until no process of the app has come or gone for a while; T3 starts helpers late."""
        end = time.perf_counter() + seconds
        limit = end + 60
        while time.perf_counter() < end:
            count = sum(e["e"] in ("proc", "exit") for e in self.sampler.events)
            time.sleep(min(1, max(0.05, end - time.perf_counter())))
            if sum(e["e"] in ("proc", "exit") for e in self.sampler.events) != count:
                end = min(limit, max(end, time.perf_counter() + min(seconds, 10)))

    def minimize(self):
        self.window.do("minimize")

    def restore(self):
        self.window.do("restore")
        time.sleep(1)

    @contextmanager
    def span(self):
        times = [self.sampler.mark("begin")]
        yield times
        times.append(self.sampler.mark("end"))

    def outside(self, trace):
        return trace.outside(*self.whole)

    def close(self):
        """Asks the window to close, as its X does; what is left after a while is ended with the job."""
        if self.window:
            try:
                self.window.do("close")
                self.sampler.wait(lambda e: e["e"] == "exit" and e["pid"] == self.sampler.started["pid"], 8)
            except (Failed, RuntimeError):
                pass
            self.window.close()
        self.sampler.__exit__()
        trace = Trace(self.sampler.events, self.app.sorting)
        self.whole = (trace.start, trace.end["t"] if trace.end else trace.start)
        return trace


class Api:
    """The fake API in a process of its own, so that its work is not the runner's."""

    def __init__(self, log):
        from . import PYTHON

        self.log = Path(log)
        self.log.parent.mkdir(parents=True, exist_ok=True)
        self.proc = subprocess.Popen([PYTHON, "-m", "ochrebench.fake_api", "--log", str(self.log)], cwd=helper.HERE, stdout=subprocess.PIPE, text=True, creationflags=helper.NO_WINDOW)
        self.pid = self.proc.pid
        self.port = json.loads(self.proc.stdout.readline())["port"]

    def position(self):
        return self.log.stat().st_size if self.log.exists() else 0

    def lines(self, since=0):
        if not self.log.exists():
            return []
        with open(self.log, "rb") as f:
            f.seek(since)
            return [json.loads(x) for x in f.read().split(b"\n")[:-1]]

    def requests(self, since):
        return [e for e in self.lines(since) if e["e"] == "request" and e["stream"] and e["pieces"] > 2]

    def first_piece(self, since, agents, timeout):
        limit = time.perf_counter() + timeout
        while time.perf_counter() < limit:
            begun = [e for e in self.lines(since) if e["e"] == "begin" and e["round"] == 0]
            if len(begun) >= agents:
                return begun[agents - 1]["t"]
            time.sleep(0.05)
        return None

    def close(self):
        # Our own child.
        self.proc.kill()
        self.proc.wait()
        self.proc.stdout.close()
