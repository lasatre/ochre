"""Two programs that stand in for the apps, to try the runner and the report without a window.

Run as a program it answers `open`, `type` and the like after a set time and holds a set amount of
memory. The other half of the file drives it the way `apps.py` drives the real ones.
"""

import json
import os
import subprocess
import sys
import threading
import time
from contextlib import contextmanager
from pathlib import Path

from . import PYTHON, groups, helper
from .drive import Failed
from .usage import Trace


def serve(options):
    import socket

    slow, fails = options["slow"], options["fails"]
    ballast = bytearray(os.urandom(1024) * int(options["memory"] * 1024))
    listener = socket.create_server(("127.0.0.1", 0))
    time.sleep(0.3 * slow)
    Path(options["port_file"]).write_text(str(listener.getsockname()[1]))
    connection, _ = listener.accept()
    lock = threading.Lock()

    def beat():
        # Some work at rest, to give the rest measures something to find.
        while True:
            end = time.process_time() + 0.004 * slow
            while time.process_time() < end:
                pass
            time.sleep(0.05)

    threading.Thread(target=beat, daemon=True).start()
    if options.get("tool"):
        subprocess.run(["git", "--version"], stdout=subprocess.DEVNULL, creationflags=helper.NO_WINDOW)
    for line in connection.makefile("r"):
        name = json.loads(line)
        with lock:
            time.sleep({"long": 0.06, "letter": 0.008}.get(name, 0.02) * slow)
            connection.sendall((json.dumps("cannot" if name in fails else "ok") + "\n").encode())
    del ballast


class StandIn:
    busy_limit = float("inf")  # a build may run beside the test

    def __init__(self, name, title, scratch, slow=1.0, memory=20, fails=(), tool=False):
        self.name, self.title, self.version = name, title, "made up"
        self.options = {"slow": slow, "memory": memory, "fails": list(fails), "tool": tool}
        self.scratch = Path(scratch)

    def start(self, label):
        if "start" in self.options["fails"]:
            raise Failed("it ended at once")
        return StandInSession(self, label)


class StandInSession:
    threads = ["thread:001", "thread:002"]

    map = {}

    def __init__(self, app, label):
        import socket

        self.app = app
        port_file = app.scratch / f"{app.name}-{label}.port"
        port_file.unlink(missing_ok=True)
        code = f"import sys; sys.path.insert(0, {str(Path(__file__).parent.parent)!r}); from ochrebench import standin; standin.serve({ {**app.options, 'port_file': str(port_file)}!r})"
        self.sampler = helper.Sampler([PYTHON, "-I", "-c", code], interval=250, quiet=True).__enter__()
        begin = self.sampler.started["t"]
        while not port_file.exists() or not port_file.read_text():
            if not self.sampler.running() or time.perf_counter() * 1000 - begin > 20000:
                self.close()
                raise Failed("it ended at once")
            time.sleep(0.002)
        self.socket = socket.create_connection(("127.0.0.1", int(port_file.read_text())))
        self.stream = self.socket.makefile("r")
        port_file.unlink()
        shown = time.perf_counter() * 1000 - begin
        self.started = {"window": shown, "list": shown + self.ask("list"), "ready": shown + self.ask("ready") * 2}

    def ask(self, name):
        begin = time.perf_counter()
        self.socket.sendall((json.dumps(name) + "\n").encode())
        if json.loads(self.stream.readline()) != "ok":
            raise Failed(f"it could not open: {name}")
        return (time.perf_counter() - begin) * 1000

    def open(self, name):
        self.text = self.ask(name)
        return self.text

    def conversation(self):
        return self.text

    def leave(self, name):
        pass

    def scroll(self, seconds):
        begin, waits = time.perf_counter(), []
        while time.perf_counter() - begin < seconds:
            waits.append(self.ask("picture"))
        return {"fps": len(waits) / seconds, "longest_gap_ms": max(waits)}

    def type(self, letters):
        return [self.ask("letter") for _ in range(letters)]

    def agents(self, load):
        self.ask("agents")

        class Running:
            def pieces(self):
                return 0

            def wait(self):
                time.sleep(load.seconds)

        return Running()

    def settle(self, seconds):
        time.sleep(seconds)

    def minimize(self):
        pass

    restore = minimize

    @contextmanager
    def span(self):
        times = [self.sampler.mark("begin")]
        yield times
        times.append(self.sampler.mark("end"))

    def outside(self, trace):
        return trace.outside(*self.whole)

    def close(self):
        if hasattr(self, "socket"):
            self.stream.close()
            self.socket.close()
        self.sampler.__exit__()
        # Its program is Python itself, so the "app's folder" is Python's.
        trace = Trace(self.sampler.events, groups.App(self.app.name, str(Path(PYTHON).parent)))
        self.whole = (trace.start, trace.end["t"])
        return trace
