#!/usr/bin/env bash
# run-all.sh in three parts at the same time, each on homes of its own: `run-parts.sh --record|--check`.
# The scripts on the main home build on what the ones before them left there, so they stay together
# and in order; every other script starts from a fresh copy of its own home.
# Logs and pictures: <run folder>-1, -2 and -3 (`OCHRE_RUN_DIR`, default ${TMPDIR:-/tmp}/ochre-part).
set -u
here="$(cd "$(dirname "$0")" && pwd)"
run="${OCHRE_RUN_DIR:-${TMPDIR:-/tmp}/ochre-part}"
pages='schedules|workflows|favicon-picker|image-file|save-plan|repositories-.*|actions|broadcast|pr-.*|issues|html-rows|mcp-app|reply-media|viewed-images|file-links|approval|revert|fork|side-chat|thread-menu|diff-turns|app-menus|task-rows|subagent-rows|family-approval'
lists='queue|shelves|sidebar-drag|plan-ready|prompt-suggestion|question-attachments|attachments|thread-switch|recent-threads|stop-key|stream-turn|new-thread|project-add|project-remove|work-log|background-work|add-project|start-.*|palette-views|forge-.*|theme-search|network-access|thread-groups|group-drag|folder-drop|move-thread|missing-folder|force-stop|close-work|close-ended|recent-searches|mcp-import|mcp-switch'
main="$(cd "$here" && ls ./*.json | sed 's|^\./||; s|\.json$||' | grep -vxE "$pages|$lists" | paste -sd'|' -)"
fail=0 pids=() n=0
for part in "$main" "$pages" "$lists"; do
  n=$((n + 1))
  OCHRE_RUN_DIR="$run-$n" OCHRE_ONLY="^($part)\$" "$here/run-all.sh" "${1:---check}" > "$run-$n.log" 2>&1 &
  pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid" || fail=1; done
cat "$run"-[123].log
exit $fail
