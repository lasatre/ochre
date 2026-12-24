import json
import os
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from ochrebench import helper, isolate, seed


class Seed(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        cls.addClassCleanup(folder.cleanup)
        cls.root = Path(folder.name)
        cls.now = datetime.now(timezone.utc)
        cls.a, cls.b, cls.c = (seed.make(cls.root / n, "tiny", k, cls.now) for n, k in (("a", 7), ("b", 7), ("c", 8)))

    def test_the_number_decides_the_content(self):
        self.assertEqual(self.a["content_sha256"], self.b["content_sha256"])
        self.assertNotEqual(self.a["content_sha256"], self.c["content_sha256"])
        head = lambda n: [subprocess.run(["git", "-C", r, "rev-parse", "HEAD"], capture_output=True, text=True).stdout for r in sorted((self.root / n / "repos").iterdir())]
        self.assertEqual(head("a"), head("b"))
        self.assertTrue(all(len(h) == 41 for h in head("a")))

    def test_database(self):
        db = sqlite3.connect(self.root / "a/t3home/userdata/statev2.sqlite")
        self.addCleanup(db.close)
        self.assertEqual(db.execute("pragma integrity_check").fetchone()[0], "ok")
        self.assertEqual(db.execute("pragma foreign_key_check").fetchall(), [])

    def test_changes_wait_in_the_first_project(self):
        root = sorted((self.root / "a/repos").iterdir())[0]
        out = subprocess.run(["git", "-C", root, "status", "--porcelain"], capture_output=True, text=True).stdout
        self.assertEqual(len(out.splitlines()), 40)

    @unittest.skipUnless(os.environ.get("OCHRE_BENCH_OCHRE"), "set OCHRE_BENCH_OCHRE to an ochre.exe to test the import")
    def test_ochre_imports_all_of_it(self):
        run = Path(os.environ["OCHRE_BENCH_SCRATCH"]) / f"import-{os.getpid()}"
        env = isolate.ochre_env(run, 9)
        isolate.assert_isolated(env, run)
        out = run / "import.json"
        # Through the sampler, whose job also ends the host that an import leaves running.
        line = f'"{os.environ["OCHRE_BENCH_OCHRE"]}" import-t3 --path "{self.root / "a/t3home/userdata/statev2.sqlite"}" > "{out}"'
        (run / "import.cmd").write_text(line, encoding="utf-8")
        with helper.Sampler([env["ComSpec"], "/d", "/c", str(run / "import.cmd")], env=env, quiet=True) as s:
            ended = s.wait(lambda e: e["e"] == "exit" and e["pid"] == s.started["pid"], 60)
        self.assertEqual(ended["code"], 0)
        got = json.loads(out.read_text(encoding="utf-8"))
        self.assertEqual(got["skipped_in_source"], 0)
        self.assertEqual((got["projects"], got["threads"], got["items"]), (2, 6, 120))


if __name__ == "__main__":
    unittest.main()
