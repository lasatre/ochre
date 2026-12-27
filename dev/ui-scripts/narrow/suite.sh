# Sourced by run-all.sh (OCHRE_SUITE) once its homes are seeded: which of narrow/*.json run on
# which home, at which size. One tree per mark, each from a fresh copy of its home.
narrow="$here/narrow"
narrow_marks() { grep -oE '"mark", *"name": *"[a-z-]+"' "$narrow/$1.json" | grep -oE '[a-z-]+"$' | tr -d '"'; }
# narrow_run <script> <home> <project> <thread> [mark...]
narrow_run() {
  local name="$1" home="$2" project="$3" thread="$4" mark; shift 4
  sed "s/FIRST_DIFF/$first_diff/g; s/RUN_ROW/workflow-row-run:$run_key/g" "$narrow/$name.json" > "$run/narrow/$name.json"
  # A phone on its side has no room for the first turn's files above the second's answer.
  [ "${tag_suffix:-}" = .side ] && sed -i '/"name":"read1"/d' "$run/narrow/$name.json"
  for mark in ${*:-$(narrow_marks "$name")}; do
    fresh_copy "$home" "$run/homenx"
    [ -n "$language" ] && python3 -I -c '
import json, os, sys
p = sys.argv[1]
d = json.load(open(p, encoding="utf-8")) if os.path.exists(p) else {}
d["language"] = sys.argv[2]
json.dump(d, open(p, "w", encoding="utf-8", newline="\n"))' "$(winpath "$run/homenx/settings.json")" "$language"
    cp "$here/seed/pr-gh.json" "$run/gh-state.json"
    OCHRE_FAKE_GH_STATE="$(winpath "$run/gh-state.json")" run_script "$run/narrow/$name.json" "$run/homenx" "$project" "$thread" "$mark"
  done
}
every_screen() {
  narrow_run list "$home8" "$project8" "$thread8"
  narrow_run thread "$home7" "$project7" "$thread7"
  narrow_run approval "$home7" "$project7" "$thread7b"
  narrow_run diff "$home7" "$project7" "$thread7"
  narrow_run question "$home8" "$project8" "$thread8"
  narrow_run typing "$home8" "$project8" "$thread8"
  narrow_run terminal "$home8" "$project8" "$thread8"
  narrow_run settings "$home8" "$project8" "$thread8"
  narrow_run pages "$home8" "$project8" "$thread8"
  # The palette is searched for its English name.
  [ -n "$language" ] || narrow_run workflows "$home2" "$project2" "$thread2"
  # German's long tab names scroll the last tab out of reach of a script.
  narrow_run pulls "$home5" "$project5" "$thread8" pulls pull $([ -n "$language" ] || echo pull-code)
  narrow_run groups "$home11" "$project11" "$loose11"
  # A window over the WebSocket stops nothing when it closes, and does not ask.
  [ "${OCHRE_PARITY:-}" = ws ] || narrow_run close "$home8" "$project8" "$thread8" asks
}
mkdir -p "$run/narrow"
# The file row of the first turn's changes, which comes after the thread: its key holds the turn.
first_diff="diff-file:$(grep -oE '"key": *"fold-[0-9a-f-]{36}"' "$run/out/fork-find.tree.json" | head -1 | sed -E 's/.*fold-([0-9a-f-]{36}).*/\1/'):a.txt"
language=""
# A phone, with a notch and a home bar.
export OCHRE_UI_PHONE="touch insets=47,0,34,0"
size=390x844 theme=light tag_suffix=.phone
every_screen
# The same with its keyboard up.
export OCHRE_UI_PHONE="touch insets=47,0,34,0 keyboard=336"
tag_suffix=.keyboard
narrow_run typing "$home8" "$project8" "$thread8"
narrow_run question "$home8" "$project8" "$thread8"
narrow_run approval "$home7" "$project7" "$thread7b"
narrow_run list "$home8" "$project8" "$thread8" palette
# And on its side.
export OCHRE_UI_PHONE="touch insets=0,47,21,47"
size=844x390 tag_suffix=.side
narrow_run list "$home8" "$project8" "$thread8" list draft
narrow_run thread "$home7" "$project7" "$thread7" thread details
# A small phone, dark, in a language of long words.
export OCHRE_UI_PHONE="touch insets=24,0,0,0"
size=360x640 theme=dark tag_suffix=.small language=de
every_screen
# A narrow desktop window: a mouse, no insets.
export OCHRE_UI_PHONE=""
size=600x900 tag_suffix=.window language=""
every_screen
# The desktop window also shows other machines.
if [ "${OCHRE_PARITY:-}" != ws ] && { [ -z "${OCHRE_ONLY:-}" ] || [[ machines =~ $OCHRE_ONLY ]]; }; then
  machine_start; machine_pair
  narrow_run machines "$run/home8m" "$project8" "$thread8"
  stop_owner "$run/home7m"
fi
unset OCHRE_UI_PHONE size theme tag_suffix
