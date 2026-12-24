import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from ochrebench import report
from ochrebench.runner import Results

FACTS = {"e": "head", "versions": {"t3": "1.2", "ochre": "0.1"}, "date": "2026-01-02", "pc": "Some CPU, Some GPU, 32 GB, Windows 11", "plan": "full", "size": "small", "hz": 60}


def made_up(**measures):
    """`{measure: (T3 values, Ochre values)}`, one value per start; None is a failure."""
    lines = [FACTS]
    for id_, sides in measures.items():
        id_ = id_.replace("__", ".")
        for app, values in zip(("t3", "ochre"), sides):
            for i, v in enumerate(values):
                key = ["b" + id_, i, 0 if app == "t3" else 1]
                line = {"e": "value", "measure": id_, "app": app, "value": v, "key": key, "first": False}
                lines += [{**line, "why": "it crashed"} if v is None else line, {"e": "done", "key": key, "app": app}]
    return lines


LINES = made_up(
    start__ready=([1000, 1020, 990, 1010, 1005, 995], [400, 410, 395, 405, 402, 398]),
    open__settings=([100, 104, 98, 101, 99, 103], [300, 310, 295, 305, 300, 302]),
    open__search=([100, 130, 80, 120, 90, 110], [105, 125, 85, 118, 95, 112]),
    open__thread_again=([20, 21, 20, 22, 20, 21], [30, 31, 30, 32, 30, 31]),
    open__diff=([200, 205, 210, 199], [None, None, None, None]),
    open__file=([None, None, None], [50, 51, 52]),
    scroll__fps=([60, 59, 60, 61], [30, 31, 30, 29]),
    memory__idle=([500, 505, 498, 502], [100, None, 102, 101]),
    agents4__agent_cpu=([50, 51, 50, 49], [90, 91, 90, 92]),
    size__program=([400], [80]),
    open__long_first=([400], [80]),
)


class Rows(unittest.TestCase):
    def setUp(self):
        self.table = report.rows(LINES)
        self.by_id = {r["id"]: r for r in self.table}

    def test_results(self):
        got = {i: self.by_id[i]["result"] for i in ("start.ready", "open.settings", "open.search", "open.diff", "open.file", "scroll.fps", "memory.idle", "leak.growth")}
        self.assertEqual(got, {
            "start.ready": report.WIN, "open.settings": report.LOSS, "open.search": report.TIE, "open.diff": report.FAILED,
            "open.file": report.OTHER_FAILED, "scroll.fps": report.LOSS, "memory.idle": report.WIN, "leak.growth": report.NOTHING,
        })

    def test_less_than_one_picture_is_a_tie(self):
        row = self.by_id["open.thread_again"]
        self.assertEqual(row["result"], report.TIE, "10 ms apart, with a picture every 16.7 ms")
        self.assertAlmostEqual(row["floor"], 16.7, delta=0.1)

    def test_one_start_is_no_comparison(self):
        self.assertEqual(self.by_id["open.long_first"]["result"], report.NOTHING)
        self.assertIn("no noise floor", self.by_id["open.long_first"]["note"])
        self.assertEqual(self.by_id["size.program"]["result"], report.WIN, "a size is counted, once is enough")

    def test_order_and_words(self):
        text = report.markdown(FACTS, self.table, report.findings(self.table, LINES))
        order = [text.index(t) for t in ("Open a diff of 40 files", "Open the settings", "Start until the whole window")]
        self.assertEqual(order, sorted(order), "failures and losses first")
        self.assertIn("| Open a diff of 40 files | 202 | failed (4 of 4) | ms | **Ochre failed** |", text)
        self.assertIn("| Open a file | failed (3 of 3) | 51.0 | ms | **T3 Code failed** |", text)
        self.assertIn("**Ochre worse** (+200 %)", text)
        self.assertIn("Ochre better (-60 %)", text)
        self.assertIn("(more is better) | 60.0 | 30.0 | pictures/s | **Ochre worse** (-50 %)", text)
        self.assertIn("tie (", text)
        self.assertIn("Not measured in this run: Start until the window", text)
        self.assertIn("Ochre failed 1 of 4 times (it crashed)", text)
        self.assertIn("the agents did not cost the same", text)
        for word in ("winner", "overall", "score", "faster than"):
            self.assertNotIn(word, text.lower())

    def test_unfinished_starts_do_not_count(self):
        lines = LINES + [{"e": "value", "measure": "start.ready", "app": "ochre", "value": 9e9, "key": ["bstart.ready", 99, 1], "first": False}]
        row = next(r for r in report.rows(lines) if r["id"] == "start.ready")
        self.assertEqual(row["ochre"]["high"], 410)

    def test_the_first_start_is_kept_apart(self):
        lines = made_up(start__ready=([100, 101, 102, 100, 101], [50, 51, 50, 51, 50]))
        for e in lines:
            if e["e"] == "value" and e["key"][1] == 0:
                e.update(first=True, value=5000)
        row = next(r for r in report.rows(lines) if r["id"] == "start.ready")
        self.assertEqual((row["t3"]["first"], row["t3"]["high"]), (5000, 102))

    def test_the_same_app_twice_is_a_tie(self):
        import random

        rng, wrong = random.Random(5), 0
        for _ in range(60):
            a, b = ([rng.gauss(200, 40) for _ in range(20)] for _ in range(2))
            row = next(r for r in report.rows(made_up(start__ready=(a, b))) if r["id"] == "start.ready")
            wrong += row["result"] != report.TIE
        self.assertLessEqual(wrong, 6, "noise read as a difference")

    def test_page(self):
        with tempfile.TemporaryDirectory() as folder:
            Results(folder).write(LINES)
            report.write(folder)
            page = Path(folder, "report.html").read_text(encoding="utf-8")
            json.loads(Path(folder, "summary.json").read_text())
        self.assertEqual(page.count("<figure>"), 5, "a chart for each measure that differs")
        self.assertEqual(page.count("<table>"), page.count("</table>"))
        self.assertNotIn("**", page)
        self.assertNotIn("<script", page)


if __name__ == "__main__":
    unittest.main()
