"""Finds an app's controls once and then drives and watches its window from outside.

Both apps get the same input the same way: clicks and keys at positions found in a separate mapping
start. Everything here needs a real window, so nothing of it runs without `--windows`.
"""

import json
import re
import subprocess
import time
from pathlib import Path

from . import helper
from .cdp import Page
from .detector import QUIET_MS, Screen

VK = {"enter": 13, "escape": 27, "ctrl": 17, "back": 8}

# The same words in both apps, except where T3's page has no text to go by (see cdp.FIND). T3 puts the
# key that opens a panel behind its name.
CONTROLS = {
    "settings": r"^Settings$",
    "search": r"^Search( threads)?$",
    "panel": r"^Toggle right panel",
    "diff": r"^Diff( \w)?$",
    "files": r"^Files( \w)?$",
    "file": r"^README\.md$",
    "composer": r"^Message$",
}
CHANGED = "harbor-00"  # the made-up project with the 40 changed files
THREAD = re.compile(r"\b(\d{3})\b(?!.*\b\d{3}\b)")


class Failed(RuntimeError):
    """The app did not do it: a result, reported as such."""


class Window:
    def __init__(self, pid, raw=None, real_input=False):
        args = ["window", "--windows", "--pid", pid] + (["--real-input"] if real_input else [])
        self.lines = helper.Lines(args, raw)
        self.how = "real" if real_input else "post"
        self.number = 0
        self.state, self.folded, self.size = {}, 0, None

    def wait_shown(self, timeout=60):
        self.about = self.lines.wait(lambda e: e["e"] == "window", timeout)
        if not self.about:
            raise Failed("no window appeared")
        return self.about["t"]

    def do(self, op, **values):
        self.number += 1
        begin = len(self.lines.events)
        self.lines.send(json.dumps({"op": op, "id": self.number, "how": self.how, **values}))
        did = self.lines.wait(lambda e, n=self.number: e["e"] == "did" and e["id"] == n, 10, begin)
        if not did:
            raise Failed("the window is gone")
        if did["error"]:
            raise Failed(did["error"])
        return did["t"]

    def click(self, rect):
        x, y, w, h = rect
        return self.do("click", x=round(x + w / 2), y=round(y + h / 2))

    def _fold(self):
        """Takes what is on the screen now as the state before the next action."""
        for e in self.lines.events[self.folded :]:
            if e["e"] == "size":
                self.size, self.state = e, {}
            elif e["e"] == "f":
                self.state.update(map(tuple, e["c"]))
            self.folded += 1

    def screen(self):
        """The state before the action and every frame since."""
        begin = [{"e": "f", "t": 0, "c": list(self.state.items())}]
        return Screen([self.size, *begin, *self.lines.events[self.folded :]])

    def screen_from_start(self):
        return Screen(self.lines.events)

    def watch(self, action, rect=None, limit=10000):
        """Runs `action` and waits until `rect` rests. Gives the time of the action and the answer."""
        self._fold()
        t = action()
        while True:
            time.sleep(0.05)
            now = time.perf_counter() * 1000
            screen = self.screen()
            quiet = screen.first_change(now - QUIET_MS, rect, tolerance=3) is None
            if (quiet and now - t > 2 * QUIET_MS) or now - t > limit:
                return t, screen.settled(t, now, rect)

    def close(self):
        self.lines.close()


def pick(controls, name):
    """The control called `name`, or None. Of several, the first that is on the screen."""
    if name.startswith("thread:"):
        want = name.split(":")[1]
        return next((r for n, r in controls if (found := THREAD.search(n)) and found[1] == want), None)
    return next((r for n, r in controls if re.search(CONTROLS[name], n)), None)


def t3_controls(port):
    page = Page(port)

    def read(window):
        controls, inner = page.controls()
        # The page fills the window below a title bar, if Windows draws one.
        client = window.about["client"]
        top = max(0, client[3] - inner[1])
        return [(n, (r[0], r[1] + top, r[2], r[3])) for n, r in controls]

    return read


def uia_controls(window):
    script = Path(__file__).with_name("uia.ps1")
    out = subprocess.run(
        ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script), "-Window", str(window.about["hwnd"])],
        capture_output=True, text=True, encoding="utf-8", timeout=60, creationflags=helper.NO_WINDOW,
    )
    if out.returncode:
        raise Failed(f"UI Automation: {out.stderr.strip()[-300:]}")
    left, top, width, height = window.about["client"]
    controls = [(c["name"], (c["rect"][0] - left, c["rect"][1] - top, *c["rect"][2:])) for c in json.loads(out.stdout)["controls"]]
    return [(n, r) for n, r in controls if 0 <= r[0] < width and 0 <= r[1] < height]


def make_map(window, read, wait=time.sleep):
    """Walks through the app once and writes down where everything is. What is missing stays out, and the
    measures that need it are later reported as failed."""
    found = {}

    width, height = window.about["client"][2:]

    changed = []

    def look(*names):
        controls = read(window)
        # The list is on the left; other places show numbers too, such as the changed lines.
        # A row behind the bar at the bottom is listed too, but a click there does not reach it.
        bottom = found["settings"][1] if "settings" in found else height
        rows = [(f"thread:{m[1]}", n) for n, r in controls if r[0] < width / 4 and r[1] + r[3] <= bottom and (m := THREAD.search(n))]
        numbers = [t for t, _ in rows]
        changed.extend(t for t, n in rows if CHANGED in n and t != "thread:000")
        for n in [*names, *numbers]:
            if n not in found and (rect := pick(controls, n)):
                found[n] = [round(v) for v in rect]

    look("settings")
    look("search")
    rows = [r for n, r in found.items() if n.startswith("thread:")]
    if not rows:
        raise Failed("no thread is in the list")
    edge = max(r[0] + r[2] for r in rows)
    # An app may start on its page for a new thread, where the message box has another place. Each panel
    # is opened in a thread of its own, since a thread remembers what its panel showed.
    short = [n for n in sorted(found) if n.startswith("thread:") and n != "thread:000"] or ["thread:000"]
    found["diff_in"] = min(changed, default=short[0])
    found["file_in"] = next((n for n in short if n != found["diff_in"]), short[0])
    window.click(found[short[0]])
    wait(2)
    look("panel", "composer")
    found["sidebar"] = [0, 0, edge, height]
    bottom = found["composer"][1] if "composer" in found else height
    found["content"] = [edge + 1, 48, width - edge - 1, max(1, bottom - 48)]
    if "panel" in found:
        for name, thread in (("diff", found["diff_in"]), ("files", found["file_in"])):
            window.click(found[thread])
            wait(2)
            window.click(found["panel"])
            wait(1.5)
            look(name)
            if name == "files" and name in found:
                window.click(found["files"])
                wait(2)
                look("file")
            window.click(found["panel"])
            wait(1)
    return found
