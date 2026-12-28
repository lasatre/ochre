"""What is measured, and the blocks it is measured in. A block is one start of an app, used in one way."""

import time
from dataclasses import dataclass

from . import workload
from .drive import Failed

MS, MB, FPS = "ms", "MB", "pictures/s"


@dataclass(frozen=True)
class Measure:
    id: str
    title: str
    unit: str
    higher_is_better: bool = False
    # Not a race between the apps: shown beside the results, in its own table.
    aside: bool = False


def _agents(n):
    many = f"{n} agent{'s' if n > 1 else ''} writing"
    return [
        Measure(f"agents{n}.cpu", f"{many}: CPU of the app", "ms per s"),
        Measure(f"agents{n}.memory", f"{many}: memory of the app", MB),
        Measure(f"agents{n}.pieces", f"{many}: pieces of text the agents got", "pieces", aside=True),
        Measure(f"agents{n}.tools_cpu", f"{many}: CPU of programs the app started", "ms per s", aside=True),
        Measure(f"agents{n}.agent_cpu", f"{many}: CPU of the agents and what they started", "ms per s", aside=True),
        Measure(f"agents{n}.whole_cpu", f"{many}: CPU of everything together", "ms per s", aside=True),
    ]


ALL = [
    Measure("start.window", "Start until the window shows a picture", MS),
    Measure("start.list", "Start until the thread list stands still", MS),
    Measure("start.ready", "Start until the whole window stands still", MS),
    Measure("open.thread_first", "Open a short thread, first visit: whole window", MS),
    Measure("open.thread_first_text", "Open a short thread, first visit: conversation", MS),
    Measure("open.thread_again", "Open a short thread, second visit: whole window", MS),
    Measure("open.thread_again_text", "Open a short thread, second visit: conversation", MS),
    Measure("open.long_first", "Open the long thread, first visit: whole window", MS),
    Measure("open.long_first_text", "Open the long thread, first visit: conversation", MS),
    Measure("open.long_again", "Open the long thread, second visit: whole window", MS),
    Measure("open.long_again_text", "Open the long thread, second visit: conversation", MS),
    Measure("open.settings", "Open the settings", MS),
    Measure("open.search", "Search the threads", MS),
    Measure("open.diff", "Open a diff of 40 files", MS),
    Measure("open.file", "Open a file", MS),
    Measure("scroll.fps", "Scrolling the long thread", FPS, higher_is_better=True),
    Measure("scroll.gap", "Scrolling the long thread: longest wait for a picture", MS),
    Measure("type.idle", "Typing: key until the letter shows", MS),
    Measure("type.streaming", "Typing while the long thread is written to", MS),
    Measure("memory.idle", "Memory of the app at rest", MB),
    Measure("memory.idle_gpu", "GPU memory of the app at rest", MB),
    Measure("memory.used", "Memory of the app after opening every thread in view", MB),
    Measure("memory.tools", "Memory of programs the app keeps running, at rest", MB, aside=True),
    Measure("rest.cpu", "At rest, window in front: CPU", "ms per s"),
    Measure("rest.wakeups", "At rest, window in front: wake-ups", "per s"),
    Measure("rest.tools_cpu", "At rest, window in front: CPU of programs the app started", "ms per s"),
    Measure("hidden.cpu", "At rest, minimized: CPU", "ms per s"),
    Measure("hidden.wakeups", "At rest, minimized: wake-ups", "per s"),
    Measure("hidden.tools_cpu", "At rest, minimized: CPU of programs the app started", "ms per s"),
    *_agents(1), *_agents(4), *_agents(8),
    Measure("leak.growth", "Memory growth while used without pause", "MB per hour"),
    Measure("size.program", "Size of the installed program", MB),
    Measure("size.data", "Size of the app's data after the first start", MB),
    Measure("import.time", "Import of the T3 database into Ochre", "s", aside=True),
    Measure("import.memory", "Import: highest memory", MB, aside=True),
]
BY_ID = {m.id: m for m in ALL}


@dataclass(frozen=True)
class Block:
    """`run(session, note, plan)` calls `note(measure, value)`; `seconds` is a guess for the estimate."""

    name: str
    run: object
    rounds: int
    seconds: float
    gives: tuple


@dataclass(frozen=True)
class Plan:
    name: str
    blocks: tuple
    rest: float  # seconds of doing nothing that are measured
    settle: float  # seconds after a start before anything at rest is measured
    repeats: int
    letters: int
    scroll: float
    stream: float
    leak: float = 0

    def seconds(self):
        return sum(b.rounds * 4 * (b.seconds + 6) for b in self.blocks)


def attempt(note, measure, action):
    """A thing the app could not do is a result of its own and does not end the block."""
    try:
        note(measure, action())
    except Failed as e:
        note(measure, None, str(e))


def start(s, note, plan):
    for name, value in s.started.items():
        note(f"start.{name}", value)
    if missing := {"window", "list", "ready"} - set(s.started):
        for name in sorted(missing):
            note(f"start.{name}", None, "the window never came to rest")


def visit(s, note, measure, name):
    attempt(note, measure, lambda: s.open(name))
    # The conversation alone: details beside it can come later and matter less.
    attempt(note, f"{measure}_text", s.conversation)


def scroll(s, note, plan):
    s.settle(min(plan.settle, 5))
    try:
        seen = s.scroll(plan.scroll)
        note("scroll.fps", seen["fps"])
        note("scroll.gap", seen["longest_gap_ms"])
    except Failed as e:
        note("scroll.fps", None, str(e))
        note("scroll.gap", None, str(e))


def use(s, note, plan):
    s.settle(min(plan.settle, 5))
    for name in s.threads[: plan.repeats]:
        visit(s, note, "open.thread_first", name)
    for name in s.threads[: plan.repeats]:
        visit(s, note, "open.thread_again", name)
    # The app starts on some thread, which may be the long one, so it is left before it is timed.
    visit(s, note, "open.long_first", "long")
    _quietly(lambda: s.open(s.threads[0]))
    visit(s, note, "open.long_again", "long")
    try:
        for ms in s.type(plan.letters):
            note("type.idle", ms)
    except Failed as e:
        note("type.idle", None, str(e))
    # The settings come last: if the way back from them fails, nothing after it is spoiled.
    # Each panel in a thread of its own, as when the controls were found.
    for name in ("search", "diff", "file", "settings"):
        if f"{name}_in" in s.map:
            _quietly(lambda n=name: s.open(s.map[f"{n}_in"]))
        attempt(note, f"open.{name}", lambda n=name: s.open(n))
        _quietly(lambda n=name: s.leave(n))


def _quietly(action):
    try:
        action()
    except Failed:
        pass


def rest(s, note, plan):
    s.settle(plan.settle)
    with s.span() as front:
        time.sleep(plan.rest)
    s.minimize()
    time.sleep(min(plan.settle, 10))
    with s.span() as hidden:
        time.sleep(plan.rest)
    s.restore()
    for name in ["long", *s.threads]:
        _quietly(lambda n=name: s.open(n))
    s.settle(min(plan.settle, 5))
    with s.span() as used:
        time.sleep(min(plan.rest, 5))

    def later(trace):
        for name, span in (("rest", front), ("hidden", hidden)):
            work = trace.work(*span)
            note(f"{name}.cpu", work["app"]["cpu_ms"] / _s(span))
            note(f"{name}.wakeups", work["app"]["switches"] / _s(span))
            note(f"{name}.tools_cpu", work["helper"]["cpu_ms"] / _s(span))
        memory = trace.memory(*front)
        note("memory.idle", mb(memory["app"]["private"]))
        # No number from Windows is a gap in the measuring, not a failure of the app.
        if memory["app"]["gpu"] is not None:
            note("memory.idle_gpu", mb(memory["app"]["gpu"]))
        note("memory.tools", mb(memory["helper"]["private"]))
        note("memory.used", mb(trace.memory(*used)["app"]["private"]))

    return later


def agents(n):
    def run(s, note, plan):
        s.settle(min(plan.settle, 5))
        load = workload.stream(n, plan.stream) if n == 1 else workload.work(n, 2, plan.stream / 3)
        with s.span() as span:
            running = s.agents(load)
            if n == 1:
                try:
                    for ms in s.type(plan.letters):
                        note("type.streaming", ms)
                except Failed as e:
                    note("type.streaming", None, str(e))
            running.wait()
        note(f"agents{n}.pieces", running.pieces())

        def later(trace):
            work = trace.work(*span)
            note(f"agents{n}.cpu", work["app"]["cpu_ms"] / _s(span))
            note(f"agents{n}.memory", mb(trace.memory(*span)["app"]["private"]))
            note(f"agents{n}.tools_cpu", work["helper"]["cpu_ms"] / _s(span))
            note(f"agents{n}.agent_cpu", (work["agent"]["cpu_ms"] + work["agent_child"]["cpu_ms"]) / _s(span))
            note(f"agents{n}.whole_cpu", sum(g["cpu_ms"] for g in work.values()) / _s(span))

        return later

    return run


def leak(s, note, plan):
    s.settle(plan.settle)
    end = time.perf_counter() + plan.leak
    with s.span() as span:
        while time.perf_counter() < end:
            for name in ["long", *s.threads]:
                s.open(name)

    def later(trace):
        # The first quarter fills caches; the growth after it is what would go on.
        begin, end = span
        quarter = (end - begin) / 4
        early = trace.memory(begin + quarter, begin + 2 * quarter)["app"]["private"]
        late = trace.memory(end - quarter, end)["app"]["private"]
        note("leak.growth", mb(late - early) / (1.5 * quarter / 3.6e6))

    return later


def _s(span):
    return (span[1] - span[0]) / 1000


def mb(n):
    return None if n is None else n / 1e6


def _ids(*starts):
    return tuple(m.id for m in ALL if m.id.startswith(starts))


START = ("start.",)
USE = ("open.", "type.idle")
REST = ("rest.", "hidden.", "memory.")


def plan(name):
    if name == "quick":
        return Plan("quick", (
            Block("start", start, 2, 6, _ids(*START)),
            Block("use", use, 1, 32, _ids(*USE)),
            Block("scroll", scroll, 1, 12, _ids("scroll.")),
            Block("rest", rest, 1, 36, _ids(*REST)),
            Block("agents1", agents(1), 1, 20, _ids("agents1.", "type.streaming")),
        ), rest=6, settle=5, repeats=3, letters=8, scroll=3, stream=8)
    if name == "full":
        return Plan("full", (
            Block("start", start, 10, 8, _ids(*START)),
            Block("use", use, 5, 95, _ids(*USE)),
            Block("scroll", scroll, 5, 20, _ids("scroll.")),
            Block("rest", rest, 2, 800, _ids(*REST)),
            Block("agents1", agents(1), 5, 80, _ids("agents1.", "type.streaming")),
            Block("agents4", agents(4), 5, 80, _ids("agents4.")),
            Block("agents8", agents(8), 5, 85, _ids("agents8.")),
        ), rest=300, settle=120, repeats=10, letters=40, scroll=10, stream=60)
    if name == "leak":
        # An hour per start; on its own because nobody waits for it by accident.
        return Plan("leak", (Block("leak", leak, 1, 3640, _ids("leak.")),),
                    rest=0, settle=30, repeats=10, letters=0, scroll=0, stream=0, leak=3600)
    if name == "dry":
        return Plan("dry", (
            Block("start", start, 2, 1, _ids(*START)),
            Block("use", use, 1, 2, _ids(*USE)),
            Block("scroll", scroll, 1, 1, _ids("scroll.")),
            Block("rest", rest, 1, 5, _ids(*REST)),
            Block("agents1", agents(1), 1, 3, _ids("agents1.", "type.streaming")),
        ), rest=1.5, settle=0.3, repeats=2, letters=3, scroll=0.2, stream=1)
    raise SystemExit(f"no plan called {name}")
