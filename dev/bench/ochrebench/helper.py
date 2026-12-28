"""Talks to the Rust helper. Its lines go to a raw file as they arrive and to whoever waits for one."""

import ctypes
import json
import os
import subprocess
import threading
import time
from pathlib import Path

NO_WINDOW = 0x08000000
HERE = Path(__file__).resolve().parent.parent


def program():
    places = [os.environ.get("OCHRE_BENCH_HELPER"), HERE / "helper/target/release/ochre-bench-helper.exe"]
    for place in places:
        if place and Path(place).is_file():
            return str(place)
    raise SystemExit("The helper is not built: cargo build --release in dev/bench/helper, or set OCHRE_BENCH_HELPER.")


def wait_calm(limit=60, rest=2.0, busy=0.05):
    """Waits until the whole PC does next to nothing: copying the data back sets the virus scanner to work."""
    def times():
        idle, kernel, user = (ctypes.c_ulonglong() for _ in range(3))
        ctypes.windll.kernel32.GetSystemTimes(ctypes.byref(idle), ctypes.byref(kernel), ctypes.byref(user))
        return idle.value, kernel.value + user.value  # the kernel's time holds the idle time

    end = time.perf_counter() + limit
    while time.perf_counter() < end:
        idle, whole = times()
        time.sleep(rest)
        idle2, whole2 = times()
        if whole2 > whole and 1 - (idle2 - idle) / (whole2 - whole) < busy:
            return True
    return False


class Lines:
    """A helper process whose output lines can be waited for."""

    def __init__(self, args, raw=None, env=None, cwd=None, quiet=False):
        self.events, self.closed = [], False
        self.changed = threading.Condition()
        self.raw = open(raw, "a", encoding="utf-8") if raw else None
        self.proc = subprocess.Popen(
            [program(), *map(str, args)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL if quiet else None, env=env, cwd=cwd, creationflags=NO_WINDOW,
        )
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        for line in self.proc.stdout:
            event = json.loads(line)
            if self.raw:
                self.raw.write(line.decode("utf-8").rstrip("\r\n") + "\n")
            with self.changed:
                self.events.append(event)
                self.changed.notify_all()
        with self.changed:
            self.closed = True
            self.changed.notify_all()

    def send(self, line):
        try:
            self.proc.stdin.write((line + "\n").encode("utf-8"))
            self.proc.stdin.flush()
        except OSError as e:
            raise RuntimeError("the helper has ended") from e

    def wait(self, wanted, timeout=30, since=0):
        """The first event from index `since` on for which `wanted` is true, or None."""
        deadline, i = time.perf_counter() + timeout, since
        with self.changed:
            while True:
                while i < len(self.events):
                    if wanted(self.events[i]):
                        return self.events[i]
                    i += 1
                left = deadline - time.perf_counter()
                if left <= 0 or self.closed:
                    return None
                self.changed.wait(left)

    def close(self, timeout=20):
        try:
            self.proc.stdin.close()
        except OSError:
            pass
        try:
            self.proc.wait(timeout)
        except subprocess.TimeoutExpired:
            # Our own child, and the measured program's job ends with it.
            self.proc.kill()
            self.proc.wait()
        self.reader.join(5)
        self.proc.stdout.close()
        if self.raw:
            self.raw.close()


class Sampler(Lines):
    """Runs a program under the sampler. Leaving the `with` block ends the program and its children."""

    def __init__(self, command, raw=None, env=None, cwd=None, interval=1000, every=1, gpu=None, claim=(), ignore=(), quiet=False):
        args = ["sample", "--interval", interval, "--every", every, "--ignore", os.getpid()]
        for pid in ignore:
            args += ["--ignore", pid]
        for folder in claim:
            args += ["--claim", folder]
        if gpu:
            args += ["--gpu", gpu]
        super().__init__([*args, "--", *command], raw, env, cwd, quiet)

    def __enter__(self):
        self.started = self.wait(lambda e: e["e"] == "start", 20)
        if not self.started:
            self.close()
            raise RuntimeError("the program did not start")
        return self

    def __exit__(self, *_):
        try:
            self.send("stop")
        except RuntimeError:
            pass
        self.wait(lambda e: e["e"] == "end", 15)
        self.close()

    def mark(self, text):
        begin = len(self.events)
        self.send(f"mark {text}")
        mark = self.wait(lambda e: e["e"] == "mark" and e["text"] == text, 10, begin)
        # The sample taken for the mark: a span between two marks needs it.
        self.wait(lambda e: e["e"] == "s" and mark and e["t"] >= mark["t"], 10, begin)
        return mark["t"] if mark else None

    def running(self):
        root = (self.started["pid"], None)
        return not any(e["e"] == "exit" and e["pid"] == root[0] for e in list(self.events))
