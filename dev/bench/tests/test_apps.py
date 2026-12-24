"""The adapters of the real apps with a harmless program and a pretend window in their place."""

import json
import os
import shutil
import sys
import threading
import time
import unittest
import urllib.request
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from ochrebench import apps, drive, groups, measures, seed, workload
from ochrebench.detector import Screen

W, H, ACROSS = 1280, 864, 80
MAP = {
    "sidebar": [0, 0, 256, H], "content": [260, 48, 900, 650], "composer": [300, 760, 500, 20], "settings": [8, 820, 32, 32], "search": [40, 40, 100, 20],
    "panel": [1200, 8, 28, 28], "diff": [1000, 400, 200, 30], "files": [1000, 440, 200, 30], "file": [1000, 100, 200, 20],
    "thread:000": [8, 80, 240, 60], "thread:001": [8, 140, 240, 60], "thread:002": [8, 200, 240, 60], "common": ["thread:001", "thread:002"], "hz": 60,
}


class PretendWindow(drive.Window):
    """Draws a new picture 40 ms after each click and one tile 10 ms after each letter."""

    def __init__(self, pid, raw=None, real_input=False):
        self.lines = type("L", (), {"events": [], "wait": self._wait, "close": lambda s: None})()
        self.state, self.folded, self.size, self.serial, self.asked = {}, 0, None, 0, []
        self.how = "post"
        now = time.perf_counter() * 1000
        self.lines.events += [{"e": "window", "t": now, "client": [0, 0, W, H], "hwnd": 1, "hz": 60}, {"e": "size", "t": now, "w": W, "h": H, "tile": 16}]
        self._draw(range(ACROSS * H // 16))

    def _wait(self, wanted, timeout=1, since=0):
        return next((e for e in self.lines.events[since:] if wanted(e)), None)

    def _draw(self, tiles):
        self.serial += 1
        self.lines.events.append({"e": "f", "t": time.perf_counter() * 1000, "c": [[t, self.serial] for t in tiles]})

    def do(self, op, **values):
        self.asked.append((op, values))
        if op == "close":
            raise drive.Failed("the window is gone")
        t = time.perf_counter() * 1000
        if op == "text":
            self.typed = values["text"]
        if op == "key" and values["vk"] == drive.VK["enter"]:
            threading.Thread(target=self.agent, args=[self.typed], daemon=True).start()
        if op in ("click", "wheel") or op == "text":
            one = op == "text" and len(values["text"]) == 1
            area = Screen([self.size_event()]).tiles(MAP["composer"] if one else None)
            threading.Timer(0.01 if one else 0.04, self._draw, [sorted(area)[:1] if one else sorted(area)]).start()
        return t

    api = None

    def agent(self, prompt):
        """What `claude` would do with the prompt; each piece of the answer is drawn 30 ms later."""
        messages = [{"role": "user", "content": prompt}]
        tools = [{"name": n} for n in ("Bash", "Read", "Write")]
        while True:
            body = json.dumps({"stream": True, "model": "m", "messages": messages, "tools": tools}).encode()
            request = urllib.request.Request(f"http://127.0.0.1:{self.api.port}/v1/messages", body, {"content-type": "application/json"})
            text = b""
            with urllib.request.urlopen(request) as answer:
                for line in answer:
                    text += line
                    if b"text_delta" in line:
                        threading.Timer(0.03, self._draw, [sorted(Screen([self.size_event()]).tiles(MAP["content"]))]).start()
            if b"tool_use" not in text:
                return
            messages += [{"role": "assistant", "content": "x"}, {"role": "user", "content": [{"type": "tool_result", "content": "ok"}]}]

    def size_event(self):
        return {"e": "size", "t": 0, "w": W, "h": H, "tile": 16}


@unittest.skipUnless(os.environ.get("OCHRE_BENCH_SCRATCH"), "set OCHRE_BENCH_SCRATCH to a folder outside the profile")
class Adapters(unittest.TestCase):
    def setUp(self):
        self.root = Path(os.environ["OCHRE_BENCH_SCRATCH"]) / f"apps-{uuid.uuid4().hex[:8]}"
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        (self.root / "program").mkdir(parents=True)
        self.exe = self.root / "program/quiet.exe"
        shutil.copy2(Path(os.environ["SystemRoot"], "System32/PING.EXE"), self.exe)
        self.info = seed.make(self.root / "seed", "tiny", 3)
        self.api = apps.Api(self.root / "raw/api.jsonl")
        self.addCleanup(self.api.close)
        self.addCleanup(setattr, apps.App, "quiet", apps.App.quiet)
        apps.App.quiet = True
        window = drive.Window
        drive.Window = PretendWindow
        self.addCleanup(setattr, drive, "Window", window)

    def app(self, kind):
        app = kind(self.exe, self.root, self.info, self.api, Path(r"C:\none\claude.exe"))
        app.home.mkdir(parents=True, exist_ok=True)
        (app.home / "kept.txt").write_text("as it was")
        app.keep()
        app.map_file.write_text(json.dumps(MAP))
        return app

    def test_a_session_goes_through_the_blocks(self):
        plan = measures.Plan("test", (), rest=1, settle=0.2, repeats=2, letters=5, scroll=0.5, stream=1)
        for kind in (apps.T3, apps.Ochre):
            app = self.app(kind)
            (app.home / "kept.txt").write_text("changed")
            got = {}
            session = app.start("test", "-n", "120", "127.0.0.1")
            try:
                self.assertEqual((app.home / "kept.txt").read_text(), "as it was")
                note = lambda m, v, why=None: got.setdefault(m, []).append(v if v is not None else why)
                measures.start(session, note, plan)
                measures.use(session, note, plan)
                later = measures.rest(session, note, plan)
            finally:
                trace = session.close()
            later(trace)
            opened = [got[f"open.{n}"][0] for n in ("thread_first", "long_again", "settings", "search", "diff", "file")]
            for ms in opened:
                self.assertIsInstance(ms, float, opened)
                self.assertGreaterEqual(ms, 39, "never before the picture was drawn")
            # A busy PC draws late now and then, so not every single one is held to it.
            self.assertLess(sorted(opened)[2], 150, opened)
            self.assertEqual(len(got["type.idle"]), 5)
            self.assertGreater(got["scroll.fps"][0], 5)
            self.assertGreater(got["memory.idle"][0], 0)
            self.assertEqual({"start.window", "start.list", "start.ready"} - set(got), set())
            self.assertEqual(trace.sorted[trace.procs[0]["pid"], trace.procs[0]["created"]].group, groups.APP)
            self.assertEqual(trace.end["left"], [])

    def test_agents(self):
        PretendWindow.api = self.api
        plan = measures.Plan("test", (), rest=1, settle=0.2, repeats=2, letters=3, scroll=0.5, stream=3)
        for n in (1, 2):
            app, got = self.app(apps.T3), {}
            session = app.start(f"agents{n}", "-n", "120", "127.0.0.1")
            since = self.api.position()
            try:
                note = lambda m, v, why=None: got.setdefault(m, []).append(v if v is not None else why)
                later = measures.agents(n)(session, note, plan)
            finally:
                trace = session.close()
            later(trace)
            self.assertGreaterEqual(got[f"agents{n}.shown"][0], 0)
            self.assertLess(got[f"agents{n}.shown"][0], 500)
            self.assertIsInstance(got[f"agents{n}.cpu"][0], float)
            log = self.api.lines(since)
            self.assertEqual(sum(e["e"] == "request" for e in log), {1: 1, 2: 6}[n], "one answer, or two rounds and a last one each")
            self.assertEqual(workload.same_work(log, log), [])

    def test_a_missing_control_is_a_failure_with_a_reason(self):
        app = self.app(apps.Ochre)
        app.map_file.write_text(json.dumps({k: v for k, v in MAP.items() if k != "diff"}))
        session = app.start("test", "-n", "60", "127.0.0.1")
        try:
            with self.assertRaisesRegex(drive.Failed, "control not found: diff"):
                session.open("diff")
        finally:
            session.close()

    def test_t3_gets_the_seed_and_its_settings(self):
        app = apps.T3(self.exe, self.root, self.info, self.api, Path(r"C:\none\claude.exe"))
        app.prepare(self.root / "seed", print)
        state = app.home / "userdata"
        self.assertTrue((state / "statev2.sqlite").stat().st_size > 100_000)
        self.assertIsNone(json.loads((state / "settings.json").read_text())["sidebarAutoSettleAfterDays"])

    @unittest.skipUnless(os.environ.get("OCHRE_BENCH_OCHRE"), "set OCHRE_BENCH_OCHRE to an ochre.exe to test the import")
    def test_ochre_imports_and_nothing_stays(self):
        exe = Path(os.environ["OCHRE_BENCH_OCHRE"]).with_name("ochre-app.exe")
        app = apps.Ochre(exe, self.root, self.info, self.api, Path(r"C:\none\claude.exe"))
        values = dict(app.prepare(self.root / "seed", print))
        self.assertGreater(values["import.memory"], 1)
        self.assertLess(values["import.time"], 60)
        end = json.loads((self.root / "raw/ochre-import.jsonl").read_text(encoding="utf-8").splitlines()[-1])
        self.assertEqual((end["e"], end["left"]), ("end", []))
        self.assertTrue((app.home / "ochre.sqlite").exists())


if __name__ == "__main__":
    unittest.main()
