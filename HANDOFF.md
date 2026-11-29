# Handoff

Read [MAP.md](MAP.md) first, then [DECISIONS.md](DECISIONS.md) (ADR-016 and ADR-017 are the
newest). Codex is deferred.

## Where it stands (2026-11-29)
- Waves 0-3 are done except Codex (deferred) and i18n. See MAP.md for each item and how it was
  verified.
- Providers: Claude Code (stream-json + control protocol; rollback and fork via
  `--resume-session-at` / `--fork-session`) and OpenCode over ACP (permission modes enforced via
  `OPENCODE_CONFIG_CONTENT`).
- `cargo clippy --workspace --all-targets -D warnings` and `cargo test --workspace` (124 tests) pass.
- UI is checked headlessly (`ochre ui --script dev/ui-scripts/<x>.json --snap out.png --at mark:end`,
  throwaway `OCHRE_HOME`); never with injected cursor or key events. Synthetic SetCursorPos input
  produced a false "settings won't scroll" report; `settings_body_scrolls_with_the_wheel` covers it.
- Release zip: `packaging/package.ps1` -> `dist/ochre-0.1.0-windows-x64.zip`.

## Next
Phase 0 and Phase 1 items 1.1-1.3 of [ROADMAP.md](ROADMAP.md) are done. A UI pass then matched
T3 more closely: its six themes (`crates/ochre-ui/resources/themes.json`, exported from T3's
`themePalettes.ts`; "T3 Code"/"T3 Chat" renamed Ochre/Blossom for trademark reasons), Settings >
Appearance, T3's sidebar sizes and dimming, the palette folder picker for adding projects, and
back/forward/hide-sidebar. A second pass (2026-11-29) renamed the project Hermit -> Ochre (ADR-006; old data dirs migrate on
launch) and added T3's palette views (Sources, New thread in..., New project, Git URL), its model
picker, inline links for imported attachments, and the bottom terminal / right "Open a surface"
panel. Next is 1.4 (plan mode cards). Refine each item before moving on. Run `cargo test -p ochre-engine --test engine` after any engine change: it
drives the real engine with `ochre-fake-claude` in ~2 s.

## Try it
```sh
cargo build -p ochre
$env:OCHRE_HOME = "$env:TEMP\ochre-try"   # keep test data out of the real data dir
./target/debug/ochre-app                    # or: ochre import-t3; ochre thread launch --worktree ...
```
