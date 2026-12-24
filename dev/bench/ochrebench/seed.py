"""Writes a made-up T3 Code database, and the git folders it names, from a number.

The same number, size and `now` always give the same rows. T3 opens the file as its own
(`t3check/t3.mjs verify`), and `ochre import-t3 --path` reads it, so both apps hold the same threads.

Every date lies in the 25 days before `now`: T3 deletes the tool steps of threads idle for 30 days,
which would leave T3 with less history than Ochre. `check_fresh` refuses an older seed.
"""

import hashlib
import json
import math
import random
import sqlite3
import subprocess
import uuid
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from pathlib import Path

SIZES = {
    "tiny": {"projects": 2, "threads": 6, "items": 120, "long": 40},
    "small": {"projects": 5, "threads": 40, "items": 1900, "long": 300},
    "large": {"projects": 25, "threads": 450, "items": 45000, "long": 12000},
}
MODEL = "claude-haiku-4-5"
SPREAD_DAYS = 25
MAX_AGE_DAYS = 3
DIFF_FILES = 40
DIFF_LINES = 60

WORDS = """parser cache window thread buffer socket render layout queue worker index schema token
request response column cursor branch commit timer frame handle channel record snapshot panel
stream session retry budget filter layer folder script preview toolbar shortcut palette scroll""".split()
VERBS = """reads writes keeps drops loads checks merges splits sorts rebuilds caches flushes
resolves validates counts skips updates replaces""".split()
ADJECTIVES = "stale empty shared slow nested local remote pending broken small large hidden".split()
PLACES = "startup shutdown resize reconnect import export search login paste undo".split()
NAMES = """harbor lantern meadow quarry saddle timber willow anchor bramble copper drifter ember
falcon granite hollow island juniper kestrel lagoon marble nettle orchard pebble quill raven""".split()


class Text:
    """Prose, Markdown, code, diffs and command output with the lengths real threads have."""

    def __init__(self, rng):
        self.rng = rng

    def length(self, median, sigma, top):
        return int(min(top, math.exp(self.rng.gauss(math.log(median), sigma))))

    def sentence(self):
        r = self.rng
        subject = f"the {r.choice(ADJECTIVES)} {r.choice(WORDS)}"
        clause = f"{subject} {r.choice(VERBS)} the {r.choice(WORDS)} after {r.choice(PLACES)}"
        extra = r.choice(
            ["", "", f", so `{self.name()}` can stay as it is", f", but only when the {r.choice(WORDS)} is {r.choice(ADJECTIVES)}"]
        )
        return (clause + extra)[0].upper() + (clause + extra)[1:] + "."

    def name(self):
        return f"{self.rng.choice(VERBS)}_{self.rng.choice(WORDS)}"

    def path(self):
        r = self.rng
        folder, ext = r.choice([("src", "rs"), ("src/ui", "ts"), ("tools", "py")])
        return f"{folder}/{r.choice(WORDS)}_{r.randrange(8)}.{ext}"

    def prose(self, chars):
        out, size = [], 0
        while size < chars:
            s = self.sentence()
            out.append(s)
            size += len(s) + 1
        return " ".join(out)

    def code(self, lines):
        r = self.rng
        out = [f"pub fn {self.name()}(input: &[u32]) -> Vec<u32> {{"]
        for i in range(max(1, lines - 2)):
            out.append(f"    let {r.choice(WORDS)}_{i} = input.iter().map(|v| v * {r.randrange(1, 99)}).sum::<u32>(); // {r.choice(WORDS)}")
        out.append("}")
        return "\n".join(out)

    def markdown(self, chars):
        r = self.rng
        out, size = [], 0
        while size < chars:
            kind = r.random()
            if kind < 0.5:
                part = self.prose(r.randrange(80, 420))
            elif kind < 0.62:
                part = f"## {r.choice(WORDS).title()} and {r.choice(WORDS)}"
            elif kind < 0.8:
                part = "\n".join(f"- **{r.choice(WORDS)}**: {self.sentence()}" for _ in range(r.randrange(2, 6)))
            elif kind < 0.94:
                part = f"```rust\n{self.code(r.randrange(4, 18))}\n```"
            else:
                rows = "\n".join(f"| `{self.name()}` | {r.randrange(900)} ms | {r.randrange(900)} ms |" for _ in range(r.randrange(2, 7)))
                part = f"| step | before | after |\n| :-- | --: | --: |\n{rows}"
            out.append(part)
            size += len(part) + 2
        return "\n\n".join(out)

    def diff(self, path, chars):
        r = self.rng
        out, size, line = [f"--- a/{path}", f"+++ b/{path}"], 0, 1
        while size < chars:
            old = f"    let {r.choice(WORDS)} = {r.randrange(999)};"
            hunk = [f"@@ -{line},4 +{line},5 @@", f" // {r.choice(WORDS)}", f"-{old}", f"+{old} // {r.choice(WORDS)}",
                    f"+    {self.name()}({r.choice(WORDS)});", f" // {r.choice(WORDS)}", " "]
            out += hunk
            size += sum(map(len, hunk))
            line += r.randrange(6, 60)
        return "\n".join(out) + "\n"

    def output(self, chars):
        r = self.rng
        out, size = [], 0
        while size < chars:
            s = r.choice([
                f"test {r.choice(WORDS)}::{self.name()} ... ok",
                f"   Compiling {r.choice(WORDS)} v0.{r.randrange(9)}.{r.randrange(20)}",
                f"{self.path()}:{r.randrange(900)}:{r.randrange(80)}: {self.name()}",
                f"warning: unused variable: `{r.choice(WORDS)}`",
            ])
            out.append(s)
            size += len(s) + 1
        return "\n".join(out)


def iso(at):
    return at.strftime("%Y-%m-%dT%H:%M:%S.") + f"{at.microsecond // 1000:03d}Z"


def source_file(index, after):
    """T3's `sourceFile` fixture: a module whose every third line changes."""
    out = []
    for line in range(DIFF_LINES):
        if line % 10 == 0:
            out.append(f"export function helper{index}_{line}(input: ReadonlyArray<number>) {{")
        elif line % 10 == 9:
            out.append("}")
        elif after and line % 3 == 0:
            out.append(f"  const value{line} = input.map((entry) => entry ** {line}).filter(Boolean); // changed")
        else:
            out.append(f"  const value{line} = input.map((entry) => entry * {line}).filter(Boolean);")
    return "\n".join(out) + "\n"


def write_repo(root, rng, now, diff_project):
    """One repository with a short history, by `git fast-import`: one process, fixed commit ids."""
    text = Text(rng)
    root.mkdir(parents=True)
    git = lambda *a, **k: subprocess.run(["git", "-C", str(root), *a], check=True, capture_output=True, **k)
    git("-c", "init.defaultBranch=main", "init", "-q")
    with open(root / ".git" / "config", "a", encoding="utf-8", newline="\n") as config:
        config.write("[core]\n\tautocrlf = false\n[gc]\n\tauto = 0\n[user]\n\tname = Bench\n\temail = bench@example.invalid\n")
    files = {"README.md": f"# {root.name}\n\n{text.markdown(900)}\n"}
    for word in rng.sample(WORDS, 12):
        for n in range(3):
            files[f"src/{word}_{n}.rs"] = "\n\n".join(text.code(rng.randrange(8, 40)) for _ in range(3)) + "\n"
    if diff_project:
        for i in range(DIFF_FILES):
            files[f"src/module{i}.ts"] = source_file(i, False)
    stream, start = [], int((now - timedelta(days=60)).timestamp())
    names = sorted(files)
    for c in range(8):
        chosen = names if c == 0 else rng.sample([n for n in names if n.endswith(".rs")], 5)
        message = text.sentence()
        stream.append(f"commit refs/heads/main\ncommitter Bench <bench@example.invalid> {start + c * 86400} +0000\ndata {len(message.encode())}\n{message}\n")
        for name in chosen:
            if c:
                files[name] += "\n" + text.code(6) + "\n"
            body = files[name]
            stream.append(f"M 100644 inline {name}\ndata {len(body.encode())}\n{body}\n")
    git("fast-import", "--quiet", input="".join(stream).encode())
    git("reset", "-q", "--hard", "main")
    if diff_project:
        for i in range(DIFF_FILES):
            (root / f"src/module{i}.ts").write_text(source_file(i, True), encoding="utf-8", newline="\n")


def thread_sizes(rng, spec):
    """Item counts that add up exactly: one long thread, the rest spread as real ones are."""
    others = spec["threads"] - 1
    weights = [math.exp(rng.gauss(0, 0.9)) for _ in range(others)]
    left = spec["items"] - spec["long"]
    sizes = [max(4, int(left * w / sum(weights))) for w in weights]
    order = sorted(range(others), key=lambda i: -sizes[i])
    short = left - sum(sizes)
    for step in range(abs(short)):
        i = order[step % max(1, others // 4)]
        sizes[i] += 1 if short > 0 else -1
    return [spec["long"]] + sizes


class Writer:
    def __init__(self, db, rng, now):
        self.db, self.rng, self.now, self.text = db, rng, now, Text(rng)
        self.rows = {}
        self.counts = {}

    def id(self, kind):
        return f"{kind}:{uuid.UUID(int=self.rng.getrandbits(128), version=4)}"

    def put(self, table, **row):
        self.rows.setdefault((table, tuple(row)), []).append(tuple(row.values()))
        self.counts[table] = self.counts.get(table, 0) + 1

    def flush(self):
        # Runs before items: T3's count triggers look the run up.
        order = ["projects", "threads", "runs"]
        for (table, columns), rows in sorted(self.rows.items(), key=lambda kv: next((i for i, o in enumerate(order) if kv[0][0].endswith(o)), 9)):
            marks = ",".join("?" * len(columns))
            self.db.executemany(f"INSERT INTO {table} ({','.join(columns)}) VALUES ({marks})", rows)
        self.rows = {}

    def event(self, kind, stream, name, at, payload):
        self.put("orchestration_events", event_id=self.id("event"), aggregate_kind=kind, stream_id=stream, stream_version=0,
                 event_type=name, occurred_at=at, actor_kind="user", payload_json=payload, metadata_json="{}", application_event_version=2)

    def thread(self, project, root, title, size, ended, flags):
        r, t = self.rng, self.text
        thread, provider_thread, session = self.id("thread"), self.id("provider-thread"), str(uuid.UUID(int=r.getrandbits(128), version=4))
        base = {"providerInstanceId": "claudeAgent"}
        ref = {"driver": "claudeAgent", "nativeId": session, "strength": "strong"}
        turns = self.turns(size)
        # Work backwards from the last answer, so `ended` is the thread's date whatever its length.
        clock = ended - timedelta(seconds=sum(20 + 6 * n for n in turns) + 1)
        created, item_no = clock, 0
        for ordinal, items in enumerate(turns, 1):
            run, node, attempt, turn = self.id("run"), self.id("node"), self.id("attempt"), self.id("provider-turn")
            begin, last = clock, ordinal == len(turns)
            status = "completed" if last or items < 4 else r.choices(["completed", "interrupted", "failed"], [94, 3, 3])[0]
            user = None
            for n, (kind, fields) in enumerate(self.items(items, status, root)):
                clock += timedelta(seconds=6)
                at, item, item_no = iso(clock), self.id("item"), item_no + 1
                message = self.id("message") if kind in ("user_message", "assistant_message") else None
                user = user or message
                payload = {"id": item, "threadId": thread, "runId": run, "nodeId": node, "providerThreadId": provider_thread,
                           "providerTurnId": turn, "nativeItemRef": None, "parentItemId": None, "ordinal": ordinal * 1_000_000 + n,
                           "status": "failed" if kind == "error" else "completed", "title": None, "startedAt": at, "completedAt": at, "updatedAt": at,
                           **({"messageId": message} if message else {}), "type": kind, **fields}
                self.put("orchestration_v2_turn_item_positions", thread_id=thread, turn_item_id=item, ordinal=payload["ordinal"])
                self.put("orchestration_v2_projection_turn_items", turn_item_id=item, thread_id=thread, run_id=run, node_id=node,
                         provider_thread_id=provider_thread, provider_turn_id=turn, ordinal=payload["ordinal"], type=kind,
                         status=payload["status"], updated_at=at, payload_json=dumps(payload))
                if message:
                    role = "user" if kind == "user_message" else "assistant"
                    body = {"id": message, "threadId": thread, "runId": run, "nodeId": node, "role": role, "text": fields["text"], "attachments": [],
                            "streaming": False, "createdAt": at, "updatedAt": at, "createdBy": "user" if role == "user" else "agent",
                            "creationSource": "web" if role == "user" else "provider"}
                    self.put("orchestration_v2_projection_messages", message_id=message, thread_id=thread, run_id=run, node_id=node, role=role,
                             streaming=0, created_at=at, updated_at=at, payload_json=dumps(body))
            clock += timedelta(seconds=20)
            start, end = iso(begin), iso(clock)
            times = {"startedAt": start, "completedAt": end}
            self.put("orchestration_v2_projection_runs", run_id=run, thread_id=thread, ordinal=ordinal, provider="claudeAgent",
                     provider_instance_id="claudeAgent", provider_thread_id=provider_thread, status=status, requested_at=start, completed_at=end,
                     payload_json=dumps({"id": run, "threadId": thread, "ordinal": ordinal, **base, "modelSelection": selection(),
                                         "providerThreadId": provider_thread, "userMessageId": user, "rootNodeId": node, "activeAttemptId": attempt,
                                         "status": status, "requestedAt": start, **times, "checkpointId": None, "contextHandoffId": None}))
            self.put("orchestration_v2_projection_run_attempts", attempt_id=attempt, thread_id=thread, run_id=run, attempt_ordinal=1,
                     root_node_id=node, provider="claudeAgent", provider_instance_id="claudeAgent", provider_thread_id=provider_thread,
                     provider_turn_id=turn, status=status,
                     payload_json=dumps({"id": attempt, "nativeThreadId": session, "runId": run, "attemptOrdinal": 1, "rootNodeId": node, **base,
                                         "providerThreadId": provider_thread, "providerTurnId": turn, "reason": "initial", "status": status, **times}))
            self.put("orchestration_v2_projection_nodes", node_id=node, thread_id=thread, run_id=run, root_node_id=node, kind="root_turn",
                     status=status, started_at=start, completed_at=end,
                     payload_json=dumps({"id": node, "threadId": thread, "runId": run, "parentNodeId": None, "rootNodeId": node, "kind": "root_turn",
                                         "status": status, "countsForRun": True, "providerThreadId": provider_thread, "providerTurnId": turn,
                                         "nativeItemRef": None, "runtimeRequestId": None, "checkpointScopeId": None, **times}))
            self.put("orchestration_v2_projection_provider_turns", provider_turn_id=turn, thread_id=thread, provider_thread_id=provider_thread,
                     node_id=node, run_attempt_id=attempt, ordinal=ordinal, status=status, started_at=start, completed_at=end,
                     payload_json=dumps({"id": turn, "providerThreadId": provider_thread, "nodeId": node, "runAttemptId": attempt,
                                         "nativeTurnRef": None, "ordinal": ordinal, "status": status, **times}))
        made, updated = iso(created), iso(clock)
        self.put("orchestration_v2_projection_provider_threads", provider_thread_id=provider_thread, thread_id=thread, provider="claudeAgent",
                 driver="claudeAgent", provider_instance_id="claudeAgent", status="idle", first_run_ordinal=1, last_run_ordinal=len(turns),
                 updated_at=updated,
                 payload_json=dumps({"id": provider_thread, "driver": "claudeAgent", **base, "providerSessionId": None, "appThreadId": thread,
                                     "ownerNodeId": None, "nativeThreadRef": ref, "nativeConversationHeadRef": None, "status": "idle",
                                     "firstRunOrdinal": 1, "lastRunOrdinal": len(turns), "handoffIds": [], "forkedFrom": None,
                                     "createdAt": made, "updatedAt": updated}))
        payload = {"createdBy": "user", "creationSource": "web", "id": thread, "projectId": project, "title": title, **base,
                   "modelSelection": selection(), "runtimeMode": "full-access", "interactionMode": "default", "branch": None, "worktreePath": None,
                   "activeProviderThreadId": provider_thread, "lineage": {"parentThreadId": None, "relationshipToParent": None, "rootThreadId": thread},
                   "forkedFrom": None, "createdAt": made, "updatedAt": updated, "archivedAt": None,
                   "settledOverride": "settled" if flags.get("settled") else None, "settledAt": updated if flags.get("settled") else None,
                   "pinnedAt": updated if flags.get("pinned") else None, "lastVisitedAt": updated, "deletedAt": None}
        self.put("orchestration_v2_projection_threads", thread_id=thread, project_id=project, title=title, default_provider="claudeAgent",
                 provider_instance_id="claudeAgent", runtime_mode="full-access", interaction_mode="default",
                 active_provider_thread_id=provider_thread, created_at=made, updated_at=updated, payload_json=dumps(payload))
        self.event("thread", thread, "thread.created", made, dumps(payload))
        return {"id": thread, "title": title, "items": item_no, "turns": len(turns), "session": session, "root": root, "last_text": self.last_text}

    def turns(self, size):
        """Items per turn, adding up to `size`; every turn has a message and an answer."""
        out, left = [], size
        while left > 0:
            n = max(2, self.text.length(9, 0.7, 60))
            n = left if left - n < 2 else n
            out.append(n)
            left -= n
        return out

    def items(self, count, status, root):
        r, t = self.rng, self.text
        yield "user_message", {"createdBy": "user", "creationSource": "web", "inputIntent": "turn_start", "text": t.prose(t.length(160, 0.9, 4000)), "attachments": []}
        for _ in range(count - 2):
            kind = r.random()
            if kind < 0.2:
                yield "reasoning", {"text": t.prose(t.length(350, 0.8, 5000)), "streaming": False}
            elif kind < 0.38:
                yield "assistant_message", {"phase": "commentary", "text": t.prose(t.length(130, 0.6, 1200)), "streaming": False}
            elif kind < 0.62:
                code = 0 if r.random() < 0.9 else 1
                yield "command_execution", {"input": r.choice(["cargo test -p ", "git diff --stat ", "rg -n ", "npm run check "]) + r.choice(WORDS),
                                            "description": t.sentence(), "output": t.output(t.length(600, 1.2, 16000)), "exitCode": code}
            elif kind < 0.78:
                path = t.path()
                yield "file_change", {"fileName": f"{root}/{path}", "operation": "edit", "diffStr": t.diff(path, t.length(900, 0.9, 9000))}
            elif kind < 0.94:
                name = f"{root}/{t.path()}"
                if r.random() < 0.7:
                    yield "dynamic_tool", {"toolName": "Read", "input": {"file_path": name, "limit": 200}, "output": t.code(t.length(30, 0.8, 200))}
                else:
                    yield "dynamic_tool", {"toolName": "Grep", "input": {"pattern": t.name(), "path": root}, "output": t.output(t.length(400, 0.9, 6000))}
            elif kind < 0.98:
                yield "file_search", {"pattern": f"**/{r.choice(WORDS)}*", "results": [{"fileName": t.path()} for _ in range(r.randrange(1, 9))]}
            else:
                yield "web_search", {"patterns": [t.prose(40)], "results": [{"title": t.sentence(), "url": "https://example.invalid/page", "snippet": t.prose(120)}]}
        if status == "failed":
            yield "error", {"failure": {"class": "provider_error", "message": "The model stopped answering. " + t.sentence(), "code": None, "retryable": True}}
        else:
            self.last_text = t.markdown(t.length(800, 0.8, 7000))
            yield "assistant_message", {"phase": "final_answer", "text": self.last_text, "streaming": False}


def dumps(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def selection():
    return {"instanceId": "claudeAgent", "model": MODEL}


def make(out, size="small", number=1, now=None):
    """Writes `<out>/t3home/userdata/statev2.sqlite`, `<out>/repos/*` and `<out>/seed.json`."""
    out = Path(out).resolve()
    spec = SIZES[size]
    now = (now or datetime.now(timezone.utc)).replace(microsecond=0)
    if (out / "seed.json").exists() or (out / "repos").exists():
        raise SystemExit(f"{out} already holds a seed; choose an empty folder")
    data = out / "t3home" / "userdata"
    data.mkdir(parents=True, exist_ok=True)
    rng = random.Random(f"{number}/{size}")
    db = sqlite3.connect(data / "statev2.sqlite")
    db.executescript("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF;" + (Path(__file__).parent / "t3_schema.sql").read_text(encoding="utf-8"))
    db.execute("BEGIN")
    w, projects, repos = Writer(db, rng, now), [], []
    for p in range(spec["projects"]):
        name, project = f"{NAMES[p % len(NAMES)]}-{p:02d}", w.id("project")
        root = out / "repos" / name
        repos.append((root, random.Random(f"{number}/{size}/{p}"), now, p == 0))
        at = iso(now - timedelta(days=SPREAD_DAYS + 2, minutes=-p))
        w.put("projection_projects", project_id=project, title=name, workspace_root=str(root), scripts_json="[]", created_at=at, updated_at=at)
        projects.append({"id": project, "title": name, "root": str(root)})
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(lambda job: write_repo(*job), repos))
    sizes, threads = thread_sizes(rng, spec), []
    for n, items in enumerate(sizes):
        # The long thread and the newest ones stay on the active list; the rest are settled history.
        project = projects[0 if n == 0 else rng.randrange(len(projects))]
        active = n < max(6, min(30, spec["threads"] // 3))
        age = 0.02 + n * 0.02 if active else 1 + (SPREAD_DAYS - 2) * n / spec["threads"]
        title = f"{'Long history' if n == 0 else w.text.sentence()[4:44].strip().title()} {n:03d}"
        threads.append({**w.thread(project["id"], project["root"].replace("\\", "/"), title, items, now - timedelta(days=age),
                                   {"settled": not active, "pinned": n in (1, 2)}), "active": active, "project": project["title"]})
        if n % 20 == 0:
            w.flush()
    w.flush()
    last = db.execute("SELECT MAX(sequence) FROM orchestration_events").fetchone()[0]
    db.execute("UPDATE orchestration_v2_projection_metadata SET last_sequence = ? WHERE projection_name = 'thread-projections'", (last,))
    db.commit()
    # As the live app keeps it; a checkpointed file has no side files to forget.
    db.execute("PRAGMA journal_mode=WAL")
    db.close()
    info = {"version": 1, "number": number, "size": size, "now": iso(now), "rows": w.counts, "projects": projects, "threads": threads,
            "content_sha256": digest(data / "statev2.sqlite", str(out))}
    (out / "seed.json").write_text(json.dumps(info, indent=1), encoding="utf-8")
    return info


def digest(path, base):
    """A hash of every row, with the folder taken out, to compare two seeds."""
    db = sqlite3.connect(f"file:{path.as_posix()}?mode=ro", uri=True)
    h = hashlib.sha256()
    spellings = [json.dumps(base)[1:-1], base, base.replace("\\", "/")]
    for table in ("projection_projects", "orchestration_v2_projection_threads", "orchestration_v2_projection_runs", "orchestration_v2_projection_turn_items"):
        for row in db.execute(f"SELECT * FROM {table} ORDER BY 1"):
            text = repr(row)
            for s in spellings + [repr(spellings[0])[1:-1], repr(base)[1:-1]]:
                text = text.replace(s, "<out>")
            h.update(text.encode())
    db.close()
    return h.hexdigest()


def check_fresh(info, now=None):
    age = (now or datetime.now(timezone.utc)) - datetime.fromisoformat(info["now"].replace("Z", "+00:00"))
    if age > timedelta(days=MAX_AGE_DAYS):
        raise SystemExit(f"this seed is {age.days} days old; T3 deletes old tool steps, so make a new one with the same number")


def write_claude_sessions(info, config_dir):
    """A two-line Claude session per thread, so either app can resume it with `claude --resume`."""
    for t in info["threads"]:
        cwd = t["root"].replace("/", "\\")
        slug = "".join(c if c.isascii() and c.isalnum() else "-" for c in cwd)
        folder = Path(config_dir) / "projects" / slug
        folder.mkdir(parents=True, exist_ok=True)
        rng = random.Random(t["session"])
        ids = [str(uuid.UUID(int=rng.getrandbits(128), version=4)) for _ in range(2)]
        common = {"isSidechain": False, "userType": "external", "cwd": cwd, "sessionId": t["session"], "version": "2.1.0", "timestamp": info["now"]}
        lines = [
            {**common, "parentUuid": None, "uuid": ids[0], "type": "user", "message": {"role": "user", "content": "Continue."}},
            {**common, "parentUuid": ids[0], "uuid": ids[1], "type": "assistant",
             "message": {"id": "msg_seed", "type": "message", "role": "assistant", "model": MODEL, "content": [{"type": "text", "text": "Done."}],
                         "stop_reason": "end_turn", "stop_sequence": None, "usage": {"input_tokens": 1, "output_tokens": 1}}},
        ]
        (folder / f"{t['session']}.jsonl").write_text("".join(dumps(x) + "\n" for x in lines), encoding="utf-8", newline="\n")
