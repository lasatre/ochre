# Handoff

Read [MAP.md](MAP.md) first, then [DECISIONS.md](DECISIONS.md) (ADR-016 and ADR-017 are the
newest). Codex is deferred.

## Where it stands (2026-11-29)
- Waves 0-3 are done except Codex (deferred) and i18n. See MAP.md for each item and how it was
  verified.
- Providers: Claude Code (stream-json + control protocol; rollback and fork via
  `--resume-session-at` / `--fork-session`) and OpenCode over ACP (permission modes enforced via
  `OPENCODE_CONFIG_CONTENT`).
- `cargo clippy --workspace --all-targets -D warnings` and `cargo test --workspace` (102 tests) pass.
- Release zip: `packaging/package.ps1` -> `dist/hermit-0.1.0-windows-x64.zip`.

## Next
Phase 0 of [ROADMAP.md](ROADMAP.md) is done; start Phase 1 with 1.1 (provider instances) and
1.3 (auto titles). Run `cargo test -p hermit-engine --test engine` after any engine change: it
drives the real engine with `hermit-fake-claude` in ~2 s.

## Try it
```sh
cd rust && cargo build -p hermit
$env:HERMIT_HOME = "$env:TEMP\hermit-try"   # keep test data out of the real data dir
./target/debug/hermit-app                    # or: hermit import-t3; hermit thread launch --worktree ...
```
