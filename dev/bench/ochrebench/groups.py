"""Whose process is it: the app's, a tool the app started, the agent's, or something the agent started.

Sorting goes by the chain of parents at the moment each process began, then by where its program lies.
A name alone never decides, except for the agent itself: `node.exe` or `git.exe` can be anybody's.
"""

import ntpath
import re
from dataclasses import dataclass, field

APP, HELPER, AGENT, AGENT_CHILD, UNSORTED = "app", "helper", "agent", "agent_child", "unsorted"
GROUPS = (APP, HELPER, AGENT, AGENT_CHILD, UNSORTED)

# Tools an app ships beside its own program.
SHIPPED_TOOLS = {"conhost.exe", "openconsole.exe", "winpty-agent.exe", "rg.exe", "git.exe", "gh.exe", "cmd.exe"}
AGENT_SCRIPT = re.compile(r"@anthropic-ai[\\/]claude-code(?:-[\w-]+)?[\\/]", re.I)


@dataclass
class App:
    """What is known about an installed app before it runs."""

    name: str
    folder: str
    # Text in a node.exe command line that marks the app's own server.
    server: tuple = ()
    # Text in a WebView2 command line that marks the app's own browser, for one that lost its parent.
    webview: tuple = ()
    agents: tuple = ("claude.exe", "ochre-fake-claude.exe")

    def holds(self, path):
        return _norm(path).startswith(_norm(self.folder).rstrip("\\") + "\\")

    def is_program(self, path):
        """An executable right in the app's folder: its own, not a tool shipped in a subfolder."""
        return bool(path) and _norm(ntpath.dirname(path)) == _norm(self.folder).rstrip("\\") and _name(path) not in SHIPPED_TOOLS


def _norm(path):
    return path.replace("/", "\\").lower()


def _name(path):
    return ntpath.basename(_norm(path))


def t3(folder):
    return App("t3", folder, server=("server.asar", r"apps\server\dist\bin.mjs"))


def ochre(folder):
    return App("ochre", folder, webview=("--webview-exe-name=ochre-app.exe", "--webview-exe-name=ochre.exe"))


@dataclass
class Sorted:
    group: str
    why: str
    chain: list = field(default_factory=list)


def is_agent(proc, app):
    name = _name(proc["path"])
    return name in app.agents or (name in ("node.exe", "bun.exe") and bool(AGENT_SCRIPT.search(proc["cmd"])))


def is_app(proc, app):
    if app.is_program(proc["path"]):
        return "program in the app's folder"
    command = _norm(proc["cmd"])
    # The program itself may lie elsewhere (a node.exe); the script it runs must lie in the app's folder.
    folder = _norm(app.folder).rstrip("\\") + "\\"
    if _name(proc["path"]) in ("node.exe", "bun.exe") and folder in command and any(s in command for s in app.server):
        return "the app's server"
    return None


def sort(procs, app):
    """`{(pid, created): Sorted}` for the sampler's `proc` events."""
    by_key = {(p["pid"], p["created"]): p for p in procs}
    done = {}

    def parent_of(p):
        key = (p["parent"], p["parent_created"])
        if p["parent_created"] is None or key not in by_key or p["parent_created"] > p["created"]:
            return None
        return key if key != (p["pid"], p["created"]) else None

    def one(key):
        path = []
        while key is not None and key not in done:
            if key in path:
                break
            path.append(key)
            key = parent_of(by_key[key])
        for key in reversed(path):
            done[key] = decide(by_key[key], done.get(parent_of(by_key[key])))

    def decide(p, parent):
        above = parent.group if parent else None
        chain = (parent.chain if parent else []) + [_name(p["path"]) or "?"]
        own = is_app(p, app)
        if own:
            # Also under an agent: the command line tool an agent calls the app back with.
            return Sorted(APP, own + (", called by the agent" if above in (AGENT, AGENT_CHILD) else ""), chain)
        if above in (AGENT, AGENT_CHILD):
            return Sorted(AGENT_CHILD, "below the agent", chain)
        if is_agent(p, app):
            return Sorted(AGENT, "the agent's program", chain)
        name = _name(p["path"])
        if name == "msedgewebview2.exe":
            if above == APP:
                return Sorted(APP, "browser of the app", chain)
            command = _norm(p["cmd"])
            if any(mark in command for mark in app.webview):
                return Sorted(APP, "browser naming the app", chain)
        if above in (APP, HELPER):
            return Sorted(HELPER, "started by the app", chain)
        if app.holds(p["path"]):
            return Sorted(HELPER, "tool in the app's folder", chain)
        return Sorted(UNSORTED, "no parent on record and not in the app's folder", chain)

    for key in by_key:
        one(key)
    return done


def is_probe(proc):
    """The agent's program asked only for its version or login, not to work on something."""
    return bool(re.search(r"(?:^|\s)(?:--version|-v|auth\s+status|mcp\s+list|update|doctor)(?:\s|$)", proc["cmd"].split(".exe", 1)[-1]))
