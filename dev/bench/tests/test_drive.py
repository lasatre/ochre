"""The parts of the drivers that need no window: the debugging port and the map."""

import base64
import json
import socket
import struct
import sys
import threading
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from ochrebench import cdp, drive, helper


class Port(threading.Thread):
    """A debugging port that answers `Runtime.evaluate` in two fragments, with an event in between."""

    def __init__(self, value):
        super().__init__(daemon=True)
        self.value, self.asked = value, []
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.port = self.listener.getsockname()[1]
        self.start()

    def run(self):
        c, _ = self.listener.accept()
        c.recv(4096)
        body = json.dumps([{"type": "page", "url": "devtools://x"}, {"type": "page", "url": "t3://app", "webSocketDebuggerUrl": f"ws://127.0.0.1:{self.port}/devtools/page/1"}])
        body = body.replace('{"type": "page", "url": "devtools://x"}, ', "")
        c.sendall(f"HTTP/1.1 200 OK\r\ncontent-length: {len(body)}\r\nconnection: close\r\n\r\n{body}".encode())
        c.close()
        c, _ = self.listener.accept()
        stream = c.makefile("rb")
        self.path = stream.readline().split()[1]
        while stream.readline().strip():
            pass
        c.sendall(b"HTTP/1.1 101 Switching Protocols\r\n\r\n")
        head = stream.read(2)
        n = head[1] & 127
        if n == 126:
            n = struct.unpack(">H", stream.read(2))[0]
        mask = stream.read(4)
        self.asked.append(json.loads(bytes(b ^ mask[i % 4] for i, b in enumerate(stream.read(n)))))
        event = b'{"method":"x"}'
        c.sendall(bytes([0x81, len(event)]) + event)
        answer = json.dumps({"id": 1, "result": {"result": {"value": self.value}}}).encode()
        for first, part in ((True, answer[:200]), (False, answer[200:])):
            c.sendall(bytes([0x01 if first else 0x80, 126]) + struct.pack(">H", len(part)) + part)


class FakeWindow:
    about = {"client": [100, 50, 1280, 860], "hwnd": 1}

    def __init__(self):
        self.panel, self.files = False, False

    def click(self, rect):
        if rect == [1100, 10, 28, 28]:
            self.panel, self.files = not self.panel, False
        elif rect == [900, 400, 200, 30]:
            self.files = True


def controls(window):
    out = [("Settings", (8, 760, 32, 32)), ("Search threads", (48, 47, 124, 18)), ("Toggle right panel", (1100, 10, 28, 28)), ("Message", (290, 757, 536, 18)),
           ("H0 harbor-00 57m Long history 000", (8, 77, 240, 60)), ("M0 meadow-02 2h Empty Palette 004", (8, 139, 240, 60))]
    if window.panel:
        out += [("Files", (900, 400, 200, 30)), ("Diff", (900, 440, 200, 30))]
    if window.files:
        out.append(("README.md", (900, 100, 200, 20)))
    return out


class Drivers(unittest.TestCase):
    def test_reads_controls_through_the_port(self):
        value = {"controls": [{"name": f"button {i}", "rect": [i, 2, 3, 4]} for i in range(30)], "inner": [1280, 820]}
        port = Port(value)
        page = cdp.Page(port.port, 5)
        found, inner = page.controls()
        self.assertEqual((len(found), found[7], inner), (30, ("button 7", (7, 2, 3, 4)), [1280, 820]))
        self.assertEqual(port.asked[0]["method"], "Runtime.evaluate")
        self.assertEqual(port.path, b"/devtools/page/1")

    def test_map(self):
        found = drive.make_map(FakeWindow(), controls, wait=lambda _: None)
        self.assertEqual({"settings", "search", "panel", "composer", "thread:000", "thread:004", "diff", "diff_in", "files", "file_in", "file", "sidebar", "content"}, set(found))
        self.assertEqual(found["thread:004"], [8, 139, 240, 60])
        self.assertEqual(found["content"], [249, 48, 1031, 709])

    def test_a_missing_control_is_left_out(self):
        found = drive.make_map(FakeWindow(), lambda w: [c for c in controls(w) if c[0] != "Diff"], wait=lambda _: None)
        self.assertNotIn("diff", found)

    def test_window_needs_the_switch(self):
        lines = helper.Lines(["window", "--pid", 1], quiet=True)
        self.assertEqual(lines.proc.wait(10), 2)
        lines.close()


if __name__ == "__main__":
    unittest.main()
