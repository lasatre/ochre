# Headless UI scripts

rune runs the app with no window on a virtual clock (debug builds). Use a throwaway data dir.

```sh
cargo build -p ochre
$env:OCHRE_HOME = "$env:TEMP\ochre-ui-check"
./target/debug/ochre ui --snap out.png --settle --size 1280x800          # render
./target/debug/ochre ui --tree tree.json --settle                         # element tree
./target/debug/ochre ui --script dev/ui-scripts/model-picker.json --snap out.png --at mark:end
```

Scripts tap elements by `key`, send keys (`{"type": "key", "cmd": true, "name": "k"}`), answer
native menus (`{"type": "menu-pick", "id": "..."}`) and mark times for `--at mark:<name>`.
`find.json` taps `THREAD_KEY`: replace it with `thread-<id>` of a thread with replies.
`shelves.json` expands the Snoozed and Settled shelves and settles the open thread (seed
shelves first with `ochre thread shelve`).
`sidebar-drag.json` drags `THREAD_KEY` up 83 points (seed two pinned threads above it); the
`mid` mark shows the Pinned / Active drop markers.
`branch-toolbar.json` opens a draft (seed a git project first), shows the workspace menu, the
picker as a worktree base with Start from remote on (`base`), then types a new ref name (`end`).
Git calls run in real time while the script's clock runs faster, so snap a picked branch on a
later run.
`clear-compact.json` picks `/clear`, sends a message, then sends `/compact` (open a thread first).
`settings-scroll.json` needs a short window (`--size 1280x500`) so the Providers page overflows.
Synthetic Win32 input (SetCursorPos, mouse_event) once made a scrolling page look broken;
prefer this over driving a real window: it needs no focus, no cursor and is repeatable.
