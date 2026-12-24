"""The benchmark that compares Ochre with T3 Code's desktop app. See ../README.md."""

import sys
from pathlib import Path

# The running interpreter, found once. The name `python` is never looked up again: it can be the install
# manager's alias, which installs a Python for every profile it does not know.
PYTHON = str(Path(sys.executable).resolve())
if "windowsapps" in PYTHON.lower():
    raise SystemExit("Start this with the real python.exe by its full path, not with the WindowsApps alias.")
