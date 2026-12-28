"""Just enough of the browser debugging protocol to ask T3's page where its controls are.

Only the mapping start uses it. The measured starts have no debugging port, so T3 runs as installed.
"""

import base64
import json
import os
import socket
import struct
import time
import urllib.request

FIND = r"""(() => {
  const visible = (e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && r.bottom > 0 && r.top < innerHeight; };
  const rect = (e) => { const r = e.getBoundingClientRect(), d = devicePixelRatio; return [r.x * d, r.y * d, r.width * d, r.height * d]; };
  const name = (e) => e.getAttribute("aria-label") || e.getAttribute("placeholder") || e.innerText || e.title || "";
  const out = [];
  // The file list lives in a shadow tree, which a plain query does not enter.
  const all = (root) => [...root.querySelectorAll("*")].flatMap((e) => (e.shadowRoot ? [e, ...all(e.shadowRoot)] : [e]));
  for (const e of all(document))
    if (e.matches('button, a, input, [role="button"], [role="tab"], [role="treeitem"], [data-sidebar-row], [contenteditable="true"]') && visible(e)) out.push({ name: e.isContentEditable ? "Message" : name(e).replace(/\s+/g, " ").trim(), rect: rect(e) });
  return { controls: out, inner: [innerWidth * devicePixelRatio, innerHeight * devicePixelRatio] };
})()"""


class Closed(RuntimeError):
    pass


class Page:
    def __init__(self, port, timeout=60):
        deadline = time.monotonic() + timeout
        while True:
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=3) as r:
                    pages = [p for p in json.load(r) if p["type"] == "page" and not p["url"].startswith("devtools:")]
                if pages:
                    break
            except OSError:
                pass
            if time.monotonic() > deadline:
                raise Closed(f"no page answered on port {port}")
            time.sleep(0.2)
        path = "/" + pages[0]["webSocketDebuggerUrl"].split("/", 3)[3]
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=20)
        key = base64.b64encode(os.urandom(16)).decode()
        self.socket.sendall(f"GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n".encode())
        self.stream = self.socket.makefile("rb")
        if b" 101 " not in self.stream.readline():
            raise Closed("the debugging port refused the connection")
        while self.stream.readline().strip():
            pass
        self.number = 0

    def _send(self, text):
        data, mask = text.encode(), os.urandom(4)
        n = len(data)
        head = bytes([0x81]) + (bytes([0x80 | n]) if n < 126 else bytes([0xFE]) + struct.pack(">H", n) if n < 65536 else bytes([0xFF]) + struct.pack(">Q", n))
        self.socket.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def _read(self):
        text = b""
        while True:
            head = self.stream.read(2)
            if len(head) < 2:
                raise Closed("the app closed the debugging port")
            n = head[1] & 0x7F
            if n == 126:
                n = struct.unpack(">H", self.stream.read(2))[0]
            elif n == 127:
                n = struct.unpack(">Q", self.stream.read(8))[0]
            data = self.stream.read(n)
            if head[0] & 0x0F == 8:
                raise Closed("the app closed the debugging port")
            if head[0] & 0x0F in (0, 1):
                text += data
                if head[0] & 0x80:
                    return json.loads(text)

    def call(self, method, **params):
        self.number += 1
        self._send(json.dumps({"id": self.number, "method": method, "params": params}))
        while True:
            answer = self._read()
            if answer.get("id") == self.number:
                if "error" in answer:
                    raise Closed(f"{method}: {answer['error'].get('message')}")
                return answer["result"]

    def controls(self):
        """`[(name, (x, y, w, h))]` in pixels of the page, and the page's size."""
        answer = self.call("Runtime.evaluate", expression=FIND, returnByValue=True)
        if "exceptionDetails" in answer:
            raise Closed(f"the page could not be read: {answer['exceptionDetails'].get('text')}")
        value = answer["result"]["value"]
        return [(c["name"], tuple(c["rect"])) for c in value["controls"]], value["inner"]

    def close(self):
        self.socket.close()
