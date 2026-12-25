#!/usr/bin/env bash
# Runs dev/web/smoke.mjs against a scratch owner. Needs a debug build (target/debug or
# D:/ochre-target/debug), a web folder (dev/web-build.sh), Chromium and playwright-core:
#   CHROMIUM_PATH       a Chromium (Playwright's chromium-NNNN/chrome-win64/chrome.exe or chrome-linux/chrome)
#   PLAYWRIGHT_MODULE   the path of playwright-core's index.mjs
#   OCHRE_SMOKE_WEB     the folder dev/web-build.sh made (default <target>/ochre-web-dev, then ochre-web)
#   OCHRE_SMOKE_OUT     where screenshots go (default <run>/out)
#   OCHRE_SMOKE_PROFILE the browser's scratch profile folder (never a real profile)
# The run folder (default D:/ochre-run-web, else $TEMP) is removed at the end.
set -u
here="$(cd "$(dirname "$0")" && pwd)"
. "$here/../platform.sh"
target="${OCHRE_TARGET:-}"
if [ -z "$target" ]; then
  if [ -d /d/ochre-target/debug ]; then target=/d/ochre-target; else target="$here/../../target"; fi
fi
run="${OCHRE_SMOKE_RUN:-}"
if [ -z "$run" ]; then
  if [ -d /d/ochre-target ]; then run=D:/ochre-run-web; else run="$(mktemp -d "${TEMP:-/tmp}/ochre-run-web.XXXXXX")"; fi
fi
web="${OCHRE_SMOKE_WEB:-}"
if [ -z "$web" ]; then
  for candidate in "$target/ochre-web-dev" "$target/ochre-web"; do [ -f "$candidate/index.html" ] && web="$candidate" && break; done
fi
[ -n "$web" ] || { echo "no web folder: run dev/web-build.sh first" >&2; exit 2; }
rm -rf "$run"; mkdir -p "$run/bin"
copy_programs "$target/debug" "$run/bin"
export OCHRE_SMOKE_RUN="$run" OCHRE_SMOKE_EXE="$run/bin/ochre$exe_suffix" OCHRE_SMOKE_WEB="$web"
node "$here/smoke.mjs"
status=$?
rm -rf "$run"
exit $status
