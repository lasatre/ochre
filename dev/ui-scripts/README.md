# Headless UI scripts

rune runs the app with no window on a virtual clock (debug builds). Use a throwaway data dir.

```sh
cargo build -p hermit
$env:HERMIT_HOME = "$env:TEMP\hermit-ui-check"
./target/debug/hermit ui --snap out.png --settle --size 1280x800          # render
./target/debug/hermit ui --tree tree.json --settle                         # element tree
./target/debug/hermit ui --script dev/ui-scripts/model-picker.json --snap out.png --at mark:end
```

Scripts tap elements by `key`, send keys (`{"type": "key", "cmd": true, "name": "k"}`), answer
native menus (`{"type": "menu-pick", "id": "..."}`) and mark times for `--at mark:<name>`.
Prefer this over driving a real window: it needs no focus, no cursor and is repeatable.
