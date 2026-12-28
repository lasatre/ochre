"""The runner against two stand-in programs: order, resume, busy PC, and the report's ranking."""

import json
import os
import sys
import tempfile
import unittest
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from ochrebench import measures, report, runner, standin
from ochrebench.drive import Failed


class Recorder:
    """An app that does nothing but remember its starts."""

    busy_limit = 5

    def __init__(self, name, log, loads=(), stop_at=None, broken=False):
        self.name = self.title = name
        self.log, self.loads, self.stop_at, self.broken = log, list(loads), stop_at, broken

    def start(self, label):
        self.log.append(self.name)
        if len(self.log) == self.stop_at:
            raise KeyboardInterrupt
        if self.broken:
            raise Failed("no window")
        return self

    whole = (0, 1)

    def close(self):
        return self

    def outside(self, trace):
        return self.loads.pop(0) if self.loads else 0

    def problems(self, *_):
        return []


def small_plan(rounds=2):
    def one(s, note, plan):
        note("start.ready", 1.0)

    return measures.Plan("test", (measures.Block("start", one, rounds, 0, ("start.ready",)),), 0, 0, 1, 1, 0, 0)


class Runner(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def go(self, a, b, **more):
        results = runner.Results(self.folder)
        runner.run([a, b], small_plan(), results, say=lambda _: None, pause=0, **more)
        return results.read()

    def test_order(self):
        log = []
        self.go(Recorder("A", log), Recorder("B", log))
        self.assertEqual("".join(log), "ABBAABBA")

    def test_an_aborted_run_goes_on(self):
        log = []
        with self.assertRaises(KeyboardInterrupt):
            self.go(Recorder("A", log, stop_at=4), Recorder("B", log))
        with open(self.folder / "results.jsonl", "a") as f:
            f.write('{"e": "value", "cut off')
        again = []
        lines = self.go(Recorder("A", again), Recorder("B", again))
        self.assertEqual("".join(again), "AABBA", "the start that was cut off, then the rest")
        self.assertEqual(len([e for e in lines if e["e"] == "done"]), 8)
        self.assertEqual(len(report.starts(lines)), 8)

    def test_a_busy_pc_repeats_the_start_and_then_stops(self):
        log = []
        lines = self.go(Recorder("A", log, loads=[50, 0]), Recorder("B", log))
        self.assertEqual("".join(log), "AABBAABBA")
        self.assertEqual(Counter(e["e"] for e in lines)["discarded"], 1)
        self.folder = self.folder / "two"
        with self.assertRaises(SystemExit):
            self.go(Recorder("A", [], loads=[50] * runner.TRIES), Recorder("B", []))

    def test_an_app_that_does_not_start_is_a_result(self):
        lines = self.go(Recorder("A", []), Recorder("B", [], broken=True))
        bad = [e for e in lines if e["e"] == "value" and e["app"] == "B"]
        self.assertTrue(bad and all(e["value"] is None and "no window" in e["why"] for e in bad))

    def test_a_folder_keeps_to_one_run(self):
        runner.Results(self.folder).head(plan="quick")
        runner.Results(self.folder).head(plan="quick")
        with self.assertRaises(SystemExit):
            runner.Results(self.folder).head(plan="full")

    def test_estimates(self):
        self.assertLess(measures.plan("quick").seconds(), 600)
        given = {m for p in ("full", "leak") for b in measures.plan(p).blocks for m in b.gives}
        self.assertEqual({m.id for m in measures.ALL} - given, {"size.program", "size.data", "import.time", "import.memory"})


class DryRun(unittest.TestCase):
    """Everything but the window: real processes, the sampler, the runner and the report."""

    def test_the_slow_and_failing_one_is_reported_as_such(self):
        keep = os.environ.get("OCHRE_BENCH_KEEP")
        folder = Path(keep) if keep else Path(tempfile.mkdtemp())
        folder.mkdir(parents=True, exist_ok=True)
        quick = standin.StandIn("t3", "the quick one", folder, slow=1, memory=20, tool=True)
        slow = standin.StandIn("ochre", "the slow one", folder, slow=4, memory=90, fails=["diff"])
        results = runner.Results(folder)
        results.head(versions={"t3": "stand-in", "ochre": "stand-in"}, date="2026-01-02", pc="a test", plan="dry", size="none", hz=60)
        runner.run([quick, slow], measures.plan("dry"), results, say=lambda _: None)
        by_id = {r["id"]: r for r in report.write(folder)}
        self.assertEqual(by_id["open.diff"]["result"], report.FAILED)
        self.assertIsNotNone(by_id["open.diff"]["t3"]["median"])
        for id_ in ("open.long_first", "open.thread_first", "start.ready", "memory.idle", "rest.cpu"):
            self.assertEqual(by_id[id_]["result"], report.LOSS, (id_, by_id[id_]))
        self.assertNotIn(report.WIN, {r["result"] for r in by_id.values() if not r["aside"]})
        self.assertAlmostEqual(by_id["memory.idle"]["ochre"]["median"] - by_id["memory.idle"]["t3"]["median"], 70, delta=20)
        text = (folder / "report.md").read_text(encoding="utf-8")
        self.assertLess(text.index("Open a diff of 40 files"), text.index("Open the long thread"))
        kinds = Counter(json.loads(x)["e"] for x in (folder / "results.jsonl").read_text().splitlines())
        self.assertEqual(kinds["done"], 6 * 4)


if __name__ == "__main__":
    unittest.main()
