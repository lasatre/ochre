# Ochre

A native desktop home for coding agents, written in Rust. Ochre runs Claude Code and OpenCode
on your machine: threads with approvals and questions, per-turn diffs and undo, forks,
worktrees, a terminal per thread, and an MCP server and CLI so other agents (such as OpenClaw)
can drive it.

Ochre is a port of the desktop app of [T3 Code](https://github.com/pingdotgg/t3code).

## Layout

| Path | What |
| --- | --- |
| `crates/ochre-core` | Domain types, commands, events and the pure decider |
| `crates/ochre-engine` | SQLite store, provider adapters (Claude Code, ACP), the `Ochre` facade |
| `crates/ochre-git` | Checkpoints as hidden refs, diffs, restore, worktrees |
| `crates/ochre-terminal` | PTY and terminal grid |
| `crates/ochre-mcp` | MCP over HTTP/stdio |
| `crates/ochre-import` | One-time import from T3 Code's database (reads a copy) |
| `crates/ochre-ui` | The rune desktop UI |
| `crates/ochre` | `ochre` (CLI, `serve`, `mcp`) and `ochre-app` (window) |
| `skills/ochre` | Skill for agents that drive Ochre |

## Build and run

```sh
cargo build -p ochre
$env:OCHRE_HOME = "$env:TEMP\ochre-try"   # optional: keep test data out of your real data dir
./target/debug/ochre-app                    # the window
./target/debug/ochre --help                 # CLI
cargo test --workspace                       # includes end-to-end tests with a fake Claude
```

Release zip: `powershell -File packaging/package.ps1`; add `-Msi` for a per-user MSI plus `dist/SHA256SUMS` (needs the WiX v5 CLI). `packaging/winget/` holds the winget manifest template.

## Working on it

Start with [MAP.md](MAP.md) (what is done), [ROADMAP.md](ROADMAP.md) (what is next),
[DECISIONS.md](DECISIONS.md) (why) and [HANDOFF.md](HANDOFF.md).

Paths such as `apps/server/src/...` or `packages/...` in these docs and in code comments refer to
the T3 Code source, the reference for behavior. Keep a checkout next to this repo (here:
`../t3coderust`, upstream commit `78aa12a4970c`).
