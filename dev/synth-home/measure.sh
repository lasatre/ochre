#!/usr/bin/env bash
# Start-up of the window on a large synthetic home, per link (Phase 7.3, S33).
#
#   cargo build -p ochre --bins && cargo build -p ochre-engine --example synth_home
#   synth_home <dir> 40 2000 100          # 40 projects, 2,000 threads, 100 items each
#   dev/synth-home/measure.sh <dir> [runs]    # prints the OCHRE_UI_TRACE lines of every run
#
# `local`: the window owns the home (in-process link). `ws`: an `ochre serve` owns it and the
# window attaches over the WebSocket. Each run is a headless `ochre ui --tree` on a script that
# only waits, so the stage times are those of start-up. The home is used in place (the owner
# commits a little to it); delete <dir> when done. Scratch binaries and the isolated profile
# dirs live under <dir>/run. Debug builds unless OCHRE_TARGET points elsewhere.
set -u
dir="$(cd "$1" && pwd)"; runs="${2:-3}"
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/../platform.sh"
target="${OCHRE_TARGET:-/d/ochre-target/debug}"
[ -n "${OCHRE_TARGET:-}" ] || [ -d "$target" ] || target="$here/../../target/debug"
run="$dir/run"; mkdir -p "$run/bin" "$run/out" "$run/iso/home" "$run/iso/appdata" "$run/iso/localappdata"
copy_programs "$target" "$run/bin"
exe="$run/bin/ochre$exe_suffix"
platform_iso "$run/bin"
export OCHRE_MODEL_MANIFEST_URL=off OCHRE_HOME="$(winpath "$dir/home")" OCHRE_CLAUDE_BIN="$(winpath "$run/bin/ochre-fake-claude$exe_suffix")"
export OCHRE_GH_BIN="$(winpath "$run/bin/ochre-fake-gh$exe_suffix")" OCHRE_GLAB_BIN="$(winpath "$run/bin/ochre-fake-glab$exe_suffix")"
export OCHRE_GT_BIN="$(winpath "$run/bin/ochre-fake-gt$exe_suffix")" OCHRE_AZ_BIN="$(winpath "$run/bin/ochre-fake-az$exe_suffix")"
export OCHRE_OPENCODE_BIN="$(winpath "$run/bin/ochre-fake-acp$exe_suffix")" OCHRE_FAKE_WEBVIEW=ok OCHRE_NO_CLI_PATH_ROW=1
iso=("${iso_unset[@]}" USERPROFILE="$(winpath "$run/iso/home")" HOME="$(winpath "$run/iso/home")"
  APPDATA="$(winpath "$run/iso/appdata")" LOCALAPPDATA="$(winpath "$run/iso/localappdata")"
  PATH="$iso_path")
printf '{"events":[{"t":0.5,"type":"mark","name":"end"}]}' > "$run/out/idle.json"

# Stops the owner this script started: the PID in endpoint.json, only when it is our copy.
stop_owner() { kill_exe "$(endpoint_pid "$dir/home")" "$exe"; sleep 1; rm -f "$dir/home/endpoint.json"; }
owner_rss() { pid_rss "$(endpoint_pid "$dir/home")"; }
window() {
  local label="$1" mode="$2" out="$run/out/$1.trace"
  OCHRE_UI_TRACE=1 OCHRE_UI_LINK="$mode" env "${iso[@]}" timeout 600 "$exe" ui --script "$(winpath "$run/out/idle.json")" \
    --tree "$(winpath "$run/out/$label.tree.json")" --at mark:end --size 1280x800 2> "$out" >/dev/null
  echo "--- $label"; grep OCHRE_TRACE "$out"
}

stop_owner
for n in $(seq 1 "$runs"); do
  window "local-$n" local
done
rm -f "$dir/home/endpoint.json"
OCHRE_HOME="$(winpath "$dir/home")" env "${iso[@]}" "$exe" serve >/dev/null 2>&1 &
tries=0; while [ ! -f "$dir/home/endpoint.json" ] && [ $tries -lt 600 ]; do sleep 0.5; tries=$((tries + 1)); done
sleep 1
echo "owner rss before windows: $(owner_rss)"
for n in $(seq 1 "$runs"); do
  window "ws-$n" ws
done
echo "owner rss after windows: $(owner_rss)"
stop_owner
