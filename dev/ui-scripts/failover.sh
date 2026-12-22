#!/usr/bin/env bash
# The window when its owner dies (Phase 7.3, S34): three runs on a throwaway home, each with an
# `ochre serve` that this script kills while a headless window is attached to it.
#
#   A  auto: the window shows the connection band, takes the home over (this process becomes the
#      owner) and carries on over the in-process link; the band is gone and the home answers the CLI.
#   B  ws ("always remote"): the band stays up, and when `ochre serve` comes back the window
#      reconnects to it; the band is gone.
#   C  ws, the owner never returns: the tree taken while it is down holds the band.
#
# No run may panic. Only the PIDs this script starts or reads from the scratch home's
# endpoint.json (after checking the exe path) are ever killed. Takes about two minutes.
set -u
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
target="${OCHRE_TARGET:-/d/ochre-target/debug}"
run="${OCHRE_FAILOVER_DIR:-/d/ochre-failover}"
rm -rf "$run"
[ ! -e "$run" ] || { echo "cannot remove $run: a process of an earlier run still uses it" >&2; exit 1; }
mkdir -p "$run/bin" "$run/out" "$run/repo" "$run/iso/home" "$run/iso/appdata" "$run/iso/localappdata"
cp "$target"/ochre.exe "$target"/ochre-fake-*.exe "$run/bin/"
winpath() { cygpath -w "$1"; }
exe="$run/bin/ochre.exe"
export OCHRE_CLAUDE_BIN="$(winpath "$run/bin/ochre-fake-claude.exe")" OCHRE_GH_BIN="$(winpath "$run/bin/ochre-fake-gh.exe")"
export OCHRE_GLAB_BIN="$(winpath "$run/bin/ochre-fake-glab.exe")" OCHRE_GT_BIN="$(winpath "$run/bin/ochre-fake-gt.exe")"
export OCHRE_AZ_BIN="$(winpath "$run/bin/ochre-fake-az.exe")" OCHRE_OPENCODE_BIN="$(winpath "$run/bin/ochre-fake-acp.exe")"
export OCHRE_FAKE_WEBVIEW=ok OCHRE_NO_CLI_PATH_ROW=1 OCHRE_MODEL_MANIFEST_URL=off
iso=(USERPROFILE="$(winpath "$run/iso/home")" HOME="$(winpath "$run/iso/home")"
  APPDATA="$(winpath "$run/iso/appdata")" LOCALAPPDATA="$(winpath "$run/iso/localappdata")"
  PATH="$run/bin:/usr/bin:/c/Windows/system32:/c/Windows:/c/Windows/System32/WindowsPowerShell/v1.0")
home="$run/home"; mkdir -p "$home"
export OCHRE_HOME="$(winpath "$home")"
fail=0
check() { if eval "$2"; then echo "ok    $1"; else echo "FAIL  $1"; fail=1; fi; }

endpoint_pid() { grep -oE '"pid" *: *[0-9]+' "$home/endpoint.json" 2>/dev/null | grep -oE '[0-9]+'; }
# Kills the owner of the scratch home, only when it runs this run's copy of the binary.
stop_owner() {
  local pid path
  pid="$(endpoint_pid)"; [ -n "$pid" ] || return 0
  path="$(powershell -NoProfile -Command "(Get-Process -Id $pid -ErrorAction SilentlyContinue).Path" 2>/dev/null | tr -d '\r')"
  if [ "$path" = "$(winpath "$exe")" ]; then taskkill //PID "$pid" //F >/dev/null 2>&1; fi
  sleep 1; rm -f "$home/endpoint.json"
}
# Kills the owner like a crash would: its endpoint.json stays behind.
kill_owner() {
  local pid path
  pid="$(endpoint_pid)"; [ -n "$pid" ] || return 0
  path="$(powershell -NoProfile -Command "(Get-Process -Id $pid -ErrorAction SilentlyContinue).Path" 2>/dev/null | tr -d '\r')"
  if [ "$path" = "$(winpath "$exe")" ]; then taskkill //PID "$pid" //F >/dev/null 2>&1; fi
}
cli() { env "${iso[@]}" "$exe" "$@"; }
serve_start() {
  local tries=0
  rm -f "$home/endpoint.json"
  env "${iso[@]}" "$exe" serve >/dev/null 2>&1 &
  while [ ! -f "$home/endpoint.json" ] && [ $tries -lt 100 ]; do sleep 0.2; tries=$((tries + 1)); done
  sleep 0.5
}
waitfor() { # waitfor <seconds> <command>
  local n=0; while ! eval "$2" && [ $n -lt $(( $1 * 5 )) ]; do sleep 0.2; n=$((n + 1)); done; eval "$2"
}

(cd "$run/repo" && git init -q . && printf 'fn main() {}\n' > main.rs && git add . && git -c user.name=t -c user.email=t@t commit -qm init)
field() { grep -oE "\"$1\": *\"[0-9a-f-]{36}\"" | head -1 | grep -oE '[0-9a-f-]{36}'; }
project="$(env "${iso[@]}" "$exe" project create "$(winpath "$run/repo")" 2>/dev/null | field project_id)"
thread="$(env "${iso[@]}" "$exe" thread launch --project "$project" --wait "hello" 2>/dev/null | field thread_id)"
stop_owner

# The headless clock runs a third as fast as the wall's while a window idles, so the hold at the
# end of A and B (90 s of script time, about 30 s of wall time) outlasts the outage and the recovery.
printf '{"events":[{"t":0.3,"type":"tap","key":"thread-%s"},{"t":0.5,"type":"mark","name":"ready"},{"t":90,"type":"mark","name":"end"}]}' "$thread" > "$run/out/hold.json"
printf '{"events":[{"t":0.3,"type":"tap","key":"thread-%s"},{"t":0.5,"type":"mark","name":"ready"},{"t":0.6,"type":"mark","name":"offline","key":"connection-band","wait_s":60}]}' "$thread" > "$run/out/down.json"

# window <name> <link> <script> <mark>: starts the window in the background; its stderr is out/<name>.err.
window() {
  OCHRE_UI_TRACE=1 OCHRE_UI_LINK="$2" env "${iso[@]}" "$exe" ui --script "$(winpath "$run/out/$3.json")" \
    --tree "$(winpath "$run/out/$1.tree.json")" --at "mark:$4" --size 1280x800 2> "$run/out/$1.err" >/dev/null &
  win=$!
}
traced() { grep -q "$2" "$run/out/$1.err" 2>/dev/null; }

echo "== A: auto, the window takes the home over"
serve_start; old="$(endpoint_pid)"
window A auto hold end
check "A: window is up" "waitfor 60 \"traced A 'stage=first-view'\""
sleep 1; kill_owner
check "A: offline state reached" "waitfor 30 \"traced A 'connection Reconnecting'\""
check "A: the window became the owner" "waitfor 40 '[ -n \"\$(endpoint_pid)\" ] && [ \"\$(endpoint_pid)\" != \"$old\" ]'"
check "A: the band was shown" "waitfor 5 \"traced A 'stage=band shown'\""
check "A: the link is up again" "waitfor 10 '[ \$(grep -c \"connection Connected\" $run/out/A.err) -ge 2 ]'"
check "A: the new owner answers the CLI" "cli project list 2>/dev/null | grep -q repo"
wait "$win"
check "A: the band went away" "traced A 'stage=band hidden'"
check "A: no panic" "! grep -q panicked $run/out/A.err"
check "A: the band is gone at the end" "[ -f $run/out/A.tree.json ] && ! grep -q connection-band $run/out/A.tree.json"
stop_owner

echo "== B: ws, the owner comes back"
serve_start; old="$(endpoint_pid)"
window B ws hold end
check "B: window is up" "waitfor 60 \"traced B 'stage=first-view'\""
sleep 1; kill_owner
check "B: offline state reached" "waitfor 30 \"traced B 'connection Reconnecting'\""
sleep 4
check "B: the window did not take over" "[ \"\$(endpoint_pid)\" = \"$old\" ] || [ -z \"\$(endpoint_pid)\" ]"
rm -f "$home/endpoint.json"; serve_start
check "B: reconnected to the restarted owner" "waitfor 40 '[ \$(grep -c \"connection Connected\" $run/out/B.err) -ge 2 ]'"
wait "$win"
check "B: the band was shown and went away" "traced B 'stage=band shown' && traced B 'stage=band hidden'"
check "B: no panic" "! grep -q panicked $run/out/B.err"
check "B: the band is gone at the end" "[ -f $run/out/B.tree.json ] && ! grep -q connection-band $run/out/B.tree.json"
stop_owner

echo "== C: ws, the owner stays away"
serve_start; old="$(endpoint_pid)"
window C ws down offline
check "C: window is up" "waitfor 60 \"traced C 'stage=first-view'\""
sleep 1; kill_owner
wait "$win"
check "C: no panic" "! grep -q panicked $run/out/C.err"
check "C: the tree taken while down holds the band" "[ -f $run/out/C.tree.json ] && grep -q connection-band $run/out/C.tree.json"
stop_owner

[ -n "${OCHRE_FAILOVER_KEEP:-}" ] || rm -rf "$run"
exit $fail
