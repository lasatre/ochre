#!/usr/bin/env bash
# The parity matrix (Phase 7.3, S32): every script's tree on the in-process link and on the
# WebSocket link (the window attached to an `ochre serve` on the same home) against one baseline.
# Both runs take about 20 minutes on a quiet machine; OCHRE_ONLY=<regex> narrows them.
# The element trees may differ in nothing: a healthy ws link shows no connection band.
set -u
here="$(cd "$(dirname "$0")" && pwd)"
fail=0
echo "== in-process link"
"$here/run-all.sh" --check || fail=1
echo "== WebSocket link"
OCHRE_PARITY=ws "$here/run-all.sh" --check || fail=1
exit $fail
