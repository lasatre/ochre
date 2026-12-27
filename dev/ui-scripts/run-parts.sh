#!/usr/bin/env bash
# run-all.sh in seven parts at the same time, each on homes of its own: `run-parts.sh --record|--check`.
# The scripts on the main home build on what the ones before them left there, so they stay together
# and in order; every other script starts from a fresh copy of its own home.
# Logs and pictures: <run folder>-1 to -7 (`OCHRE_RUN_DIR`, default ${TMPDIR:-/tmp}/ochre).
set -u
here="$(cd "$(dirname "$0")" && pwd)"
run="${OCHRE_RUN_DIR:-${TMPDIR:-/tmp}/ochre}"
# The long scripts of the pull request pages are spread out, so that every part takes about as long.
parts=(
  'pr-page-edit'
  'pr-page|pr-artifacts'
  'issues|pr-line-.*|diff-turns|side-chat'
  'schedules|workflows|favicon-picker|image-file|save-plan|repositories-.*|actions|broadcast|html-rows|mcp-app|reply-media|viewed-images|file-links|approval|revert|fork|thread-menu|app-menus|task-rows|subagent-rows|family-approval'
  'network-access|missing-folder|thread-groups|background-work|force-stop|close-.*|recent-.*|machines-.*|group-drag|folder-drop|queue|plan-ready|question-attachments'
  'shelves|sidebar-drag|prompt-suggestion|attachments|thread-switch|stop-key|stream-turn|new-thread|project-add|project-remove|work-log|add-project|start-.*|palette-views|forge-.*|theme-search|move-thread|mcp-import|mcp-switch'
)
others="$(IFS='|'; echo "${parts[*]}")"
parts+=("$(cd "$here" && ls ./*.json | sed 's|^\./||; s|\.json$||' | grep -vxE "$others" | paste -sd'|' -)")
fail=0 pids=() n=0
for part in "${parts[@]}"; do
  n=$((n + 1))
  OCHRE_RUN_DIR="$run-$n" OCHRE_ONLY="^($part)\$" "$here/run-all.sh" "${1:---check}" > "$run-$n.log" 2>&1 &
  pids+=($!)
done
for pid in "${pids[@]}"; do wait "$pid" || fail=1; done
cat "$run"-[1-7].log
exit $fail
