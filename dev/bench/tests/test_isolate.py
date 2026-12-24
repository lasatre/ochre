import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from ochrebench import isolate


class Isolation(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(dir=os.environ.get("OCHRE_BENCH_SCRATCH"))
        self.addCleanup(folder.cleanup)
        self.run_dir = Path(folder.name).resolve()
        # The usual temp folder lies in AppData, which a run may not use.
        home = isolate.real_profile
        isolate.real_profile = lambda: Path(r"C:\Users\somebody")
        self.addCleanup(setattr, isolate, "real_profile", home)

    def both(self):
        return isolate.t3_env(self.run_dir, 5000), isolate.ochre_env(self.run_dir, 5000)

    def test_everything_points_into_the_run(self):
        for env in self.both():
            isolate.assert_isolated(env, self.run_dir)

    def test_nothing_of_the_caller_leaks(self):
        leak = {"CLAUDE_CODE_OAUTH_TOKEN": "x", "ANTHROPIC_AUTH_TOKEN": "x", "T3CODE_PORT": "1", "OCHRE_UI_LINK": "local", "GH_TOKEN": "x", "MCP_X": "1"}
        os.environ.update(leak)
        self.addCleanup(lambda: [os.environ.pop(k) for k in leak])
        for env in self.both():
            self.assertFalse(set(leak) & set(env))

    def test_a_wrong_environment_is_refused(self):
        for name, value in (("APPDATA", r"C:\elsewhere"), ("ANTHROPIC_BASE_URL", "https://example.com"), ("PATH", r"C:\Windows")):
            env = {**self.both()[0], name: value}
            with self.assertRaises(isolate.NotIsolated, msg=name):
                isolate.assert_isolated(env, self.run_dir)

    def test_places_with_real_data_are_refused(self):
        for place in (r"C:\Users\somebody\.t3\x", r"C:\Users\somebody\AppData\Local\bench", r"C:\Users\somebody", "C:\\", r"C:\x"):
            with self.assertRaises(isolate.NotIsolated, msg=place):
                isolate.check_scratch(place)

    def test_python_is_blocked(self):
        env = self.both()[0]
        for name in ("python", "python3", "py"):
            # cmd looks the name up in the PATH it was given, as an app's shell would. The profile here is
            # the real one: were the stand-in missing, nothing could be installed.
            safe = {**os.environ, "PATH": env["PATH"]}
            done = subprocess.run([env["ComSpec"], "/d", "/c", name, "--version"], env=safe, capture_output=True, text=True, creationflags=0x08000000)
            self.assertEqual(done.returncode, 97, name)
            self.assertIn("blocked", done.stderr)

    def test_read_only_files_are_removed_and_nothing_outside(self):
        home = self.run_dir / "t3home/objects"
        home.mkdir(parents=True)
        (home / "0a").write_text("x")
        os.chmod(home / "0a", 0o444)
        isolate.remove(self.run_dir / "t3home", self.run_dir)
        self.assertFalse((self.run_dir / "t3home").exists())
        for place in (self.run_dir.parent, self.run_dir, self.run_dir / ".."):
            with self.assertRaises(isolate.NotIsolated):
                isolate.remove(place, self.run_dir)

    def test_t3_is_not_a_first_launch(self):
        state = isolate.prepare_t3(self.run_dir)
        self.assertTrue((state / "cli-command-first-launch").exists())
        self.assertTrue((state / "desktop-settings.json").exists())


if __name__ == "__main__":
    unittest.main()
