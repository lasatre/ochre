"""Notices what a start leaves outside its folder: a list before, a list after, and the difference.

Only names are read, never what a file or folder of the user holds.
"""

import os
import winreg
from pathlib import Path

HKCU = winreg.HKEY_CURRENT_USER
KEYS = [
    r"Software\Microsoft\Windows\CurrentVersion\Run",
    r"Software\Microsoft\Windows\CurrentVersion\RunOnce",
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall",
    r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings",
    r"Software\Classes",
    r"Software\Classes\AppUserModelId",
    r"Software\Python\PythonCore",
    r"Software",
]


def _names(path):
    out = {}
    try:
        with winreg.OpenKey(HKCU, path) as key:
            children, values, _ = winreg.QueryInfoKey(key)
            out.update({f"HKCU\\{path}\\{winreg.EnumKey(key, i)}": "key" for i in range(children)})
            for i in range(values):
                name, value, _ = winreg.EnumValue(key, i)
                out[f"HKCU\\{path} : {name}"] = str(hash(str(value)))
    except OSError:
        pass
    return out


def look():
    """`{place: a mark of its content}`"""
    found = {}
    for path in KEYS:
        found.update(_names(path))
    with winreg.OpenKey(HKCU, "Environment") as key:
        for i in range(winreg.QueryInfoKey(key)[1]):
            name, value, _ = winreg.EnumValue(key, i)
            found[f"HKCU\\Environment : {name}"] = str(hash(str(value)))
    home = Path(os.path.expanduser("~"))
    folders = [home, home / "AppData/Local", home / "AppData/Roaming", home / "AppData/Local/Programs", home / "AppData/Roaming/Microsoft/Windows/Start Menu/Programs"]
    for folder in folders:
        if folder.is_dir():
            found.update({str(p): "there" for p in folder.iterdir()})
    return found


def changes(before, after):
    return [f"new: {k}" for k in sorted(after.keys() - before.keys())] + [f"gone: {k}" for k in sorted(before.keys() - after.keys())] + [
        f"changed: {k}" for k in sorted(before.keys() & after.keys()) if before[k] != after[k]
    ]
