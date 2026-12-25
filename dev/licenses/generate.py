"""Writes crates/ochre-ui/assets/third-party-licenses.json: the notices of the crates the `ochre`
binary links (normal dependencies, on Windows or on Linux), read offline from Cargo's registry, plus T3
Code's MIT notice (Ochre ports its source and translations) and the toolkit's own asset notices.

    python dev/licenses/generate.py          (from the workspace root, after `cargo fetch`)
"""
import json
import os
import re
import subprocess
import sys

ROOT = os.getcwd()
LICENSE_FILE = re.compile(r"^(LICEN[CS]E|COPYING|NOTICE|UNLICENSE)([-_.].*)?$", re.I)
TARGETS = ("x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu")


def run(*args):
    return subprocess.run(args, capture_output=True, text=True, encoding="utf-8", check=True, cwd=ROOT).stdout


by_key, workspace, linked = {}, set(), set()
for target in TARGETS:
    meta = json.loads(run("cargo", "metadata", "--format-version", "1", "--offline", "--filter-platform", target))
    by_key.update({(p["name"], p["version"]): p for p in meta["packages"]})
    workspace.update(meta["workspace_members"])
    tree = run("cargo", "tree", "-p", "ochre", "--edges", "normal", "--prefix", "none",
               "--format", "{p}", "--offline", "--target", target)
    for line in tree.splitlines():
        m = re.match(r"^(\S+) v(\S+)", line)
        if m:
            linked.add((m.group(1), m.group(2)))

texts, index = [], {}


def text_id(text):
    text = text.replace("\r\n", "\n").strip("\n")
    if text not in index:
        index[text] = len(texts)
        texts.append(text)
    return index[text]


def read(path):
    with open(path, "rb") as f:
        return f.read().decode("utf-8", "replace")


entries = []
for key in sorted(linked):
    package = by_key.get(key)
    if package is None or package["id"] in workspace:
        continue
    folder = os.path.dirname(package["manifest_path"])
    files = sorted(n for n in os.listdir(folder) if LICENSE_FILE.match(n) and os.path.isfile(os.path.join(folder, n)))
    if package.get("license_file"):
        extra = os.path.relpath(os.path.join(folder, package["license_file"]), folder)
        if extra not in files and os.path.isfile(os.path.join(folder, extra)):
            files.append(extra)
    ids = [text_id(f"{name}\n\n{read(os.path.join(folder, name))}") if len(files) > 1 else text_id(read(os.path.join(folder, name)))
           for name in files]
    entries.append({
        "name": key[0],
        "version": key[1],
        "license": package.get("license") or "See the license file",
        "source": package.get("repository") or package.get("homepage") or "",
        "texts": ids,
    })

t3 = read(os.path.join(ROOT, "crates/ochre-i18n/i18n/T3-LICENSE.txt"))
t3 = t3[t3.index("MIT License"):]
entries.insert(0, {
    "name": "T3 Code",
    "version": "",
    "license": "MIT",
    "source": "https://github.com/pingdotgg/t3code",
    "texts": [text_id("Ochre ports T3 Code's behavior, wording and translations.\n\n" + t3)],
})
entries.insert(1, {
    "name": "emojibase-data",
    "version": "18.0.0",
    "license": "MIT",
    "source": "https://github.com/milesj/emojibase",
    "texts": [text_id(read(os.path.join(ROOT, "crates/ochre-ui/assets/emojibase-LICENSE.txt")))],
})
rune_notice = os.path.expanduser(
    "~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/95ec635/THIRD_PARTY_NOTICES.md")
if os.path.isfile(rune_notice):
    entries.insert(1, {
        "name": "Rune toolkit assets",
        "version": "",
        "license": "OFL-1.1, MIT, BSD-3-Clause",
        "source": "https://github.com/anomalyco/rune",
        "texts": [text_id(read(rune_notice))],
    })

out = os.path.join(ROOT, "crates/ochre-ui/assets/third-party-licenses.json")
with open(out, "w", encoding="utf-8", newline="\n") as f:
    json.dump({"texts": texts, "entries": entries}, f, ensure_ascii=False, separators=(",", ":"))
    f.write("\n")
print(f"{len(entries)} notices, {len(texts)} distinct texts, {os.path.getsize(out)} bytes", file=sys.stderr)
