"""A theme registry for `theme-search.json`, on loopback only: one extension, acme.dracula, with
two themes. Usage: open_vsx.py <address file>; the server's address is written there once it
listens, and it runs until it is killed."""

import hashlib
import io
import json
import sys
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

THEMES = [
    ("Dracula", "vs-dark", "dark", "#282a36", "#f8f8f2"),
    ("Dracula Light", "vs", "light", "#fffbeb", "#1f1f1f"),
]


def manifest():
    themes = [
        {"label": label, "uiTheme": base, "path": f"./themes/{file}.json"}
        for label, base, file, _, _ in THEMES
    ]
    return json.dumps(
        {
            "publisher": "acme",
            "name": "dracula",
            "version": "1.2.3",
            "license": "MIT",
            "contributes": {"themes": themes},
        }
    )


def package():
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as z:
        z.writestr("extension/package.json", manifest())
        for _, _, file, background, foreground in THEMES:
            colors = {
                "editor.background": background,
                "editor.foreground": foreground,
                "focusBorder": "#bd93f9",
                "button.background": "#6272a4",
            }
            text = json.dumps({"colors": colors, "tokenColors": []})
            z.writestr(f"extension/themes/{file}.json", text)
    return out.getvalue()


PACKAGE = package()


class Registry(BaseHTTPRequestHandler):
    def do_GET(self):
        base = f"http://127.0.0.1:{self.server.server_port}"
        files = f"{base}/files"
        answers = {
            "/api/-/search": json.dumps(
                {"extensions": [{"namespace": "acme", "name": "dracula"}]}
            ),
            "/api/acme/dracula": json.dumps(
                {
                    "namespace": "acme",
                    "name": "dracula",
                    "displayName": "Dracula by Acme",
                    "version": "1.2.3",
                    "license": "MIT",
                    "description": "A dark theme.",
                    "downloadCount": 1500,
                    "repository": "https://github.com/acme/dracula",
                    "files": {
                        "manifest": f"{files}/package.json",
                        "sha256": f"{files}/sha256",
                        "download": f"{files}/dracula.vsix",
                    },
                }
            ),
            "/files/package.json": manifest(),
            "/files/sha256": hashlib.sha256(PACKAGE).hexdigest() + "  dracula.vsix\n",
            "/files/dracula.vsix": PACKAGE,
        }
        body = answers.get(self.path.split("?")[0])
        self.send_response(404 if body is None else 200)
        body = (body or "").encode() if not isinstance(body, bytes) else body
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    do_HEAD = do_GET

    def log_message(self, *_):
        pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Registry)
with open(sys.argv[1], "w", encoding="utf-8", newline="\n") as f:
    f.write(f"http://127.0.0.1:{server.server_port}")
server.serve_forever()
