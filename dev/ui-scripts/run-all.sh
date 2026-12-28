#!/usr/bin/env bash
# Runs every headless UI script that needs no extra seeding against a throwaway home and
# compares the element trees with a recorded baseline (Phase 7.3's equivalence oracle: the
# window must look the same whichever way it reaches the engine).
#
#   dev/ui-scripts/run-all.sh --record   write dev/ui-scripts/baseline/<script>.tree.json
#   dev/ui-scripts/run-all.sh --check    run again and diff (the default)
#   OCHRE_PARITY=ws dev/ui-scripts/run-all.sh --check   the same, the window attached to `ochre serve`
#
# Environment: OCHRE_TARGET (default D:/ochre-target/debug when it exists, else target/debug)
# holds ochre and the ochre-fake-* binaries; OCHRE_RUN_DIR is where the scratch home and
# the binary copies go (default: a new directory under $TEMP, removed at the end). A directory an
# earlier run left is emptied first, so every run starts from the same world.
# OCHRE_SUITE=<file> runs that file's list of scripts on the same homes instead (run-narrow.sh).
# OCHRE_SNAP=1 also draws each tree to <run dir>/out/<tag>.png, to look at.
# Only scripts that run on a home with one project and one thread are included; the rest need
# seeding of their own (see README.md). Snapshots are not kept: the trees are the oracle.
set -u
mode="${1:---check}"
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
. "$root/dev/platform.sh"
target="${OCHRE_TARGET:-}"
if [ -z "$target" ]; then
  if [ -d /d/ochre-target/debug ]; then target=/d/ochre-target/debug; else target="$root/target/debug"; fi
fi
# project-add types a path from the run dir and the tree holds the caret's column, so the run
# dir has a fixed name (and length) wherever there is room for it.
own_run=${OCHRE_RUN_DIR:+}
if [ -z "${OCHRE_RUN_DIR:-}" ] && [ -d /d/ochre-target ]; then OCHRE_RUN_DIR=/d/ochre-run; own_run=1; fi
if [ -z "${OCHRE_RUN_DIR:-}" ] && [ -z "$exe_suffix" ]; then OCHRE_RUN_DIR="${TMPDIR:-/tmp}/ochre-run"; own_run=1; fi
run="${OCHRE_RUN_DIR:-$(mktemp -d "${TEMP:-/tmp}/ochre-run-all.XXXXXX")}"
# Windows keeps a folder whose files a process still has open, and `rm` only complains: an owner
# that outlived an interrupted run keeps its home, the next run seeds that home a second time
# and every thread is there twice. So a folder that will not go ends the run.
clear_dir() {
  local tries=0
  while rm -rf "$@" 2>/dev/null; [ -n "$(ls -d "$@" 2>/dev/null)" ]; do
    tries=$((tries + 1))
    if [ $tries -ge 40 ]; then
      echo "cannot remove what an earlier run left: $*" >&2
      echo "processes that still run from $run (stop them by PID):" >&2
      processes_in "$run" >&2
      exit 1
    fi
    sleep 0.5
  done
}
fresh_copy() { clear_dir "$2"; cp -r "$1" "$2"; }
# Linux removes a folder under a running process, so an owner left behind is looked for first.
if [ -z "$exe_suffix" ] && [ -d "$run" ] && left="$(processes_in "$(cd "$run" && pwd -P)")" && [ -n "$left" ]; then
  printf 'processes still run from %s (stop them by PID):\n%s\n' "$run" "$left" >&2
  exit 1
fi
# Everything goes, or the scripts see an older world (a second thread in the same repo takes the
# branch ochre/fake-hello-2, and the card's branch row reads differently). Only in a directory
# this script made: the marker keeps it from ever emptying another.
if [ -f "$run/.run-all" ] || { [ -d "$run/home" ] && [ -d "$run/out" ] && [ -d "$run/bin" ]; }; then
  clear_dir "${run:?}"/*
fi
baseline="$here/${OCHRE_BASELINE:-baseline}"
mkdir -p "$run/bin" "$run/home" "$run/out" "$run/repo" "$baseline"
: > "$run/.run-all"
copy_programs "$target" "$run/bin"
exe="$run/bin/ochre$exe_suffix"
fake() { winpath "$run/bin/ochre-fake-$1$exe_suffix"; }
platform_iso "$run/bin"
[ -n "${OCHRE_SNAP:-}" ] || no_draw "$run/bin"
export OCHRE_HOME="$(winpath "$run/home")"
export OCHRE_CLAUDE_BIN="$(fake claude)" OCHRE_GH_BIN="$(fake gh)" OCHRE_GLAB_BIN="$(fake glab)"
# Models come from the built-in manifest: no run asks GitHub for a newer one.
export OCHRE_MODEL_MANIFEST_URL=off
export OCHRE_GT_BIN="$(fake gt)" OCHRE_AZ_BIN="$(fake az)" OCHRE_FAKE_WEBVIEW=ok
# Isolation: a headless run never reads this machine's agent data or finds its real CLIs
# (the OpenCode model catalog comes from the real `opencode` on PATH). Every home and config
# directory is a scratch one, PATH holds only the fakes and the system tools, and OpenCode is a
# fake ACP agent. Every ochre call below runs through `env "${iso[@]}"`.
# PowerShell keeps a cache in the profile's AppData/Local, or in the current folder without one.
mkdir -p "$run/iso/home/AppData/Local" "$run/iso/appdata" "$run/iso/localappdata" "$run/iso/xdg/data" "$run/iso/xdg/config" "$run/iso/xdg/cache" "$run/iso/xdg/state"
export OCHRE_OPENCODE_BIN="$(fake acp)"
# Terminals run a scripted shell (fixed banner and prompt), never this machine's PowerShell.
export OCHRE_TERMINAL_SHELL="$(fake shell)"
# The About page offers "Add to PATH" depending on this machine's PATH and registry.
export OCHRE_NO_CLI_PATH_ROW=1
# The snooze menu lists different rows at different hours; pin its clock (a Wednesday morning).
export OCHRE_UI_SNOOZE_NOW=2026-12-16T10:00
# A run that crosses midnight would read "yesterday at" on every message.
export OCHRE_UI_SAME_DAY=1
# A busy computer would show its own warning in the sidebar.
export OCHRE_DEBUG_PRESSURE=none
# This machine's own file manager never shows, and nothing a script presses opens a real window.
export OCHRE_FOLDER_HANDLER=explorer OCHRE_OPEN_DRY_RUN=1
# The model picker's default follows this variable; this machine's own must not reach the trees.
unset ANTHROPIC_MODEL
iso=("${iso_unset[@]}" USERPROFILE="$(winpath "$run/iso/home")" HOME="$(winpath "$run/iso/home")"
  APPDATA="$(winpath "$run/iso/appdata")" LOCALAPPDATA="$(winpath "$run/iso/localappdata")"
  XDG_DATA_HOME="$(winpath "$run/iso/xdg/data")" XDG_CONFIG_HOME="$(winpath "$run/iso/xdg/config")"
  XDG_CACHE_HOME="$(winpath "$run/iso/xdg/cache")" XDG_STATE_HOME="$(winpath "$run/iso/xdg/state")"
  PATH="$iso_path")

# One git project with two files and one thread, so every page has something to show.
(cd "$run/repo" && git init -q . && printf 'fn main() {}\n' > main.rs && printf '# todo\n' > todo.md &&
  git add . && git -c user.name=t -c user.email=t@t commit -qm init)
field() { grep -oE "\"$1\": *\"[0-9a-f-]{36}\"" | head -1 | grep -oE '[0-9a-f-]{36}'; }
project="$(env "${iso[@]}" "$exe" project create "$(winpath "$run/repo")" 2>/dev/null | field project_id)"
thread="$(env "${iso[@]}" "$exe" thread launch --project "$project" --wait "hello" 2>/dev/null | field thread_id)"
# The background owner those commands started keeps the home; stop exactly that process.
stop_owner() {
  if [ -f "$1/endpoint.json" ]; then
    # Only a process that is this run's own copy of the binary, and not before it is gone.
    kill_exe "$(endpoint_pid "$1")" "$exe"
    rm -f "$1/endpoint.json"
  fi
}
# An interrupted run must not leave an owner behind, nor the theme registry.
registry_pid=""
trap 'for home in "$run"/home*; do stop_owner "$home"; done; [ -n "$registry_pid" ] && kill "$registry_pid" 2>/dev/null' EXIT
trap 'exit 130' INT TERM
# The generated titles come a moment after a turn, and so does the checkpoint its changed-files row needs.
settle_home() { sleep 3; [ ! -f "$1/ochre.sqlite" ] || python3 -I "$here/seed/await_turns.py" "$(winpath "$1/ochre.sqlite")"; stop_owner "$1"; }
settle_home "$run/home"
# Starts the owner a ws-linked window attaches to, and waits until it answers.
serve_start() {
  local home="$1" tries=0
  rm -f "$home/endpoint.json"
  OCHRE_HOME="$(winpath "$home")" env "${iso[@]}" "$exe" serve >/dev/null 2>&1 &
  while [ ! -f "$home/endpoint.json" ] && [ $tries -lt 100 ]; do sleep 0.2; tries=$((tries + 1)); done
  sleep 0.5
}

# A second home for the pages that need scheduled tasks and workflow runs: Workflows on, one
# definition, one run that asks a question, and three tasks with fixed ids, times and token.
home2="$run/home2"
mkdir -p "$home2/workflows"
printf '{"workflows_enabled":true}' > "$home2/settings.json"
cp "$here/seed/greet.ts" "$home2/workflows/greet.ts"
project2="$(OCHRE_HOME="$(winpath "$home2")" env "${iso[@]}" "$exe" project create "$(winpath "$run/repo")" 2>/dev/null | field project_id)"
thread2="$(OCHRE_HOME="$(winpath "$home2")" env "${iso[@]}" "$exe" thread launch --project "$project2" --wait "hello" 2>/dev/null | field thread_id)"
two() { OCHRE_HOME="$(winpath "$home2")" env "${iso[@]}" "$exe" "$@" >/dev/null 2>&1; }
two workflow start my-workflow --key demo --input '{"name":"Ada"}'
two schedule add --project "$project2" --title "Daily review" --at 09:00 "Review the open pull requests"
two schedule add --project "$project2" --title "Hook" --webhook "Handle it"
two schedule add --project "$project2" --title "Later" --once 2030-01-01T09:00:00Z "Plan the year"
settle_home "$home2"
python3 -I "$here/seed/fix_tasks.py" "$(winpath "$home2/scheduled-tasks.json")"
run_key="$(OCHRE_HOME="$(winpath "$home2")" python3 -I -c "
import sqlite3, sys
c = sqlite3.connect(sys.argv[1])
print(c.execute('select id from runs order by created_at limit 1').fetchone()[0])" "$(winpath "$home2/workflows.sqlite")")"

# A third home for the image paths: a project that holds a PNG and an SVG, a thread in it and
# a plan proposed on a second thread (the request stays pending, so the plan card shows).
home3="$run/home3"; mkdir -p "$home3" "$run/repo-img"
cp "$here/seed/icon.png" "$here/seed/logo.svg" "$run/repo-img/"
(cd "$run/repo-img" && git init -q . && printf 'fn main() {}\n' > main.rs && git add . && git -c user.name=t -c user.email=t@t commit -qm init)
project3="$(OCHRE_HOME="$(winpath "$home3")" env "${iso[@]}" "$exe" project create "$(winpath "$run/repo-img")" 2>/dev/null | field project_id)"
thread3="$(OCHRE_HOME="$(winpath "$home3")" env "${iso[@]}" "$exe" thread launch --project "$project3" --wait "hello" 2>/dev/null | field thread_id)"
thread4="$(OCHRE_HOME="$(winpath "$home3")" env "${iso[@]}" "$exe" thread launch --project "$project3" --permission-mode plan "plan" 2>/dev/null | field thread_id)"
settle_home "$home3"
# The plan card's key holds the id of its item, which is new on every seed: find it once.
printf '{"events":[{"t":0.3,"type":"tap","key":"thread-%s"},{"t":4.0,"type":"mark","name":"plan"}]}' "$thread4" > "$run/out/plan-find.json"
OCHRE_HOME="$(winpath "$home3")" env "${iso[@]}" "$exe" ui --script "$(winpath "$run/out/plan-find.json")" --tree "$(winpath "$run/out/plan-find.tree.json")" \
  --at mark:plan --size 1280x800 >/dev/null 2>"$run/out/plan-find.err"
plan_actions="$(grep -oE '"key": *"[0-9a-f-]{36}-actions"' "$run/out/plan-find.tree.json" | head -1 | grep -oE '[0-9a-f-]{36}-actions')"

# A fourth home for projects that span several repositories: a plain folder `shop` with two
# Git folders (api, web), a t3.json with one script and a worktree layout, and a worktree thread
# (one worktree per repository). The layout is written after the thread and never approved, so its commands do not run.
home4="$run/home4"; mkdir -p "$home4" "$run/shop"
for r in api web; do
  mkdir -p "$run/shop/$r"
  (cd "$run/shop/$r" && git init -q -b main . && printf 'fn main() {}\n' > main.rs && git add . && git -c user.name=t -c user.email=t@t commit -qm init)
done
printf 'readme\n' > "$run/shop/README.md"
printf '{"scripts":[{"name":"test","command":"echo ran-test"}]}' > "$run/shop/t3.json"
project4="$(OCHRE_HOME="$(winpath "$home4")" env "${iso[@]}" "$exe" project create "$(winpath "$run/shop")" 2>/dev/null | field project_id)"
thread5="$(OCHRE_HOME="$(winpath "$home4")" env "${iso[@]}" "$exe" thread launch --project "$project4" --worktree --wait "hello" 2>/dev/null | field thread_id)"
settle_home "$home4"
# The layout comes after the thread: an unapproved layout refuses a worktree thread.
printf '{"scripts":[{"name":"test","command":"echo ran-test"}],"worktreeLayout":{"create":"echo laid-out","remove":"echo taken-down"}}' > "$run/shop/t3.json"

# A home for a plain project folder whose only repository is three folders down, with one thread.
home15="$run/home15"; mkdir -p "$home15" "$run/desk/code/apps/api"
(cd "$run/desk/code/apps/api" && git init -q -b main . && printf 'fn main() {}\n' > main.rs && git add . && git -c user.name=t -c user.email=t@t commit -qm init && git branch side)
printf 'readme\n' > "$run/desk/README.md"
project15="$(OCHRE_HOME="$(winpath "$home15")" env "${iso[@]}" "$exe" project create "$(winpath "$run/desk")" 2>/dev/null | field project_id)"
thread15="$(OCHRE_HOME="$(winpath "$home15")" env "${iso[@]}" "$exe" thread launch --project "$project15" --wait "hello" 2>/dev/null | field thread_id)"
settle_home "$home15"

# A fifth home for the pull request page: a project whose origin is github.com/o/r, three pull
# requests served by the fake gh (its state file is copied fresh before every run) and a saved
# review guide for #1.
home5="$run/home5"; mkdir -p "$home5/review-guides/github.com/o/r" "$run/repo-pr"
cp "$here/seed/pr-guide.json" "$home5/review-guides/github.com/o/r/1.json"
(cd "$run/repo-pr" && git init -q -b main . && printf 'hi\n' > readme.txt && git add . && git -c user.name=t -c user.email=t@t commit -qm init &&
  git remote add origin https://github.com/o/r.git && git config http.proxy http://127.0.0.1:9)
project5="$(OCHRE_HOME="$(winpath "$home5")" env "${iso[@]}" "$exe" project create "$(winpath "$run/repo-pr")" 2>/dev/null | field project_id)"
settle_home "$home5"

# A sixth home for the HTML and MCP app rows: one thread whose tool calls are an html_render and
# an MCP app (replayed by the fake Claude), with the two stored pages beside them. The row keys
# hold the items' ids, which are new on every seed: find them once.
home6="$run/home6"; mkdir -p "$home6/attachments"
cp "$here/seed/html-page.html" "$home6/attachments/demo-page-1.html"
cp "$here/seed/html-page.html" "$home6/attachments/weather-app-1.html"
project6="$(OCHRE_HOME="$(winpath "$home6")" env "${iso[@]}" "$exe" project create "$(winpath "$run/repo")" 2>/dev/null | field project_id)"
thread6="$(OCHRE_HOME="$(winpath "$home6")" env "${iso[@]}" "$exe" thread launch --project "$project6" --wait "replay-tools:$(winpath "$here/seed/html-replay.json")" 2>/dev/null | field thread_id)"
settle_home "$home6"
python3 -I "$here/seed/fix_app.py" "$(winpath "$home6/ochre.sqlite")"
printf '{"events":[{"t":0.3,"type":"tap","key":"thread-%s"},{"t":4.0,"type":"mark","name":"find"}]}' "$thread6" > "$run/out/rows-find.json"
OCHRE_HOME="$(winpath "$home6")" env "${iso[@]}" "$exe" ui --script "$(winpath "$run/out/rows-find.json")" --tree "$(winpath "$run/out/rows-find.tree.json")" \
  --at mark:find --size 1280x800 >/dev/null 2>"$run/out/rows-find.err"
row_items="$(grep -oE '"key": *"html-open-[0-9a-f-]{36}"' "$run/out/rows-find.tree.json" | grep -oE '[0-9a-f]{8}-[0-9a-f-]{27}' | awk '!seen[$0]++')"
html_item="$(echo "$row_items" | sed -n 1p)"; app_item="$(echo "$row_items" | sed -n 2p)"

# A seventh home for turns and approvals: a project (its own repository, since the fake writes
# files into it) with a thread whose first write was allowed (a checkpoint, then a second turn)
# and a supervised thread the approval script asks for a write (a pending request would not survive the owner's restart).
home7="$run/home7"; mkdir -p "$home7" "$run/repo-ck"
(cd "$run/repo-ck" && git init -q . && printf 'fn main() {}\n' > main.rs && git add . && git -c user.name=t -c user.email=t@t commit -qm init)
seven() { OCHRE_HOME="$(winpath "$home7")" env "${iso[@]}" "$exe" "$@" 2>/dev/null; }
project7="$(seven project create "$(winpath "$run/repo-ck")" | field project_id)"
thread7="$(seven thread launch --project "$project7" --permission-mode supervised --wait "write:a.txt=one" | field thread_id)"
request7="$(seven request list | field id)"
seven request allow "$request7" >/dev/null
seven thread wait "$thread7" >/dev/null
seven thread send "$thread7" "second message" >/dev/null
seven thread wait "$thread7" >/dev/null
thread7b="$(seven thread launch --project "$project7" --permission-mode supervised --wait "hello" | field thread_id)"
settle_home "$home7"
# The fork button's key holds the id of its item, which is new on every seed: find it once.
printf '{"events":[{"t":0.3,"type":"tap","key":"thread-%s"},{"t":4.0,"type":"mark","name":"find"}]}' "$thread7" > "$run/out/fork-find.json"
OCHRE_HOME="$(winpath "$home7")" env "${iso[@]}" "$exe" ui --script "$(winpath "$run/out/fork-find.json")" --tree "$(winpath "$run/out/fork-find.tree.json")" \
  --at mark:find --size 1280x800 >/dev/null 2>"$run/out/fork-find.err"
fork_key="$(grep -oE '"key": *"fork-[0-9a-f-]{36}"' "$run/out/fork-find.tree.json" | head -1 | grep -oE 'fork-[0-9a-f-]{36}')"

# An eighth home for the sidebar shelves and the composer: a project with a target thread, two
# pinned threads, a snoozed one, a settled one and a thread whose plan is ready (plan mode, idle).
# Files for the attach scripts sit beside the repository.
home8="$run/home8"; mkdir -p "$home8" "$run/repo-sh" "$run/files"
(cd "$run/repo-sh" && git init -q . && printf 'fn main() {}\n' > main.rs && git add . && git -c user.name=t -c user.email=t@t commit -qm init)
printf 'some notes\n' > "$run/files/notes.txt"; cp "$here/seed/icon.png" "$run/files/image.png"
eight() { OCHRE_HOME="$(winpath "$home8")" env "${iso[@]}" "$exe" "$@" 2>/dev/null; }
project8="$(eight project create "$(winpath "$run/repo-sh")" | field project_id)"
thread8="$(eight thread launch --project "$project8" --wait "hello" | field thread_id)"
for n in pin1 pin2 snooze settle; do
  t="$(eight thread launch --project "$project8" --wait "$n" | field thread_id)"
  case "$n" in
    pin*) eight thread shelve "$t" pin >/dev/null ;;
    snooze) eight thread shelve "$t" snooze --until 1893456000000 >/dev/null ;;
    settle) eight thread shelve "$t" settle >/dev/null ;;
  esac
done
plan8="$(eight thread launch --project "$project8" --permission-mode plan "plan" | field thread_id)"
eight thread wait "$plan8" >/dev/null
settle_home "$home8"
files_dir="$(slashpath "$run/files")"

# A ninth home for tasks and subagents: a thread that delegated a task (a child thread), a thread
# that ran a provider subagent, a supervised thread the delegating script asks for a write, a thread
# that runs a scheduled task (bound to it) and a second thread to leave unread. The ids of the children
# are found once from the sidebar.
home9="$run/home9"; mkdir -p "$home9" "$run/repo-dg"
(cd "$run/repo-dg" && git init -q . && printf 'fn main() {}\n' > main.rs && git add . && git -c user.name=t -c user.email=t@t commit -qm init)
nine() { OCHRE_HOME="$(winpath "$home9")" env "${iso[@]}" "$exe" "$@" 2>/dev/null; }
project9="$(nine project create "$(winpath "$run/repo-dg")" | field project_id)"
thread9="$(nine thread launch --project "$project9" --wait "delegate:look around the repository" | field thread_id)"
thread9s="$(nine thread launch --project "$project9" --wait "subagent" | field thread_id)"
thread9w="$(nine thread launch --project "$project9" --permission-mode supervised --wait "hello" | field thread_id)"
settle_home "$home9"
# The task rows' keys hold the ids of their items, which are new on every seed: find them once.
child_row() {
  printf '{"events":[{"t":0.3,"type":"tap","key":"thread-%s"},{"t":4.0,"type":"mark","name":"find"}]}' "$1" > "$run/out/child-find.json"
  OCHRE_HOME="$(winpath "$home9")" env "${iso[@]}" "$exe" ui --script "$(winpath "$run/out/child-find.json")" --tree "$(winpath "$run/out/child-find.tree.json")" \
    --at mark:find --size 1280x800 >/dev/null 2>"$run/out/child-find.err"
  grep -oE '"key": *"subagent-elapsed-[0-9a-f-]{36}"' "$run/out/child-find.tree.json" | head -1 | grep -oE '[0-9a-f]{8}-[0-9a-f-]{27}'
}
task_item="$(child_row "$thread9")"; sub_item="$(child_row "$thread9s")"

# A home of its own for what the timeline and the strip above the composer show of an agent's work:
# a finished thread with thoughts, long outputs and a failure, and one that is sent background work.
home14="$run/home14"; mkdir -p "$home14" "$run/repo-wl"
(cd "$run/repo-wl" && git init -q . && printf 'fn main() {}\n' > main.rs && git add . && git -c user.name=t -c user.email=t@t commit -qm init)
cp "$here/seed/work-log.json" "$run/work-log.json"; cp "$here/seed/background-work.json" "$run/background-work.json"
work() { OCHRE_HOME="$(winpath "$home14")" env "${iso[@]}" "$exe" "$@" 2>/dev/null; }
project14="$(work project create "$(winpath "$run/repo-wl")" | field project_id)"
thread14="$(work thread launch --project "$project14" --wait "replay-tools:$(winpath "$run/work-log.json")" | field thread_id)"
thread14b="$(work thread launch --project "$project14" --wait "hello" | field thread_id)"
settle_home "$home14"
read -r fold_item thought_item output_item < <(python3 -I "$here/seed/work_rows.py" "$(winpath "$home14/ochre.sqlite")" "$thread14" | tr -d '\r')
background_file="$(slashpath "$run/background-work.json")"

# A tenth home for the other code hosts: a project on codeberg.org and one on dev.azure.com, their
# hosts answered by the fake gt and az from `seed/`.
home10="$run/home10"; mkdir -p "$home10"
host_project() {
  mkdir -p "$run/$1"
  (cd "$run/$1" && git init -q -b main . && printf 'hi\n' > readme.txt && git add . && git -c user.name=t -c user.email=t@t commit -qm init &&
    git remote add origin "$2")
  OCHRE_HOME="$(winpath "$home10")" env "${iso[@]}" "$exe" project create "$(winpath "$run/$1")" 2>/dev/null | field project_id
}
project10="$(host_project repo-fj https://codeberg.org/o/r.git)"
host_project repo-az https://dev.azure.com/acme/proj/_git/web >/dev/null
settle_home "$home10"
# An eleventh home for thread groups and moving threads: two projects, a group g1 across both (one
# member settled), two loose threads and a pinned one, and a thread whose folder is gone.
home11="$run/home11"; mkdir -p "$home11" "$run/repo-ga" "$run/repo-gb" "$run/repo-gone"
printf '{"thread_groups_enabled":true}' > "$home11/settings.json"
for r in ga gb gone; do
  (cd "$run/repo-$r" && git init -q . && printf 'fn main() {}\n' > main.rs && git add . && git -c user.name=t -c user.email=t@t commit -qm init)
done
on11() { OCHRE_HOME="$(winpath "$home11")" env "${iso[@]}" "$exe" "$@" 2>/dev/null; }
project11="$(on11 project create "$(winpath "$run/repo-ga")" | field project_id)"
project11b="$(on11 project create "$(winpath "$run/repo-gb")" | field project_id)"
project11c="$(on11 project create "$(winpath "$run/repo-gone")" | field project_id)"
on11_thread() { on11 thread launch --project "$1" --wait "$2" | field thread_id; }
lost11="$(on11_thread "$project11c" lost)"
member11="$(on11_thread "$project11" first)"; other11="$(on11_thread "$project11b" second)"
settled11="$(on11_thread "$project11" old)"; pinned11="$(on11_thread "$project11" pinned)"
loose11="$(on11_thread "$project11b" loose)"
for t in "$member11" "$other11" "$settled11"; do
  on11 thread group "$t" --name "Login work" --id g1 --icon rocket --color violet >/dev/null
done
on11 thread shelve "$settled11" settle >/dev/null
on11 thread shelve "$pinned11" pin >/dev/null
settle_home "$home11"

# A twelfth home for pictures, clips and links: threads whose replayed replies and tool calls name
# files of the workspace and of a folder outside it (seed/media.py).
home12="$run/home12"; mkdir -p "$home12" "$run/repo-md" "$run/outside" "$run/media-lists"
printf 'fn main() {}\n' > "$run/repo-md/main.rs"
python3 -I "$here/seed/media.py" "$(winpath "$run/repo-md")" "$(winpath "$run/outside")" "$(winpath "$run/media-lists")"
(cd "$run/repo-md" && git init -q -b main . && git add . && git -c user.name=t -c user.email=t@t commit -qm init)
on12() { OCHRE_HOME="$(winpath "$home12")" env "${iso[@]}" "$exe" "$@" 2>/dev/null; }
project12="$(on12 project create "$(winpath "$run/repo-md")" | field project_id)"
media_thread() { on12 thread launch --project "$project12" --wait "replay-tools:$(winpath "$run/media-lists/$1.json")" | field thread_id; }
reply12="$(media_thread reply)"; tools12="$(media_thread tools)"; links12="$(media_thread links)"
settle_home "$home12"
mv "$run/repo-gone" "$run/repo-gone-away"
# On a stalled disk an owner starts too late for its command: a world with a hole in it proves nothing.
for seeded in project thread thread2 run_key thread3 thread4 plan_actions thread5 project5 html_item app_item fork_key thread7b plan8 task_item sub_item \
  thread9w fold_item thought_item output_item thread14b project10 lost11 member11 loose11 pinned11 reply12 tools12 links12; do
  [ -n "${!seeded:-}" ] || { echo "the homes were not seeded ($seeded is missing); run it again on a quieter machine" >&2; tail -qn 1 "$run"/out/*-find.err >&2; exit 1; }
done

fail=0
# run_script <script file> <home> <project> <thread>
run_script() {
  local script="$1" home="$2" project="$3" thread="$4" mark="${5:-}" name tag
  name="$(basename "$script" .json)"; tag="$name${mark:+@$mark}${tag_suffix:-}"
  # OCHRE_ONLY=<regex> runs only the scripts whose name matches (for iterating on one).
  if [ -n "${OCHRE_ONLY:-}" ] && ! [[ "$name" =~ $OCHRE_ONLY ]]; then return; fi
  sed "s/THREAD_KEY/thread-$thread/g; s/FOLD_ITEM/${fold_item:-none}/g; s/THOUGHT_ITEM/${thought_item:-none}/g; s/OUTPUT_ITEM/${output_item:-none}/g; s|BACKGROUND_FILE|$background_file|g; s/PROJECT_KEY/$project/g; s/PLAN_KEY/thread-${thread4:-none}/g; s/PLAN_ACTIONS/${plan_actions:-none}/g; s/RUN_KEY/workflow-run-$run_key/g; s/HTML_ITEM/${html_item:-none}/g; s/APP_ITEM/${app_item:-none}/g; s/FORK_KEY/${fork_key:-none}/g; s/PLAN8_KEY/thread-${plan8:-none}/g; s|FILES_DIR|${files_dir:-none}|g; s|PICK_DIR|$(dirname "${files_dir:-none}")/pick|g; s/TASK_ITEM/${task_item:-none}/g; s/SUB_ITEM/${sub_item:-none}/g; s/FAR_KEY/${far_key:-none}/g; s|PAIR_ADDRESS|${pair_address:-none}|g; s|PAIR_LINK|${pair_link:-none}|g" "$script" > "$run/out/$name.json"
  # Wait for the host's answers (git state) where the baseline shows them, not for the clock.
  python3 -I "$here/seed/await_keys.py" "$run/out/$name.json" "$baseline/$tag.tree.json" "$mark"
  # The scripts that send and then look at the timeline wait for the empty changed-files row.
  settle="keys"; case "$name" in attachments|clear-compact|new-thread|prompt-suggestion|thread) settle=1 ;; esac
  rm -f "$run/out/$tag.terms.raw.json"
  # T3 hides Git actions in the thread details by default; the baseline trees show them, so the
  # scratch homes turn them on (the Settings > Appearance trees show that switch).
  python3 -I -c '
import json, os, sys
p = sys.argv[1]
d = json.load(open(p, encoding="utf-8")) if os.path.exists(p) else {}
d.setdefault("appearance", {}).setdefault("thread_details_items", {})["gitActions"] = True
json.dump(d, open(p, "w", encoding="utf-8", newline="\n"))' "$(winpath "$home/settings.json")"
  # Under OCHRE_PARITY=ws the window is a client of an `ochre serve` on the same home (S32).
  [ "${OCHRE_PARITY:-}" = ws ] && serve_start "$home"
  OCHRE_UI_SETTLE_MARKS="$settle" OCHRE_UI_LINK="${OCHRE_PARITY:-local}" OCHRE_UI_TERMINAL_DUMP="$(winpath "$run/out/$tag.terms.raw.json")" OCHRE_HOME="$(winpath "$home")" env "${iso[@]}" "$exe" ui --script "$(winpath "$run/out/$name.json")" --tree "$(winpath "$run/out/$tag.tree.json")" \
    ${OCHRE_SNAP:+--snap "$(winpath "$run/out/$tag.png")"} ${mark:+--at mark:$mark} ${theme:+--theme $theme} --size "${size:-1280x800}" >/dev/null 2>"$run/out/$tag.err"
  [ "${OCHRE_PARITY:-}" = ws ] && stop_owner "$home"
  if [ ! -f "$run/out/$tag.tree.json" ]; then
    echo "SKIP  $tag ($(tail -1 "$run/out/$tag.err"))"
    # Every script of a suite can run: one that did not has found something.
    [ -n "${OCHRE_SUITE:-}" ] && fail=1
    return
  fi
  # Ids, clock times and sub-point layout jitter differ between runs.
  # The run directory's name differs on every run; JSON writes each backslash twice.
  rundir_json="$(winpath "$run" | sed 's/\\/\\\\\\\\/g')"
  rundir_slash="$(slashpath "$run")"
  sed -E "s|$rundir_json|RUNDIR|g; s|$rundir_slash|RUNDIR|g; s/$thread/THREAD/g; s/$project/PROJECT/g; s/wfr_[0-9a-f]+/RUN/g; s/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/UUID/g; s/(127\.0\.0\.[0-9]+|localhost):[0-9]{5}/\1:PORT/g; s/[0-9]{13}/MILLIS/g; s/[0-9]{1,2}:[0-9]{2}( [AP]M)?/CLOCK/g" \
    "$run/out/$tag.tree.json" | FOCUSLESS="$([ "$name" = workflows ] && echo 1)" SUITE="${OCHRE_SUITE:-}" python3 -c '
import os, re, sys
# Fractional layout values, memory sizes and relative times differ between runs; the tree:
# structure, keys, text and whole-point sizes are what is compared.
# Whatever the platform does to line ends, the trees are compared with LF.
text = re.sub(r"https?://[^ \"/]+", "URL", sys.stdin.buffer.read().decode("utf-8").replace("\r\n", "\n"))
# Which element the pointer is over, when it rests on the edge of two boxes, and whether an
# animation is mid-flight at the instant of the mark, are rounding and timing, not layout.
text = re.sub(r"\n( +)\"cursor\": \"[a-z-]+\",(?=\n\1\"fill\")", "", text)
text = re.sub(r"\n +\"(?:animating|moving)\": (?:true|false),?", "", text)
# The Workflows page fills in from the host a moment after it opens, and where the keyboard
# focus lands then depends on that moment.
if os.environ.get("FOCUSLESS"):
    text = re.sub(r",\n +\"states\": \[\n +\"focused\"\n +\]", "", text)
    text = re.sub(r"\"focus(Visible|ed)\": true", "\"focus\\1\": false", text)
text = re.sub(r"expires at [A-Z][a-z]{2} [0-9]{1,2}, 20[0-9]{2}", "expires at DATE", text)
text = re.sub(r"/pair#[A-Za-z0-9_-]+", "/pair#SECRET", text)
text = re.sub(r"(access-(?:revoke-)?grant)-[A-Za-z0-9_-]+", r"\1-ID", text)
text = re.sub(r"\b[0-9a-f]{32}\b", "HEX", text)
text = re.sub(r"ochre-[0-9a-f]{8}-[0-9a-zA-Z]{10,}", "ochre-WORKTREE", text)
text = re.sub(r"\b[0-9]{1,2}(?:st|nd|rd|th) [A-Z][a-z]+ 20[0-9]{2}", "DATE", text)
text = re.sub(r"[0-9.]+ ?ms\b|\bN ms\b", "AMOUNT", text)
text = re.sub(r"\"name\": \"[0-9]+\"", "\"name\": \"NUM\"", text)
text = re.sub(r"-?[0-9]+\.[0-9]+", "N", re.sub(r"[0-9.]+ ?[MKG]?B(/s)?\b|\b[0-9.]+[smhd]\b|\bnow\b", "AMOUNT", text))
# How long ago something was, in words (run-narrow.sh has German).
if os.environ.get("SUITE"):
    text = re.sub(r"\bjust AMOUNT\b|\bvor (?:[0-9]+|N) (?:Sek|Min|Std)\.|\bgerade eben\b", "AMOUNT ago", text)
    text = re.sub(r"\b[0-9]+ (?:Sek|Min|Std)\.|\bjetzt\b", "AMOUNT", text)
    text = re.sub(r"\bvor [0-9]+ T\.", "AMOUNT ago", text)
    text = re.sub(r"\b[0-9]{1,2}\. \w+ 20[0-9]{2}\b", "DATE", text)
# The newest Claude Code version comes from the network and moves on its own.
sys.stdout.buffer.write(re.sub(r"install N\.[0-9]+\.", "install VERSION.", text).encode("utf-8"))
' > "$run/out/$tag.norm.json"
  # Terminals: every screen the window drew last, cell for cell (the tree holds no cell text).
  if [ -f "$run/out/$tag.terms.raw.json" ]; then
    # The Welcome terminal's id ends in the time it was opened.
    sed -E 's/[0-9]{13}/MILLIS/g' "$run/out/$tag.terms.raw.json" > "$run/out/$tag.terms.json"
    tbase="$baseline/$tag.terms.json"
    if [ "$mode" = "--record" ]; then
      cp "$run/out/$tag.terms.json" "$tbase"; echo "RECORD $tag (terminals)"
    elif [ ! -f "$tbase" ]; then
      echo "NEW   $tag (terminals; no baseline; run with --record)"
    elif diff -q "$tbase" "$run/out/$tag.terms.json" >/dev/null; then
      echo "SAME  $tag (terminals)"
    else
      echo "DIFF  $tag (terminals)"; fail=1
    fi
  fi
  base="$baseline/$tag.tree.json"
  if [ "$mode" = "--record" ]; then
    cp "$run/out/$tag.norm.json" "$base"; echo "RECORD $tag"
  elif [ ! -f "$base" ]; then
    echo "NEW   $tag (no baseline; run with --record)"
  elif diff -q "$base" "$run/out/$tag.norm.json" >/dev/null ||
    diff -q <(python3 -I "$here/seed/steady.py" "$base" 2>/dev/null) <(python3 -I "$here/seed/steady.py" "$run/out/$tag.norm.json" 2>/dev/null) >/dev/null; then
    echo "SAME  $tag"
  else
    echo "DIFF  $tag"; fail=1
  fi
}
# A window that shows another machine: a copy of the seventh home, served on loopback. Both have
# made-up names, or the trees would hold this computer's.
named_copy() {
  fresh_copy "$1" "$2"
  python3 -I -c '
import json, os, sys
p = sys.argv[1]
d = json.load(open(p, encoding="utf-8")) if os.path.exists(p) else {}
d["environment_name"] = sys.argv[2]
json.dump(d, open(p, "w", encoding="utf-8", newline="\n"))' "$(winpath "$2/settings.json")" "$3"
}
machine_start() {
  named_copy "$home7" "$run/home7m" Garage; serve_start "$run/home7m"
  pair_address="http://127.0.0.1:$(grep -oE '"port": *[0-9]+' "$run/home7m/endpoint.json" | grep -oE '[0-9]+')"
}
new_pair_link() {
  pair_link="$(OCHRE_HOME="$(winpath "$run/home7m")" env "${iso[@]}" "$exe" pair --url "$pair_address" 2>/dev/null | grep -oE 'https?://[^ "]+/pair#[A-Za-z0-9_-]+' | head -1)"
}
# The eighth home, paired with that machine once, in `home8m`.
machine_pair() {
  named_copy "$home8" "$run/home8m" Workbench; new_pair_link
  sed "s|PAIR_ADDRESS|$pair_address|g; s|PAIR_LINK|$pair_link|g" "$here/machines-add.json" > "$run/out/pair-once.json"
  OCHRE_HOME="$(winpath "$run/home8m")" env "${iso[@]}" "$exe" ui --script "$(winpath "$run/out/pair-once.json")" --tree "$(winpath "$run/out/pair-once.tree.json")" --size 1280x800 >/dev/null 2>"$run/out/pair-once.err"
  # A row of that machine's thread is named after both.
  far_key="thread-$thread7@$(grep -oE '"key": *"[0-9a-f-]{36}"' "$run/home8m/machines.json" | grep -oE '[0-9a-f-]{36}' | head -1)"
  sed "s/FAR_KEY/$far_key/g" "$here/machines-switch.json" > "$run/out/pair-again.json"
  # Its threads are read and kept a moment after they came, for when it is away.
  for _ in 1 2 3; do
    ls "$run"/home8m/machines/*/offline/*.bin >/dev/null 2>&1 && break
    OCHRE_HOME="$(winpath "$run/home8m")" env "${iso[@]}" "$exe" ui --script "$(winpath "$run/out/pair-again.json")" --tree "$(winpath "$run/out/pair-once.tree.json")" --size 1280x800 >/dev/null 2>"$run/out/pair-once.err"
  done
  ls "$run"/home8m/machines/*/offline/*.bin >/dev/null 2>&1 || { echo "FAIL  the homes were not paired ($(tail -1 "$run/out/pair-once.err"))"; fail=1; }
}
if [ -n "${OCHRE_SUITE:-}" ]; then . "$OCHRE_SUITE"; exit $fail; fi
for script in "$here"/*.json; do
  name="$(basename "$script" .json)"
  # The ones that name an element of the seeded thread are filled in; those that need more
  # seeding than this home has are listed in the README and skipped here.
  # Process ids, timings and fresh pairing secrets make these two differ on every run.
  case "$name" in diagnostics-host|sharing-access) continue ;; esac
  case "$name" in open-in|open-in-buttons|open-in-settings) continue ;; esac
  # These need a home or a stand-in of their own, below.
  case "$name" in add-project|start-screen|start-import|start-sessions|forge-azure|forge-forgejo|network-access|palette-views|theme-search|machines-add|machines-ssh|machines-switch|machines-draft|machines-add-project|machines-one-project|machines-auto-balance|machines-away) continue ;; esac
  # These two run against the second home, below.
  case "$name" in app-menus|terminals|terminal-menu|terminal-io|auth-terminal|welcome-terminal|schedules|workflows|favicon-picker|image-file|save-plan|repositories-details|repositories-draft|repositories-settings|branch-repositories|nested-repository|actions|broadcast|branch-toolbar|pr-page|pr-page-edit|pr-artifacts|issues|pr-line-voice|pr-line-voice-clean|html-rows|mcp-app|reply-media|viewed-images|file-links|approval|revert|fork|side-chat|queue|shelves|sidebar-drag|plan-ready|prompt-suggestion|question-attachments|attachments|task-rows|subagent-rows|family-approval|thread-menu|diff-turns|thread-switch|recent-threads|stop-key|stream-turn|new-thread|project-add|project-remove|thread-groups|group-drag|folder-drop|move-thread|missing-folder|force-stop|mcp-import|mcp-switch|recent-searches|close-work|close-ended|big-thread|work-log|background-work|scroll-up) continue ;; esac
  if grep -qE 'PROJECT_ID|THREAD_ID|\{\{' "$script"; then continue; fi
  run_script "$script" "$run/home" "$project" "$thread"
done
# One tree per mark: a script's state at its end says little about the dialogs it opened.
for name in schedules workflows; do
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    run_script "$here/$name.json" "$home2" "$project2" "$thread2" "$mark"
  done
done
# "Open in" on copies of the main home whose settings hold added programs: every Windows has these,
# and one that is gone. `two` is Explorer and Notepad, `seven` fills the details card.
open_in_marks() {
  local name="$1" programs="$2" buttons="$3" mark; shift 3
  for mark in "$@"; do
    fresh_copy "$run/home" "$run/home1x"
    python3 -I "$here/seed/open_in.py" "$(winpath "$run/home1x/settings.json")" "$programs" "$buttons"
    run_script "$here/$name.json" "$run/home1x" "$project" "$thread" "$mark"
  done
}
theme=light
tag_suffix=.light open_in_marks open-in 3 off menu file
tag_suffix=.two open_in_marks open-in-buttons 1 on details
tag_suffix=.eight open_in_marks open-in-buttons 7 on details
tag_suffix=.light open_in_marks open-in-settings 3 on search list changed add edit remove
theme=dark
tag_suffix=.seven open_in_marks open-in-buttons 6 on details file
tag_suffix=.dark open_in_marks open-in-settings 3 on list add
unset theme
# The image paths run against the third home, as `thread3` and `project3` say.
for name in favicon-picker image-file save-plan; do
  [ -f "$here/$name.json" ] || continue
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    run_script "$here/$name.json" "$home3" "$project3" "$thread3" "$mark"
  done
done
# The repositories pages and the actions menu run against the fourth home; the branch toolbar
# on the main one (it needs a git project).
for name in repositories-details repositories-draft repositories-settings actions broadcast; do
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    # Each mark starts from the seeded state: imports and picks persist in the home.
    fresh_copy "$home4" "$run/home4x"
    run_script "$here/$name.json" "$run/home4x" "$project4" "$thread5" "$mark"
  done
done
# The branch controls of a folder with several repositories, and of one with a single repository
# deep inside. They switch branches, so the folders go back to `main` before each mark.
for name in branch-repositories nested-repository; do
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    for r in shop/api shop/web desk/code/apps/api; do
      git -C "$run/$r" switch -q main; git -C "$run/$r" branch -q -D new-idea 2>/dev/null
    done
    if [ "$name" = branch-repositories ]; then
      fresh_copy "$home4" "$run/home4x"
      run_script "$here/$name.json" "$run/home4x" "$project4" "$thread5" "$mark"
    else
      fresh_copy "$home15" "$run/home15x"
      run_script "$here/$name.json" "$run/home15x" "$project15" "$thread15" "$mark"
    fi
  done
done
# Terminals, each mark on a fresh copy of the main home (a run leaves layouts and histories in it).
for name in terminal-io terminals terminal-menu auth-terminal welcome-terminal; do
  for mark in $(grep -oE '"mark", *"name": *"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    fresh_copy "$run/home" "$run/home1x"
    run_script "$here/$name.json" "$run/home1x" "$project" "$thread" "$mark"
  done
done
for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/branch-toolbar.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
  run_script "$here/branch-toolbar.json" "$run/home" "$project" "$thread" "$mark"
done
# The pull request page and the issues page run against the fifth home; each mark gets a fresh copy of the fake's state.
for name in pr-page pr-page-edit pr-artifacts issues; do
  state="pr-gh"; [ "$name" = issues ] && state="issue-gh"
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    fresh_copy "$home5" "$run/home5x"
    cp "$here/seed/$state.json" "$run/gh-state.json"
    OCHRE_FAKE_GH_STATE="$(winpath "$run/gh-state.json")" run_script "$here/$name.json" "$run/home5x" "$project5" "$thread" "$mark"
  done
done
# Voice dictation in a diff line comment: the voice fake (a scripted microphone and a fixed
# sentence, never a real one) with the Local destination chosen, on the fifth home. The second
# script also turns transcript cleanup on, which asks the host's text generator (the fake Claude).
for name in pr-line-voice pr-line-voice-clean; do
  voice='{"kind":"local"}'; cleanup=false; [ "$name" = pr-line-voice-clean ] && cleanup=true
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    fresh_copy "$home5" "$run/home5x"
    printf '{"voice":{"destination":%s,"cleanup":%s}}' "$voice" "$cleanup" > "$run/home5x/settings.json"
    cp "$here/seed/pr-gh.json" "$run/gh-state.json"
    OCHRE_VOICE_FAKE=1 OCHRE_FAKE_GH_STATE="$(winpath "$run/gh-state.json")" run_script "$here/$name.json" "$run/home5x" "$project5" "$thread" "$mark"
  done
done
# The HTML and MCP app rows run against the sixth home, each mark from a fresh copy (the pictures they ask for are saved beside the pages).
for name in html-rows mcp-app; do
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    fresh_copy "$home6" "$run/home6x"
    run_script "$here/$name.json" "$run/home6x" "$project6" "$thread6" "$mark"
  done
done
# Pictures in replies and tool calls, and file links, run against the twelfth home.
for name in reply-media viewed-images file-links; do
  case "$name" in reply-media) t="$reply12" ;; viewed-images) t="$tools12" ;; *) t="$links12" ;; esac
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    fresh_copy "$home12" "$run/home12x"
    run_script "$here/$name.json" "$run/home12x" "$project12" "$t" "$mark"
  done
done
# Approvals, a revert from a message and a fork run against the seventh home, each mark from a fresh copy (they change the thread).
# approval answers the thread that waits; the others use the one with two turns.
# The first two read the repository's changes, which approval and revert write to, so they run first.
for name in thread-menu diff-turns approval revert fork side-chat; do
  t="$thread7"; [ "$name" = approval ] && t="$thread7b"
  for mark in $(grep -oE '"mark", *"name": *"[a-z-]+"|"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    fresh_copy "$home7" "$run/home7x"
    run_script "$here/$name.json" "$run/home7x" "$project7" "$t" "$mark"
  done
done
# The app's own menus, in both themes.
for theme in light dark; do
  tag_suffix=.$theme
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/app-menus.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    fresh_copy "$home7" "$run/home7x"
    run_script "$here/app-menus.json" "$run/home7x" "$project7" "$thread7" "$mark"
  done
done
unset theme tag_suffix
# Tasks and subagents run against the ninth home, each mark from a fresh copy (opening a child marks it seen).
# The parent is the thread that delegated or ran the subagent; the approval script asks a supervised thread to delegate a write.
for name in task-rows subagent-rows family-approval; do
  t="$thread9"; [ "$name" = subagent-rows ] && t="$thread9s"; [ "$name" = family-approval ] && t="$thread9w"
  for mark in $(grep -oE '"mark", *"name": *"[a-z-]+"|"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    fresh_copy "$home9" "$run/home9x"
    run_script "$here/$name.json" "$run/home9x" "$project9" "$t" "$mark"
  done
done
# The sidebar shelves and the composer run against the eighth home, each mark from a fresh copy
# (they pin, settle, send and attach). Prompt suggestions are on for the one script that shows them.
for name in queue shelves sidebar-drag plan-ready prompt-suggestion question-attachments attachments thread-switch recent-threads stop-key stream-turn new-thread project-add project-remove; do
  for mark in $(grep -oE '"mark","name":"[a-z-]+"' "$here/$name.json" | grep -oE '[a-z-]+"$' | tr -d '"'); do
    fresh_copy "$home8" "$run/home8x"
    [ "$name" = queue ] && printf '{"follow_up":"queue"}' > "$run/home8x/settings.json"
    [ "$name" = prompt-suggestion ] && printf '{"prompt_suggestions":true}' > "$run/home8x/settings.json"
    run_script "$here/$name.json" "$run/home8x" "$project8" "$thread8" "$mark"
  done
done
marks_of() { grep -oE '"mark", *"name": *"[a-z-]+"[,}]?' "$here/$1.json" | grep -v ',$' | grep -oE '"[a-z-]+"}?$' | tr -d '"}'; }
# An agent's work in the timeline, and what it left running.
for name in work-log background-work; do
  t="$thread14"; [ "$name" = background-work ] && t="$thread14b"
  for mark in $(marks_of "$name"); do
    fresh_copy "$home14" "$run/home14x"
    run_script "$here/$name.json" "$run/home14x" "$project14" "$t" "$mark"
  done
done
# The first project of an empty home, typed into the folder picker.
mkdir -p "$run/pick/folder"
for mark in $(marks_of add-project); do
  clear_dir "$run/home0x"; mkdir -p "$run/home0x"
  printf '{"onboarding_completed_at":"2026-12-01T00:00:00.000Z"}' > "$run/home0x/settings.json"
  run_script "$here/add-project.json" "$run/home0x" no-project no-thread "$mark"
done
# The start screen: no thread, and none, one or several projects. Its profile holds a made-up T3
# Code database and made-up Claude Code sessions; every home and profile is copied fresh.
if [[ "start-screen start-import start-sessions" =~ ${OCHRE_ONLY:-start} ]]; then
  python3 -I "$here/seed/newcomer.py" "$(winpath "$run/newcomer")" "$(winpath "$run/newcomer-work")"
  long="a-very-long-project-name-that-nobody-thought-about-in-a-list-of-projects"
  for home in 15 16; do
    names="garden-planner"
    [ $home = 16 ] && names="recipe-box old-experiment $long tiny-synth notes photo-sorter"
    mkdir -p "$run/homenew$home"
    for n in $names; do
      mkdir -p "$run/newcomer-work/$n"
      started="$(OCHRE_HOME="$(winpath "$run/homenew$home")" env "${iso[@]}" "$exe" project create "$(winpath "$run/newcomer-work/$n")" 2>/dev/null | field project_id)"
      [ "$n" = notes ] && notes16="$started"
    done
    stop_owner "$run/homenew$home"
  done
  rm -r "$run/newcomer-work/photo-sorter" # a project whose folder is gone
  iso_was=("${iso[@]}")
  iso+=(USERPROFILE="$(winpath "$run/newcomerx")" HOME="$(winpath "$run/newcomerx")")
  for name in start-import start-sessions start-screen; do
    for mark in $(marks_of "$name"); do
      clear_dir "$run/homestart" "$run/newcomerx"; mkdir -p "$run/homestart"
      cp -r "$run/newcomer" "$run/newcomerx"
      case "$name" in
        start-import) printf '{"onboarding_completed_at":"2026-12-01T00:00:00.000Z"}' > "$run/homestart/settings.json" ;;
        start-sessions) cp -r "$run/homenew15/." "$run/homestart" ;;
        start-screen) cp -r "$run/homenew16/." "$run/homestart" ;;
      esac
      run_script "$here/$name.json" "$run/homestart" "${notes16:-no-project}" no-thread "$mark"
    done
  done
  iso=("${iso_was[@]}")
fi
for mark in $(marks_of palette-views); do
  fresh_copy "$home8" "$run/home8x"
  run_script "$here/palette-views.json" "$run/home8x" "$project8" "$thread8" "$mark"
done
# The other hosts' pull requests. Git may ask such a remote for a branch: it gets a closed port,
# never the real host.
for name in forge-forgejo forge-azure; do
  for mark in $(marks_of "$name"); do
    fresh_copy "$home10" "$run/home10x"
    cp "$here/seed/forgejo-gt.json" "$run/gt-state.json"; cp "$here/seed/azure-az.json" "$run/az-state.json"
    OCHRE_FAKE_GT_STATE="$(winpath "$run/gt-state.json")" OCHRE_FAKE_AZ_STATE="$(winpath "$run/az-state.json")" \
      OCHRE_FJ_BIN="$(winpath "$run/bin/no-fj")" OCHRE_FJ_KEYS="$(winpath "$run/iso/no-fj-keys.json")" \
      GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.proxy GIT_CONFIG_VALUE_0=http://127.0.0.1:9 \
      run_script "$here/$name.json" "$run/home10x" "$project10" no-thread "$mark"
  done
done
# The theme search asks a registry on loopback.
python3 -I "$here/seed/open_vsx.py" "$(winpath "$run/registry")" & registry_pid=$!
for _ in $(seq 50); do [ -s "$run/registry" ] && break; sleep 0.2; done
for mark in $(marks_of theme-search); do
  fresh_copy "$home8" "$run/home8x"
  OCHRE_OPEN_VSX_URL="$(cat "$run/registry")" run_script "$here/theme-search.json" "$run/home8x" "$project8" "$thread8" "$mark"
done
kill "$registry_pid" 2>/dev/null; registry_pid=""
# Network access, only with a debug build: a release build does not know OCHRE_REACH_ADDRESSES and
# would listen on this machine's real addresses. Both addresses are loopback ones.
case "$target" in
  */debug)
    # `link` draws the QR code of a fresh secret, box by box.
    for mark in $(marks_of network-access | grep -v "^link$"); do
      fresh_copy "$home8" "$run/home8x"
      rm -f "$run"/bin/ochre-fake-{tailscale,cloudflared}.{state.json,calls.log}
      # As after `ochre auth insecure on`: the addresses are plain HTTP, and a link may use them.
      echo '{"allow_insecure_pairing":true}' > "$run/home8x/auth.json"
      OCHRE_TAILSCALE_BIN="$(fake tailscale)" OCHRE_CLOUDFLARED_BIN="$(fake cloudflared)" OCHRE_REACH_TRUST_ROUTES=1 \
        OCHRE_REACH_ADDRESSES=127.0.0.2,127.0.0.3 run_script "$here/network-access.json" "$run/home8x" "$project8" "$thread8" "$mark"
    done ;;
  *) echo "SKIP  network-access (needs a debug build)" ;;
esac
# Groups, moving a thread and a missing folder, each mark from a fresh copy of the eleventh home.
for name in thread-groups group-drag folder-drop move-thread missing-folder force-stop; do
  t="$loose11"; p="$project11"
  case "$name" in thread-groups) t="$member11" ;; missing-folder) t="$lost11" ;; esac
  for mark in $(marks_of "$name"); do
    fresh_copy "$home11" "$run/home11x"
    [ "$name" = folder-drop ] && printf '{"thread_groups_enabled":true,"boring_sidebar":true}' > "$run/home11x/settings.json"
    run_script "$here/$name.json" "$run/home11x" "$p" "$t" "$mark"
  done
done
# Closing the window while a turn runs. Over the WebSocket the owner is another process and lives
# on, so nothing is asked there: only the window that owns the engine is compared.
for name in close-work close-ended; do
  [ "${OCHRE_PARITY:-}" = ws ] && break
  for mark in $(marks_of "$name"); do
    fresh_copy "$home8" "$run/home8x"
    run_script "$here/$name.json" "$run/home8x" "$project8" "$thread8" "$mark"
  done
done
# Another machine: adding it, going there and back, and what is left of it while it is off. Over
# the WebSocket nothing differs. `OCHRE_ONLY` decides here too, as pairing takes a while.
if [ "${OCHRE_PARITY:-}" != ws ] && { [ -z "${OCHRE_ONLY:-}" ] || [[ machines-add =~ $OCHRE_ONLY ]]; }; then
  machine_start
  for mark in none refused added; do
    named_copy "$home8" "$run/home8x" Workbench; new_pair_link
    run_script "$here/machines-add.json" "$run/home8x" "$project8" "$thread8" "$mark"
  done
  machine_pair
  for name in machines-switch machines-draft machines-add-project machines-one-project machines-auto-balance; do
    # The same repository on both, or on this computer only; the other scripts see no remote.
    case "$name" in
      machines-add-project) git -C "$run/repo-sh" remote add origin https://git.test/Acme/Shop.git ;;
      machines-one-project) git -C "$run/repo-ck" remote add origin git@git.test:acme/shop.git ;;
    esac
    for mark in $(marks_of $name); do
      # Where a balanced draft goes depends on how busy this computer is.
      case "$mark" in ready|balanced*) continue ;; esac
      fresh_copy "$run/home8m" "$run/home8x"
      run_script "$here/$name.json" "$run/home8x" "$project8" "$thread8" "$mark"
    done
  done
  git -C "$run/repo-sh" remote remove origin
  git -C "$run/repo-ck" remote remove origin
  stop_owner "$run/home7m"
  for mark in $(marks_of machines-away); do
    fresh_copy "$run/home8m" "$run/home8x"
    run_script "$here/machines-away.json" "$run/home8x" "$project8" "$thread8" "$mark"
  done
fi
# The sidebar's recent searches, and adding an MCP server found in an agent's own config: made-up
# configs in a profile of their own, never this machine's.
agents="$run/iso-agents"; mkdir -p "$agents/.kiro/settings"
cp "$here/seed/agent-claude.json" "$agents/.claude.json"
cp "$here/seed/agent-kiro.json" "$agents/.kiro/settings/mcp.json"
plain_iso=("${iso[@]}")
for name in recent-searches mcp-import mcp-switch; do
  case "$name" in mcp-*) ;; *) false ;; esac && iso+=(USERPROFILE="$(winpath "$agents")" HOME="$(winpath "$agents")")
  for mark in $(marks_of "$name"); do
    fresh_copy "$home8" "$run/home8x"
    run_script "$here/$name.json" "$run/home8x" "$project8" "$thread8" "$mark"
  done
done
iso=("${plain_iso[@]}")
{ [ -z "${OCHRE_RUN_DIR:-}" ] || [ -n "$own_run" ]; } && clear_dir "$run"
exit $fail
