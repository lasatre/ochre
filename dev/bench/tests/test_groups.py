import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from ochrebench import groups
from ochrebench.groups import AGENT, AGENT_CHILD, APP, HELPER, UNSORTED
from ochrebench.usage import Trace

T3 = groups.t3(r"C:\Apps\t3code")
OCHRE = groups.ochre(r"C:\Apps\Ochre")
T3_EXE, NODE = r"C:\Apps\t3code\T3 Code.exe", r"C:\Tools\nodejs\node.exe"
CLAUDE, GIT, CMD = r"C:\Tools\claude.exe", r"C:\Tools\Git\cmd\git.exe", r"C:\Windows\System32\cmd.exe"
CONHOST = r"C:\Windows\System32\conhost.exe"
WEBVIEW = r"C:\Program Files (x86)\Microsoft\EdgeWebView\Application\140\msedgewebview2.exe"


class History:
    """A made-up run: processes begin one tick apart, and an ID may be used again."""

    def __init__(self, app):
        self.app, self.procs, self.clock = app, [], 0

    def start(self, path, parent=None, cmd="", pid=None, lost=False):
        self.clock += 10
        p = {
            "e": "proc", "pid": pid or 1000 + self.clock, "created": self.clock, "path": path, "cmd": cmd or path,
            "parent": parent["pid"] if parent else 4, "parent_created": parent["created"] if parent and not lost else None,
        }
        self.procs.append(p)
        return p

    def groups(self):
        out = groups.sort(self.procs, self.app)
        return [out[p["pid"], p["created"]].group for p in self.procs]


class Sorting(unittest.TestCase):
    def check(self, history, *expected):
        self.assertEqual(history.groups(), list(expected))
        # The order the sampler reports processes in must not matter.
        turned = History(history.app)
        turned.procs = history.procs[::-1]
        self.assertEqual(turned.groups(), list(expected)[::-1])

    def test_electron_and_its_server(self):
        h = History(T3)
        main = h.start(T3_EXE)
        h.start(T3_EXE, main, "--type=renderer")
        server = h.start(T3_EXE, main, r"C:\Apps\t3code\resources\server.asar\bin.mjs")
        h.start(GIT, server)
        h.start(r"C:\Apps\t3code\resources\app.asar.unpacked\node-pty\OpenConsole.exe", server)
        self.check(h, APP, APP, APP, HELPER, HELPER)

    def test_node_in_both_roles(self):
        h = History(T3)
        main = h.start(T3_EXE)
        server = h.start(NODE, main, r'node.exe "C:\Apps\t3code\resources\server.asar\bin.mjs"')
        agent = h.start(NODE, server, r"node.exe C:\npm\node_modules\@anthropic-ai\claude-code\cli.js -p")
        h.start(NODE, agent, r"node.exe C:\npm\some-mcp-server\index.js")
        h.start(NODE, server, r"node.exe C:\work\script.js")
        self.check(h, APP, APP, AGENT, AGENT_CHILD, HELPER)

    def test_node_under_the_agent_that_only_names_the_server(self):
        h = History(T3)
        agent = h.start(CLAUDE, h.start(T3_EXE))
        h.start(NODE, agent, r"node.exe C:\work\apps\server\dist\bin.mjs")
        self.check(h, APP, AGENT, AGENT_CHILD)

    def test_compiler_under_a_tool_server_under_the_agent(self):
        h = History(OCHRE)
        agent = h.start(CLAUDE, h.start(r"C:\Apps\Ochre\ochre-app.exe"))
        tools = h.start(r"C:\Tools\mcp.exe", agent)
        cargo = h.start(r"C:\Tools\cargo.exe", tools)
        h.start(r"C:\Tools\rustc.exe", cargo)
        h.start(CONHOST, cargo)
        self.check(h, APP, AGENT, AGENT_CHILD, AGENT_CHILD, AGENT_CHILD, AGENT_CHILD)

    def test_conhost_follows_its_owner(self):
        h = History(OCHRE)
        app = h.start(r"C:\Apps\Ochre\ochre-app.exe")
        h.start(CONHOST, h.start(CMD, app))
        h.start(CONHOST, h.start(CLAUDE, app))
        self.check(h, APP, HELPER, HELPER, AGENT, AGENT_CHILD)

    def test_the_shell_in_front_of_the_agent_is_the_apps(self):
        h = History(T3)
        shell = h.start(CMD, h.start(T3_EXE), "cmd.exe /c claude.cmd")
        h.start(CLAUDE, shell)
        self.check(h, APP, HELPER, AGENT)

    def test_webview(self):
        h = History(OCHRE)
        app = h.start(r"C:\Apps\Ochre\ochre-app.exe")
        browser = h.start(WEBVIEW, app)
        h.start(WEBVIEW, browser, "--type=renderer")
        h.start(WEBVIEW, None, "--webview-exe-name=ochre-app.exe --user-data-dir=x")
        h.start(WEBVIEW, None, "--webview-exe-name=other.exe")
        self.check(h, APP, APP, APP, APP, UNSORTED)

    def test_detached_server(self):
        h = History(T3)
        h.start(T3_EXE)
        server = h.start(NODE, None, r'node.exe "C:\Apps\t3code\resources\server.asar\bin.mjs"')
        h.start(CLAUDE, server)
        h.start(GIT, server)
        self.check(h, APP, APP, AGENT, HELPER)

    def test_command_line_tool_called_by_the_agent(self):
        for app, bridge in ((OCHRE, r"C:\Apps\Ochre\ochre.exe"), (T3, T3_EXE)):
            h = History(app)
            agent = h.start(CLAUDE, h.start(bridge))
            called = h.start(bridge, h.start(CMD, agent), "mcp")
            h.start(GIT, called)
            self.check(h, APP, AGENT, AGENT_CHILD, APP, HELPER)

    def test_a_parent_that_ended_first_still_counts(self):
        # The sampler keeps ended processes, so the link stays whole.
        h = History(OCHRE)
        shell = h.start(CMD, h.start(CLAUDE, h.start(r"C:\Apps\Ochre\ochre-app.exe")))
        h.start(r"C:\Tools\orphan.exe", shell)
        self.check(h, APP, AGENT, AGENT_CHILD, AGENT_CHILD)

    def test_a_reused_id_is_another_process(self):
        h = History(OCHRE)
        app = h.start(r"C:\Apps\Ochre\ochre-app.exe")
        h.start(CLAUDE, app, pid=77)
        second = h.start(GIT, app, pid=77)
        h.start(r"C:\Tools\git-remote-https.exe", second)
        self.check(h, APP, AGENT, HELPER, HELPER)

    def test_a_lost_parent_is_not_guessed(self):
        h = History(OCHRE)
        agent = h.start(CLAUDE, h.start(r"C:\Apps\Ochre\ochre-app.exe"))
        h.start(GIT, agent, lost=True)
        self.check(h, APP, AGENT, UNSORTED)

    def test_a_parent_younger_than_its_child_is_ignored(self):
        h = History(OCHRE)
        app = h.start(r"C:\Apps\Ochre\ochre-app.exe")
        child = h.start(GIT, app)
        child["parent_created"] = child["created"] + 5
        self.check(h, APP, UNSORTED)

    def test_same_name_elsewhere_is_not_the_app(self):
        h = History(OCHRE)
        h.start(r"C:\Other\Ochre2\ochre.exe")
        h.start(r"C:\Apps\Ochre-old\ochre.exe")
        self.check(h, UNSORTED, UNSORTED)

    def test_probes(self):
        for cmd, probe in ((r"C:\a\claude.exe --version", True), (r'"C:\a b\claude.exe" auth status', True), (r"claude.exe -p --verbose", False)):
            self.assertEqual(groups.is_probe({"cmd": cmd}), probe, cmd)


class Usage(unittest.TestCase):
    def trace(self):
        h = History(OCHRE)
        app = h.start(r"C:\Apps\Ochre\ochre-app.exe")
        agent = h.start(CLAUDE, app)
        short = h.start(GIT, app)
        lost = h.start(r"C:\Tools\x.exe")
        a, g, s, x = ([p["pid"], p["created"]] for p in (app, agent, short, lost))
        events = h.procs + [
            {"e": "s", "t": 100, "outside": 1, "p": [a + [50, 1000, 10], g + [20, 500, 5]]},
            {"e": "s", "t": 200, "outside": 9, "p": [a + [80, 3000, 30], g + [90, 700, 9], x + [0, 10, 0]]},
            {"e": "exit", "pid": s[0], "created": s[1], "at": 150, "cpu_ms": 7, "switches": 4},
            {"e": "gpu", "t": 150, "p": [[a[0], 100, 11], [999999, 5, 5]]},
        ]
        return Trace(events, OCHRE)

    def test_work_and_memory(self):
        t = self.trace()
        work = t.work(100, 200)
        self.assertEqual(work[APP], {"cpu_ms": 30, "switches": 20})
        self.assertEqual(work[AGENT]["cpu_ms"], 70)
        self.assertEqual(work[HELPER], {"cpu_ms": 7, "switches": 4}, "lived between two samples")
        self.assertEqual(t.memory(100, 200)[APP], {"private": 2000, "gpu": 111})
        self.assertEqual(t.work(151, 200)[HELPER]["cpu_ms"], 0)
        self.assertEqual(t.outside(100, 200), 5)

    def test_unsorted_share(self):
        t = self.trace()
        self.assertEqual(t.problems(100, 200), [])
        t.samples[1]["p"][2][3] = 100000
        self.assertIn("memory", t.problems(100, 200)[0])


if __name__ == "__main__":
    unittest.main()
