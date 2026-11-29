# Handoff

Read [MAP.md](MAP.md) first, then [DECISIONS.md](DECISIONS.md) (ADR-016 and ADR-017 are the
newest). Codex is deferred.

## Where it stands (2026-11-29)
- Waves 0-3 are done except Codex (deferred) and i18n. See MAP.md for each item and how it was
  verified.
- Providers: Claude Code (stream-json + control protocol; rollback and fork via
  `--resume-session-at` / `--fork-session`) and OpenCode over ACP (permission modes enforced via
  `OPENCODE_CONFIG_CONTENT`).
- `cargo clippy --workspace --all-targets -D warnings` and `cargo test --workspace` (155 tests) pass.
- UI is checked headlessly (`ochre ui --script dev/ui-scripts/<x>.json --snap out.png --at mark:end`,
  throwaway `OCHRE_HOME`); never with injected cursor or key events. Synthetic SetCursorPos input
  produced a false "settings won't scroll" report; `settings_body_scrolls_with_the_wheel` covers it.
- Release zip: `packaging/package.ps1` -> `dist/ochre-0.1.0-windows-x64.zip`.

## Next
Phase 0 and Phase 1 of [ROADMAP.md](ROADMAP.md) are done (2026-11-29). Each Phase 1 item was
matched against T3's UI and checked headlessly; the roadmap row says how. Phase 1 added a
`Shelf` (pin / settle / snooze) to threads, a turn queue in the decider (`Turn.waiting`/`held`),
steering, attachments, the `/` and `$` menu, compaction rows, usage and context surfaces, and
find in thread. Next is Phase 2, starting with 2.1 (branch toolbar). Refine each item against T3
before marking it done. Run `cargo test -p ochre-engine --test engine` after any engine change:
it drives the real engine with `ochre-fake-claude` in a few seconds.

Gotchas: scripted UI runs replay against the same `OCHRE_HOME`, so state persists between runs
(reset it, or seed with the CLI first). Under Git Bash pass `OCHRE_HOME` through `cygpath -w`, and
use `MSYS_NO_PATHCONV=1` when an argument starts with `/` (Git Bash rewrites `/compact` into a
path). Delete `composer-drafts.json` before scripted typing. Timers that headless runs must see
use rune's clock (`poll`'s `clock`, `tx.wake_at`), not wall time.

## Try it
```sh
cargo build -p ochre
$env:OCHRE_HOME = "$env:TEMP\ochre-try"   # keep test data out of the real data dir
./target/debug/ochre-app                    # or: ochre import-t3; ochre thread launch --worktree ...
```
