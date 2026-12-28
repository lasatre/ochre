"""A local stand-in for the Anthropic API: answers are scripted and their timing is fixed.

What to answer is written in the prompt, so both apps ask for the same thing by sending the same text:

    [[bench stream=400 gap=20]]          one answer of 400 pieces, 20 ms apart
    [[bench work=6 stream=60 gap=20]]    six rounds of text and one tool call each, then a last answer

A piece is due at `begin + n * gap`, so a late one does not push the others back. Every request and the
time of its first and last piece go to a log, on the clock the helper uses, which gives both the check
that the two apps asked for the same work and the delay from "sent" to "on the screen".

The shape of the events follows scripts/metrics/server/server-metrics.ts of T3 Code (MIT, see NOTICE-T3.md).
"""

import argparse
import asyncio
import json
import random
import re
import time

SCRIPT = re.compile(r"\[\[bench((?: \w+=\d+)+)\]\]")
FOLDER = re.compile(r"Primary working directory:\s*(.+)")
WORDS = """the panel reads its rows from a small cache and draws only what changed since last frame so a
long list stays cheap while new text arrives at the end of it""".split()
MAX_BODY = 64 << 20


def ms():
    return time.perf_counter() * 1000


def pieces(count, number):
    """`count` pieces of Markdown: paragraphs, now and then a list, bold words and a block of code."""
    rng = random.Random(number)
    out = []
    while len(out) < count:
        kind = rng.random()
        if kind < 0.15:
            body = ["```rust\n"] + [f"let {rng.choice(WORDS)}_{i} = {rng.randrange(999)};\n" for i in range(6)] + ["```\n\n"]
        elif kind < 0.35:
            body = [f"- {rng.choice(WORDS)} {rng.choice(WORDS)} **{rng.choice(WORDS)}**\n" for _ in range(4)] + ["\n"]
        else:
            body = [rng.choice(WORDS) + " " for _ in range(rng.randrange(20, 45))] + [rng.choice(WORDS) + ".\n\n"]
        # An unclosed block of code would change how everything after it is drawn.
        if len(out) + len(body) > count:
            body = [rng.choice(WORDS) + " " for _ in range(count - len(out))]
        out += body
    return out


def text_of(message):
    content = message.get("content")
    if isinstance(content, str):
        return content
    return "\n".join(b.get("text", "") for b in content or [] if b.get("type") == "text")


def plan(body):
    """The script of the newest prompt that has one, and how many answers it already got."""
    messages = body.get("messages", [])
    # `claude` can ask on its own after an answer, for a suggestion say. Those words are no script's step.
    last = messages[-1] if messages else {}
    results = isinstance(last.get("content"), list) and any(b.get("type") == "tool_result" for b in last["content"])
    if last.get("role") == "user" and not results and not SCRIPT.search(text_of(last)):
        return None, 0
    for i in range(len(messages) - 1, -1, -1):
        if messages[i]["role"] == "user" and (found := SCRIPT.findall(text_of(messages[i]))):
            values = {k: int(v) for k, v in (pair.split("=") for pair in found[-1].split())}
            return values, sum(m["role"] == "assistant" for m in messages[i + 1 :])
    return None, 0


def folder_of(body):
    system = body.get("system") or ""
    text = system if isinstance(system, str) else "\n".join(b.get("text", "") for b in system)
    for part in [text, *(text_of(m) for m in body.get("messages", []))]:
        if found := FOLDER.search(part):
            return found[1].strip()
    return None


def tool_call(step, folder):
    """Calls that read or change nothing outside the made-up project, and start the same few processes."""
    calls = [
        ("Bash", {"command": "git status --short", "description": "Show changed files"}),
        ("Read", {"file_path": f"{folder}\\README.md"}),
        ("Bash", {"command": "git log --oneline -5", "description": "Show recent commits"}),
        ("Write", {"file_path": f"{folder}\\bench-notes-{step}.md", "content": f"# Notes {step}\n\nWritten by the benchmark.\n"}),
    ]
    return calls[step % len(calls)]


def answer(body):
    """`(pieces, gap in ms, tool call or None)`; an unscripted request gets a short answer at once."""
    script, step = plan(body)
    offered = {t.get("name") for t in body.get("tools") or []}
    if script is None or len(offered) < 2:
        return ["Bench ", "title"], 0, None
    gap = script.get("gap", 20)
    text = pieces(script.get("stream", 100), step)
    if step >= script.get("work", 0):
        return text, gap, None
    name, given = tool_call(step, folder_of(body) or ".")
    return text, gap, (name, given) if name in offered else None


class Api:
    def __init__(self, log=None):
        self.log, self.number, self.bodies = log, 0, None

    def write(self, **line):
        if self.log:
            self.log.write(json.dumps(line) + "\n")
            self.log.flush()

    async def serve(self, port):
        server = await asyncio.start_server(self.client, "127.0.0.1", port, limit=MAX_BODY)
        return server, server.sockets[0].getsockname()[1]

    async def client(self, reader, writer):
        try:
            while await self.request(reader, writer):
                pass
        except (ConnectionError, asyncio.IncompleteReadError, asyncio.LimitOverrunError):
            pass
        finally:
            writer.close()

    async def request(self, reader, writer):
        head = (await reader.readuntil(b"\r\n\r\n")).decode("latin-1")
        method, target, _ = head.split("\r\n", 1)[0].split(" ")
        headers = {k.lower(): v.strip() for k, _, v in (line.partition(":") for line in head.split("\r\n")[1:]) if k}
        if "chunked" in headers.get("transfer-encoding", ""):
            raw = b""
            while size := int((await reader.readline()).split(b";")[0], 16):
                raw += await reader.readexactly(size)
                await reader.readline()
            await reader.readline()
        else:
            raw = await reader.readexactly(int(headers.get("content-length", 0)))
        path = target.split("?")[0]
        if method == "POST" and path == "/v1/messages":
            body = json.loads(raw)
            if self.bodies is not None:
                self.bodies.append((headers, body))
            await self.message(body, writer)
        elif path == "/v1/messages/count_tokens":
            self.reply(writer, 200, {"input_tokens": 100})
        else:
            self.write(e="other", t=ms(), path=path)
            self.reply(writer, 404, {"type": "error", "error": {"type": "not_found_error", "message": "not here"}})
        await writer.drain()
        return True

    def reply(self, writer, status, value):
        data = json.dumps(value).encode()
        writer.write(f"HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {len(data)}\r\n\r\n".encode() + data)

    async def message(self, body, writer):
        self.number += 1
        number, asked = self.number, ms()
        text, gap, tool = answer(body)
        about = {
            "id": f"msg_bench_{number}", "type": "message", "role": "assistant", "model": body.get("model"),
            "content": [], "stop_reason": None, "stop_sequence": None, "usage": {"input_tokens": 100, "output_tokens": 1},
        }
        stop = "tool_use" if tool else "end_turn"
        if not body.get("stream"):
            self.reply(writer, 200, {**about, "content": [{"type": "text", "text": "".join(text)}], "stop_reason": "end_turn"})
            self.write(e="request", n=number, t=asked, first=asked, last=ms(), pieces=len(text), tool=None, stream=False)
            return

        def send(kind, **value):
            data = f"event: {kind}\ndata: {json.dumps({'type': kind, **value})}\n\n".encode()
            writer.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")

        writer.write(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n")
        send("message_start", message=about)
        send("content_block_start", index=0, content_block={"type": "text", "text": ""})
        begin, first, late = ms(), None, 0.0
        try:
            for i, piece in enumerate(text):
                wait = begin + i * gap - ms()
                if wait > 0:
                    await asyncio.sleep(wait / 1000)
                now = ms()
                if first is None:
                    first = now
                    if len(text) > 2:
                        self.write(e="begin", n=number, t=now, round=plan(body)[1])
                late = max(late, now - begin - i * gap)
                send("content_block_delta", index=0, delta={"type": "text_delta", "text": piece})
                await writer.drain()
            last = ms()
            send("content_block_stop", index=0)
            if tool:
                send("content_block_start", index=1, content_block={"type": "tool_use", "id": f"toolu_bench_{number}", "name": tool[0], "input": {}})
                send("content_block_delta", index=1, delta={"type": "input_json_delta", "partial_json": json.dumps(tool[1])})
                send("content_block_stop", index=1)
            send("message_delta", delta={"stop_reason": stop, "stop_sequence": None}, usage={"output_tokens": len(text)})
            send("message_stop")
            writer.write(b"0\r\n\r\n")
            await writer.drain()
        except ConnectionError:
            self.write(e="cut", n=number, t=ms())
            raise
        self.write(e="request", n=number, t=asked, first=first, last=last, late=round(late, 1), pieces=len(text), tool=tool and tool[0], stream=True)


async def run(port, log):
    server, port = await Api(log).serve(port)
    print(json.dumps({"port": port}), flush=True)
    async with server:
        await server.serve_forever()


def main(args=None):
    p = argparse.ArgumentParser(description="The local stand-in for the Anthropic API.")
    p.add_argument("--port", type=int, default=0)
    p.add_argument("--log")
    o = p.parse_args(args)
    log = open(o.log, "a", encoding="utf-8") if o.log else None
    try:
        asyncio.run(run(o.port, log))
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
