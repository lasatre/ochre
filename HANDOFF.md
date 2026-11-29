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
Phase 0 and Phase 1 of [ROADMAP.md](ROADMAP.md) are done; each item was compared with a live T3
(see [dev/t3-compare](dev/t3-compare/README.md)). Phase 2 has started: work one item at a time,
compare it with the live T3 before calling it done.

**2.1 (branch toolbar) is half done and uncommitted.** The working tree holds its non-UI half,
which builds and passes `cargo test -p ochre-git`:
- `ochre-git/src/worktrees.rs`: `GitRef`, `list_refs` (current / default / remote / worktree
  badges), `switch_ref` (a remote ref checks out as a local tracking branch), `create_ref`,
  `sanitize_new_ref_name`, `sanitize_branch_fragment`, `generated_branch_name`; tests in
  `tests/worktrees.rs`.
- core: `Command::SetWorktreeBranch { thread_id, branch }`.
- engine: `textgen::branch_name_prompt` / `branch_name` (T3's static-mode prompt); after a
  new-worktree launch with a temporary branch, `name_worktree_branch` renames it and dispatches
  `SetWorktreeBranch`; `refs(...)` and `switch_ref(...)` (refused while a turn runs).
- MCP: `git_refs`, `git_switch_ref`.

Review that diff first, then finish 2.1: the UI and the rest.
- T3's context strip under the composer: "Current checkout" / "New worktree" on the left, the
  branch trigger on the right ("main"; "From main" or "From main (remote)" for a new worktree).
  It replaces Ochre's footer toggle.
- The "Search refs..." picker: `current`/`worktree`/`remote`/`default` badges, a `Create new ref
  "<name>"` row, "No refs found.", "Showing N of M refs", and a "Start from remote" switch when
  picking a worktree base.
- Branch rows in the thread details card for started threads.
- Passing the draft's base into `NewWorktree`.
- A core test for `SetWorktreeBranch`.

T3's code is in `apps/web/src/components/BranchToolbar*.tsx` and `BranchPicker.tsx`. Take the
copy and the sizes from there.

Run `cargo test -p ochre-engine --test engine` after any engine change: it drives the real
engine with `ochre-fake-claude` in a few seconds.

Gotchas: scripted UI runs replay against the same `OCHRE_HOME`, so state persists between runs
(reset it, or seed with the CLI first). Under Git Bash pass `OCHRE_HOME` through `cygpath -w`, and
use `MSYS_NO_PATHCONV=1` when an argument starts with `/` (Git Bash rewrites `/compact` into a
path). Delete `composer-drafts.json` before scripted typing. Run headless checks from a copy of
`ochre.exe` so a running check never locks `target/debug/ochre.exe` for the build. Timers that headless runs must see
use rune's clock (`poll`'s `clock`, `tx.wake_at`), not wall time.

## Try it
```sh
cargo build -p ochre
$env:OCHRE_HOME = "$env:TEMP\ochre-try"   # keep test data out of the real data dir
./target/debug/ochre-app                    # or: ochre import-t3; ochre thread launch --worktree ...
```
