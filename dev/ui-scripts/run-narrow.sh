#!/usr/bin/env bash
# The compact layout's trees: run-all.sh's homes at a phone's size, a small phone in German and a
# narrow desktop window, against baselines of their own (dev/ui-scripts/baseline-narrow).
#
#   dev/ui-scripts/run-narrow.sh --record | --check      as run-all.sh
#   OCHRE_PARITY=ws dev/ui-scripts/run-narrow.sh --check the same over the socket
#
# It takes run-all.sh's variables. OCHRE_SNAP=1 keeps a picture of each tree in <run dir>/out.
here="$(cd "$(dirname "$0")" && pwd)"
OCHRE_SUITE="$here/narrow/suite.sh" OCHRE_BASELINE=baseline-narrow exec bash "$here/run-all.sh" "$@"
