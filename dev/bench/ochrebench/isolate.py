"""Environments for the measured apps: everything they write lands in one scratch folder.

The environment is built from a short list, not copied, so no token, agent session or T3 and Ochre
variable of the caller leaks in. PATH leaves out the user's own folders on purpose: `python` there may
be the Python install manager, which installs a Python for any new profile it is started with.
"""

import json
import os
import re
import shutil
import stat
from pathlib import Path

from . import helper

STAND_INS = ("python.exe", "python3.exe", "pythonw.exe", "py.exe", "pyw.exe", "pymanager.exe")
PASS = """SystemRoot windir SystemDrive ComSpec PATHEXT OS NUMBER_OF_PROCESSORS PROCESSOR_ARCHITECTURE
PROCESSOR_IDENTIFIER PROCESSOR_LEVEL PROCESSOR_REVISION ProgramData ProgramFiles ProgramFiles(x86)
ProgramW6432 CommonProgramFiles CommonProgramFiles(x86) CommonProgramW6432 USERNAME USERDOMAIN COMPUTERNAME
SESSIONNAME DriverData PUBLIC ALLUSERSPROFILE""".split()
WINDOW = {"x": 80, "y": 60, "width": 1280, "height": 800}  # the size Ochre opens with


class NotIsolated(SystemExit):
    pass


def real_profile():
    return Path(os.path.expanduser("~")).resolve()


def check_scratch(path):
    """Refuses a folder that is, holds or lies in a place where real data lives."""
    path = Path(path).resolve()
    home = real_profile()
    guarded = [home / ".t3", home / ".claude", home / ".codex", home / "AppData"]
    for real in guarded:
        if path == real or real in path.parents or path in real.parents:
            raise NotIsolated(f"{path} overlaps {real}, where real data lives; use a folder of its own")
    if len(path.parts) < 3:
        raise NotIsolated(f"{path} is too close to the drive's root")
    return path


def tool_path(extra=()):
    root = os.environ.get("SystemRoot", r"C:\Windows")
    dirs = [str(d) for d in extra] + [rf"{root}\System32", root, rf"{root}\System32\Wbem", rf"{root}\System32\WindowsPowerShell\v1.0"]
    git = shutil.which("git")
    if git:
        dirs.append(str(Path(git).parent))
    return ";".join(dirs)


def stand_ins(run):
    """A folder whose Python programs only print an error: first in PATH, so no alias is ever reached."""
    folder = Path(run).resolve() / "no-python"
    folder.mkdir(parents=True, exist_ok=True)
    for name in STAND_INS:
        if not (folder / name).exists():
            shutil.copy2(helper.program(), folder / name)
    return folder


def base_env(run, tools=()):
    run = check_scratch(run)
    user = run / "user"
    env = {k: os.environ[k] for k in PASS if k in os.environ}
    folders = {"USERPROFILE": user, "HOME": user, "APPDATA": user / "AppData/Roaming", "LOCALAPPDATA": user / "AppData/Local", "TEMP": run / "tmp", "TMP": run / "tmp"}
    for name, folder in folders.items():
        folder.mkdir(parents=True, exist_ok=True)
        env[name] = str(folder)
    env["HOMEDRIVE"], env["HOMEPATH"] = user.drive, str(user)[len(user.drive):]
    env["PATH"] = tool_path([stand_ins(run), *tools])
    # The install manager's own switch, should something put its folder back in front.
    env["PYTHON_MANAGER_AUTOMATIC_INSTALL"] = "false"
    # No credential prompt and no global git settings of the user.
    env.update(GIT_TERMINAL_PROMPT="0", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=str(user / ".gitconfig"), GCM_INTERACTIVE="never")
    return env


def claude_env(run, api_port):
    config = Path(run).resolve() / "claude"
    config.mkdir(parents=True, exist_ok=True)
    return {
        "ANTHROPIC_BASE_URL": f"http://127.0.0.1:{api_port}",
        "ANTHROPIC_API_KEY": "sk-ant-bench-not-a-key",
        "CLAUDE_CONFIG_DIR": str(config),
        "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1",
        "DISABLE_AUTOUPDATER": "1",
        "DISABLE_TELEMETRY": "1",
    }


def t3_env(run, api_port, tools=()):
    """T3's packaged app ignores T3CODE_DESKTOP_USER_DATA_DIR; its profile follows APPDATA."""
    env = {**base_env(run, tools), **claude_env(run, api_port)}
    home = Path(run).resolve() / "t3home"
    env.update(
        T3CODE_HOME=str(home),
        T3CODE_DISABLE_AUTO_UPDATE="1",
        T3CODE_TELEMETRY_ENABLED="false",
        DO_NOT_TRACK="1",
        OTEL_SDK_DISABLED="true",
        T3CODE_DESKTOP_APP_USER_MODEL_ID="bench.t3code",
    )
    return env


def ochre_env(run, api_port, tools=(), claude=None):
    env = {**base_env(run, tools), **claude_env(run, api_port)}
    env["OCHRE_HOME"] = str(Path(run).resolve() / "ochre")
    env["OCHRE_MODEL_MANIFEST_URL"] = "off"
    if claude:
        env["OCHRE_CLAUDE_BIN"] = str(claude)
    return env


def remove(folder, run):
    """Deletes one of the run's own folders. Git marks its objects read-only, which stops a plain delete."""
    folder = Path(folder)
    if check_scratch(run) not in folder.resolve().parents:
        raise NotIsolated(f"{folder} is not inside {run}; it was not deleted")

    def again(action, path, _):
        os.chmod(path, stat.S_IWRITE)
        action(path)

    if folder.exists():
        shutil.rmtree(folder, onexc=again)


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=1), encoding="utf-8")


def prepare_t3(run, claude=None):
    """The settings files a first start would otherwise make, written before it.

    `desktop-settings.json` and the marker keep the app from taking this for a fresh install: a fresh
    install puts its `t3` command on the user's PATH, in the registry, which no variable redirects.
    """
    state = Path(run).resolve() / "t3home" / "userdata"
    state.mkdir(parents=True, exist_ok=True)
    write_json(state / "desktop-settings.json", {"mainWindowBounds": WINDOW, "mainWindowMaximized": False, "serverExposureMode": "local-only"})
    (state / "cli-command-first-launch").write_text("", encoding="utf-8")
    write_json(state / "settings.json", {
        "sidebarAutoSettleAfterDays": None,
        "responseStreamingMode": "paragraph",
        "telemetryTier": "off",
        "enableProviderUpdateChecks": False,
        "textGenerationModelSelection": {"instanceId": "claudeAgent", "model": "claude-haiku-4-5"},
        "providers": {"claudeAgent": {"binaryPath": str(claude)} if claude else {}, "codex": {"enabled": False}},
    })
    return state


def prepare_ochre(run):
    """Settings before the import: Ochre would otherwise settle most made-up threads out of the list."""
    home = Path(run).resolve() / "ochre"
    write_json(home / "settings.json", {"auto_settle_after_days": None, "response_streaming": "paragraph", "provider_update_checks": False})
    return home


def assert_isolated(env, run):
    """The last check before a start: every folder variable points into `run`."""
    run = check_scratch(run)
    for name in ("USERPROFILE", "HOME", "APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "CLAUDE_CONFIG_DIR", "T3CODE_HOME", "OCHRE_HOME", "GIT_CONFIG_GLOBAL"):
        if name in env and run not in Path(env[name]).resolve().parents:
            raise NotIsolated(f"{name}={env[name]} is outside {run}")
    if not ("T3CODE_HOME" in env or "OCHRE_HOME" in env):
        raise NotIsolated("neither app's home is set")
    first = Path(env["PATH"].split(";")[0])
    if first != stand_ins(run) or not all((first / name).is_file() for name in STAND_INS):
        raise NotIsolated("the stand-ins for Python are not first in PATH")
    if re.search(r"WindowsApps|\\Python\\", env["PATH"], re.I):
        raise NotIsolated("PATH holds the Python install manager, which installs into a new profile")
    if not re.fullmatch(r"http://127\.0\.0\.1:\d+", env.get("ANTHROPIC_BASE_URL", "")):
        raise NotIsolated("ANTHROPIC_BASE_URL is not the local fake API")
    if "ANTHROPIC_AUTH_TOKEN" in env or "CLAUDE_CODE_OAUTH_TOKEN" in env:
        raise NotIsolated("a real Claude login is in the environment")
