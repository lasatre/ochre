# Hermit

A native desktop home for coding agents, written in Rust. Hermit runs Claude Code and OpenCode
on your machine: threads with approvals and questions, per-turn diffs and undo, forks,
worktrees, a terminal per thread, and an MCP server and CLI so other agents (such as OpenClaw)
can drive it.

Hermit is a port of the desktop app of [T3 Code](https://github.com/pingdotgg/t3code).

## Layout

| Path | What |
| --- | --- |
| `crates/hermit-core` | Domain types, commands, events and the pure decider |
| `crates/hermit-engine` | SQLite store, provider adapters (Claude Code, ACP), the `Hermit` facade |
| `crates/hermit-git` | Checkpoints as hidden refs, diffs, restore, worktrees |
| `crates/hermit-terminal` | PTY and terminal grid |
| `crates/hermit-mcp` | MCP over HTTP/stdio |
| `crates/hermit-import` | One-time import from T3 Code's database (reads a copy) |
| `crates/hermit-ui` | The rune desktop UI |
| `crates/hermit` | `hermit` (CLI, `serve`, `mcp`) and `hermit-app` (window) |
| `skills/hermit` | Skill for agents that drive Hermit |

## Build and run

```sh
cargo build -p hermit
$env:HERMIT_HOME = "$env:TEMP\hermit-try"   # optional: keep test data out of your real data dir
./target/debug/hermit-app                    # the window
./target/debug/hermit --help                 # CLI
cargo test --workspace                       # includes end-to-end tests with a fake Claude
```

Release zip: `powershell -File packaging/package.ps1`.

## Working on it

Start with [MAP.md](MAP.md) (what is done), [ROADMAP.md](ROADMAP.md) (what is next),
[DECISIONS.md](DECISIONS.md) (why) and [HANDOFF.md](HANDOFF.md).

Paths such as `apps/server/src/...` or `packages/...` in these docs and in code comments refer to
the T3 Code source, the reference for behavior. Keep a checkout next to this repo (here:
`../t3coderust`, upstream commit `78aa12a4970c`).
