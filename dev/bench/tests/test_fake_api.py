"""The fake API, its timing, and the real `claude` program against it, kept out of the real profile."""

import asyncio
import io
import json
import os
import re
import shutil
import subprocess
import sys
import threading
import unittest
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from ochrebench import fake_api, helper, isolate, workload

NO_WINDOW = 0x08000000


def ask(prompt, tools=("Bash", "Read", "Write"), after=0, system="Primary working directory: C:\\work"):
    messages = [{"role": "user", "content": [{"type": "text", "text": prompt}]}]
    for i in range(after):
        messages += [{"role": "assistant", "content": "x"}, {"role": "user", "content": [{"type": "tool_result", "tool_use_id": str(i), "content": "ok"}]}]
    return {"model": "m", "stream": True, "messages": messages, "tools": [{"name": n} for n in tools], "system": system}


class Script(unittest.TestCase):
    def test_rounds_of_work_end_with_a_plain_answer(self):
        prompt = workload.work(1, 3).prompt
        tools = [fake_api.answer(ask(prompt, after=i))[2] for i in range(4)]
        self.assertEqual([t and t[0] for t in tools], ["Bash", "Read", "Bash", None])
        self.assertEqual(tools[1][1]["file_path"], "C:\\work\\README.md")

    def test_only_the_newest_script_counts(self):
        body = ask("[[bench stream=5 gap=1]]")
        body["messages"] += [{"role": "assistant", "content": "x"}, {"role": "user", "content": "[[bench stream=9 gap=2]]"}]
        self.assertEqual((len(fake_api.answer(body)[0]), fake_api.answer(body)[1]), (9, 2))

    def test_a_title_job_is_not_slowed(self):
        self.assertEqual(fake_api.answer(ask("Name this: [[bench stream=500 gap=20]]", tools=()))[1:], (0, None))

    def test_text_is_the_same_each_time_and_closes_its_code(self):
        for n in range(1, 300, 7):
            text = fake_api.pieces(n, 3)
            self.assertEqual(len(text), n)
            self.assertEqual("".join(text).count("```") % 2, 0)
        self.assertEqual(fake_api.pieces(200, 1), fake_api.pieces(200, 1))

    def test_comparing_two_logs(self):
        r = {"e": "request", "stream": True, "pieces": 50, "tool": "Bash"}
        self.assertEqual(workload.same_work([r, r], [r, r]), [])
        self.assertEqual(len(workload.same_work([r, r], [r])), 3)


class Served:
    """The API on a thread of this process, with every request kept."""

    def __enter__(self):
        self.log = io.StringIO()
        self.api = fake_api.Api(self.log)
        self.api.bodies = []
        self.loop = asyncio.new_event_loop()
        self.server, self.port = self.loop.run_until_complete(self.api.serve(0))
        self.thread = threading.Thread(target=self.loop.run_forever)
        self.thread.start()
        return self

    def __exit__(self, *_):
        async def stop():
            self.server.close()
            for task in asyncio.all_tasks() - {asyncio.current_task()}:
                task.cancel()

        asyncio.run_coroutine_threadsafe(stop(), self.loop).result(5)
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join()
        self.loop.close()

    def lines(self):
        return [json.loads(x) for x in self.log.getvalue().splitlines()]


class Timing(unittest.TestCase):
    def test_ten_streams_keep_their_beat(self):
        body = json.dumps(ask("[[bench stream=100 gap=20]]")).encode()

        async def one(port):
            reader, writer = await asyncio.open_connection("127.0.0.1", port)
            writer.write(f"POST /v1/messages HTTP/1.1\r\ncontent-length: {len(body)}\r\n\r\n".encode() + body)
            data = await asyncio.wait_for(reader.readuntil(b"0\r\n\r\n"), 20)
            writer.close()
            return data

        async def ten(port):
            return await asyncio.gather(*(one(port) for _ in range(10)))

        with Served() as s:
            answers = asyncio.run(ten(s.port))
        for data in answers:
            self.assertEqual(data.count(b'"text_delta"'), 100)
        done = [r for r in s.lines() if r["e"] == "request"]
        self.assertEqual(len(done), 10)
        for r in done:
            self.assertAlmostEqual(r["last"] - r["first"], 99 * 20, delta=60)
            self.assertLess(r["late"], 60)


class KeptOut(unittest.TestCase):
    def test_the_token_cannot_open_the_profile(self):
        for look, answer in ((isolate.real_profile(), "PermissionDenied"), (os.environ["SystemRoot"], "open")):
            for before, expected in (([], "open"), (["deny", "--", helper.program()], answer)):
                done = subprocess.run([helper.program(), *before, "look", str(look)], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, creationflags=NO_WINDOW)
                self.assertEqual(done.stdout.strip(), expected, done.stderr)


@unittest.skipUnless(os.environ.get("OCHRE_BENCH_CLAUDE"), "set OCHRE_BENCH_CLAUDE to a copy of claude.exe outside the profile")
class RealClaude(unittest.TestCase):
    """The first case runs `claude` with a token that cannot open anything of the user's; the second
    compares it with an ordinary start. The same requests in both mean it takes nothing from there."""

    def turn(self, denied):
        # Not `mkdtemp`: its folder is open to the user's account alone, which `deny` takes away.
        run = Path(os.environ["OCHRE_BENCH_SCRATCH"]) / f"claude-{uuid.uuid4().hex[:8]}"
        run.mkdir()
        self.addCleanup(shutil.rmtree, run, ignore_errors=True)
        project = run / "project"
        project.mkdir()
        (project / "README.md").write_text("# Made up\n")
        with Served() as s:
            env = isolate.ochre_env(run, s.port, [Path(os.environ["OCHRE_BENCH_CLAUDE"]).parent])
            isolate.assert_isolated(env, run)
            subprocess.run(["git", "init", "-q"], cwd=project, env=env, check=True, creationflags=NO_WINDOW)
            command = [os.environ["OCHRE_BENCH_CLAUDE"], "-p", workload.work(1, 4, 0.4).prompt, "--model", "claude-haiku-4-5",
                       "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--permission-mode", "bypassPermissions"]
            if denied:
                command = [helper.program(), "deny", "--", *command]
            done = subprocess.run(command, cwd=project, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, encoding="utf-8", timeout=100, creationflags=NO_WINDOW)
        notes = sorted(p.name for p in project.iterdir() if p.name != ".git")
        return done, s, notes, run

    def first_request(self, s, run):
        """What `claude` gathered before it asked anything: its settings, memory, skills and tools."""
        body = s.api.bodies[0][1]
        text = json.dumps({k: body.get(k) for k in ("system", "tools", "messages", "model")})
        for spelling in (str(run), str(run).replace("\\", "/"), re.sub(r"[^0-9A-Za-z]", "-", str(run))):
            text = text.replace(json.dumps(spelling)[1:-1], "<run>").replace(json.dumps(json.dumps(spelling)[1:-1])[1:-1], "<run>")
        return re.sub(r"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}", "<id>", text)

    def tool_errors(self, done):
        users = [e for e in map(json.loads, done.stdout.splitlines()) if e["type"] == "user"]
        return [str(b["content"]) for e in users for b in e["message"]["content"] if b.get("is_error")]

    def test_works_without_the_real_profile(self):
        done, s, notes, run = self.turn(denied=True)
        self.assertEqual(done.returncode, 0, (done.stdout[-1500:], done.stderr[-1500:]))
        self.assertEqual(notes, ["README.md", "bench-notes-3.md"])
        scripted = [r for r in s.lines() if r.get("pieces", 0) > 2]
        self.assertEqual([r["tool"] for r in scripted], ["Bash", "Read", "Bash", "Write", None])
        # Git Bash shares memory with the user's other shells and cannot start this way.
        self.assertFalse([e for e in self.tool_errors(done) if "CreateFileMapping" not in e])
        real = str(isolate.real_profile()).lower()
        for spelling in {real, real.replace("\\", "/"), json.dumps(real)[1:-1]}:
            self.assertNotIn(spelling, json.dumps([b for _, b in s.api.bodies]).lower())
        self.assertTrue(all(h.get("x-api-key") == "sk-ant-bench-not-a-key" for h, _ in s.api.bodies))
        self.assertTrue(any((run / "claude").iterdir()), "it wrote its state into the run's folder")

    def test_the_real_profile_changes_nothing(self):
        kept_out, ordinary = (self.turn(denied=d) for d in (True, False))
        self.assertEqual(self.first_request(kept_out[1], kept_out[3]), self.first_request(ordinary[1], ordinary[3]))
        self.assertEqual(ordinary[2], ["README.md", "bench-notes-3.md"])
        self.assertFalse([e for e in self.tool_errors(ordinary[0]) if "does not have any commits" not in e])


if __name__ == "__main__":
    unittest.main()
