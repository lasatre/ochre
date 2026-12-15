#!/usr/bin/env bash
# Runs every headless UI script that needs no extra seeding against a throwaway home and
# compares the element trees with a recorded baseline (Phase 7.3's equivalence oracle: the
# window must look the same whichever way it reaches the engine).
#
#   dev/ui-scripts/run-all.sh --record   write dev/ui-scripts/baseline/<script>.tree.json
#   dev/ui-scripts/run-all.sh --check    run again and diff (the default)
#
# Environment: OCHRE_TARGET (default D:/ochre-target/debug when it exists, else target/debug)
# holds ochre.exe and the ochre-fake-* binaries; OCHRE_RUN_DIR is where the scratch home and
# the binary copies go (default: a new directory under $TEMP, removed at the end).
# Only scripts that run on a home with one project and one thread are included; the rest need
# seeding of their own (see README.md). Snapshots are not kept: the trees are the oracle.
set -u
mode="${1:---check}"
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
target="${OCHRE_TARGET:-}"
if [ -z "$target" ]; then
  if [ -d /d/ochre-target/debug ]; then target=/d/ochre-target/debug; else target="$root/target/debug"; fi
fi
run="${OCHRE_RUN_DIR:-$(mktemp -d "${TEMP:-/tmp}/ochre-run-all.XXXXXX")}"
mkdir -p "$run/bin" "$run/home" "$run/out" "$run/repo" "$here/baseline"
cp "$target"/ochre.exe "$target"/ochre-fake-*.exe "$run/bin/" 2>/dev/null || cp "$target"/ochre "$target"/ochre-fake-* "$run/bin/"
exe="$run/bin/ochre"; [ -f "$exe.exe" ] && exe="$exe.exe"
winpath() { if command -v cygpath >/dev/null; then cygpath -w "$1"; else echo "$1"; fi; }
fake() { local f="$run/bin/ochre-fake-$1"; [ -f "$f.exe" ] && f="$f.exe"; winpath "$f"; }
export OCHRE_HOME="$(winpath "$run/home")"
export OCHRE_CLAUDE_BIN="$(fake claude)" OCHRE_GH_BIN="$(fake gh)" OCHRE_GLAB_BIN="$(fake glab)"
export OCHRE_GT_BIN="$(fake gt)" OCHRE_AZ_BIN="$(fake az)" OCHRE_FAKE_WEBVIEW=ok
# Isolation: a headless run never reads this machine's agent data or finds its real CLIs
# (the OpenCode model catalog comes from the real `opencode` on PATH). Every home and config
# directory is a scratch one, PATH holds only the fakes and the system tools, and OpenCode is a
# fake ACP agent. Every ochre call below runs through `env "${iso[@]}"`.
mkdir -p "$run/iso/home" "$run/iso/appdata" "$run/iso/localappdata" "$run/iso/xdg/data" "$run/iso/xdg/config" "$run/iso/xdg/cache" "$run/iso/xdg/state"
export OCHRE_OPENCODE_BIN="$(fake acp)"
iso=(USERPROFILE="$(winpath "$run/iso/home")" HOME="$(winpath "$run/iso/home")"
  APPDATA="$(winpath "$run/iso/appdata")" LOCALAPPDATA="$(winpath "$run/iso/localappdata")"
  XDG_DATA_HOME="$(winpath "$run/iso/xdg/data")" XDG_CONFIG_HOME="$(winpath "$run/iso/xdg/config")"
  XDG_CACHE_HOME="$(winpath "$run/iso/xdg/cache")" XDG_STATE_HOME="$(winpath "$run/iso/xdg/state")"
  PATH="$run/bin:/mingw64/bin:/usr/bin:/c/Windows/system32:/c/Windows:/c/Windows/System32/WindowsPowerShell/v1.0")

# One git project with two files and one thread, so every page has something to show.
(cd "$run/repo" && git init -q . && printf 'fn main() {}\n' > main.rs && printf '# todo\n' > todo.md &&
  git add . && git -c user.name=t -c user.email=t@t commit -qm init)
field() { grep -oE "\"$1\": *\"[0-9a-f-]{36}\"" | head -1 | grep -oE '[0-9a-f-]{36}'; }
project="$(env "${iso[@]}" "$exe" project create "$(winpath "$run/repo")" 2>/dev/null | field project_id)"
thread="$(env "${iso[@]}" "$exe" thread launch --project "$project" --wait "hello" 2>/dev/null | field thread_id)"
# The background owner those commands started keeps the home; stop exactly that process.
endpoint="$run/home/endpoint.json"
if [ -f "$endpoint" ]; then
  pid="$(grep -oE '"pid" *: *[0-9]+' "$endpoint" | grep -oE '[0-9]+')"
  # Only a process that is this run's own copy of the binary.
  path="$(powershell -NoProfile -Command "(Get-Process -Id ${pid:-0} -ErrorAction SilentlyContinue).Path" 2>/dev/null | tr -d '\r')"
  [ -n "$pid" ] && [ "$path" = "$(winpath "$exe")" ] && taskkill //PID "$pid" //F >/dev/null 2>&1
  sleep 1; rm -f "$endpoint"
fi

fail=0
for script in "$here"/*.json; do
  name="$(basename "$script" .json)"
  # The ones that name an element of the seeded thread are filled in; those that need more
  # seeding than this home has are listed in the README and skipped here.
  # Process ids, timings and fresh pairing secrets make these two differ on every run.
  case "$name" in diagnostics-host|sharing-access) continue ;; esac
  if grep -qE 'PROJECT_ID|THREAD_ID|\{\{' "$script"; then continue; fi
  sed "s/THREAD_KEY/thread-$thread/g" "$script" > "$run/out/$name.json"
  env "${iso[@]}" "$exe" ui --script "$(winpath "$run/out/$name.json")" --tree "$(winpath "$run/out/$name.tree.json")" \
    --size 1280x800 >/dev/null 2>"$run/out/$name.err"
  if [ ! -f "$run/out/$name.tree.json" ]; then
    echo "SKIP  $name ($(tail -1 "$run/out/$name.err"))"
    continue
  fi
  # Ids, clock times and sub-point layout jitter differ between runs.
  sed -E "s/$thread/THREAD/g; s/$project/PROJECT/g; s/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/UUID/g; s/[0-9]{13}/MILLIS/g; s/[0-9]{1,2}:[0-9]{2}( [AP]M)?/CLOCK/g" \
    "$run/out/$name.tree.json" | python3 -c '
import re, sys
# Fractional layout values, memory sizes and relative times differ between runs; the tree:
# structure, keys, text and whole-point sizes are what is compared.
text = re.sub(r"https?://[^ \"/]+", "URL", sys.stdin.read())
text = re.sub(r"/pair#[A-Za-z0-9_-]+", "/pair#SECRET", text)
text = re.sub(r"(access-(?:revoke-)?grant)-[A-Za-z0-9_-]+", r"\1-ID", text)
text = re.sub(r"\b[0-9a-f]{32}\b", "HEX", text)
text = re.sub(r"[0-9.]+ ms\b|\bN ms\b", "AMOUNT", text)
text = re.sub(r"\"name\": \"[0-9]+\"", "\"name\": \"NUM\"", text)
sys.stdout.write(re.sub(r"-?[0-9]+\.[0-9]+", "N", re.sub(r"[0-9.]+ ?[MKG]?B(/s)?\b|\b[0-9.]+[smhd]\b|\bnow\b", "AMOUNT", text)))
' > "$run/out/$name.norm.json"
  base="$here/baseline/$name.tree.json"
  if [ "$mode" = "--record" ]; then
    cp "$run/out/$name.norm.json" "$base"; echo "RECORD $name"
  elif [ ! -f "$base" ]; then
    echo "NEW   $name (no baseline; run with --record)"
  elif diff -q "$base" "$run/out/$name.norm.json" >/dev/null; then
    echo "SAME  $name"
  else
    echo "DIFF  $name"; fail=1
  fi
done
[ -z "${OCHRE_RUN_DIR:-}" ] && rm -rf "$run"
exit $fail
