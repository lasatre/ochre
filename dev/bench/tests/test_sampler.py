"""The sampler on real processes that this test starts itself. Needs the built helper."""

import json
import sys
import tempfile
import time
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from ochrebench import PYTHON, groups, helper
from ochrebench.usage import Trace

ELSEWHERE = groups.ochre(r"C:\no\such\folder")


class RealProcesses(unittest.TestCase):
    def test_tree(self):
        with tempfile.TemporaryDirectory() as folder:
            facts, raw = Path(folder, "facts.json"), Path(folder, "raw.jsonl")
            command = [PYTHON, "-I", HERE / "tree.py", "root", facts]
            with helper.Sampler(map(str, command), raw, gpu=1000, quiet=True) as s:
                first = s.mark("begin")
                self.assertTrue(s.wait(lambda e: e["e"] == "exit" and e["pid"] == s.started["pid"], 40))
                time.sleep(10)
                last = s.mark("finish")
            facts, trace = json.loads(facts.read_text()), Trace.read(raw, ELSEWHERE)
        by_pid = {p["pid"]: p for p in trace.procs}
        self.assertLessEqual({facts["root"], facts["burner"], facts["shell"], facts["away"], *facts["git"]}, set(by_pid))
        self.assertEqual(by_pid[facts["away"]]["via"], "parent", "it left the job, so only the scan can find it")
        for pid in facts["git"]:
            self.assertEqual(by_pid[pid]["parent"], facts["root"])
            self.assertTrue(by_pid[pid]["path"].lower().endswith("git.exe"))
        orphans = [p for p in trace.procs if p["parent"] == facts["shell"] and "sleep" in p["cmd"]]
        self.assertEqual(len(orphans), 1)
        self.assertIsNotNone(orphans[0]["parent_created"], "its parent ended first and is still known")
        burner = next(e for (pid, _), e in trace.exits.items() if pid == facts["burner"])
        self.assertTrue(burner["exact"])
        self.assertAlmostEqual(burner["cpu_ms"], facts["burned_ms"], delta=60)
        end = trace.end
        self.assertEqual(end["left"], [])
        self.assertEqual(end["missed"], 0)
        self.assertLess(end["job_cpu_ms"] - end["known_cpu_ms"], 50)
        # Everything hangs together below one root.
        roots = [p for p in trace.procs if p["parent_created"] is None]
        self.assertEqual([p["pid"] for p in roots], [s.started["pid"]])
        total = sum(w["cpu_ms"] for w in trace.work(0, last).values())
        self.assertGreater(total, facts["burned_ms"])
        self.assertLess(first, last)
        cost = end["self_cpu_ms"] / end["ran_ms"] * 100
        print(f"\nsampler: {cost:.2f} % of one core, scan {end['scan_ms'][0]:.1f} ms (max {end['scan_ms'][1]:.1f}), {end['scans']} scans")
        self.assertLess(cost, 5)


if __name__ == "__main__":
    unittest.main()
