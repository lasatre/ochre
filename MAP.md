# Ochre port map

Goal: a native Rust desktop app (Ochre) that does what the T3 Code desktop app does locally:
projects, threads with coding-agent harnesses, approvals, diffs, checkpoints, git, terminals,
drivable by LLM tools through MCP and a CLI. The TypeScript tree is reference only.

Decisions: [DECISIONS.md](DECISIONS.md) (ADR-001 shape, 003 providers, 004 data, 007 one service
layer, 010 rune, 012 agent surface, 014 orchestration). Terms: [GLOSSARY.md](GLOSSARY.md).
Research: [research/](research/). Next session: read [HANDOFF.md](HANDOFF.md).
What is left and in what order: [ROADMAP.md](ROADMAP.md).

Out of scope (ADR-001/002): a native mobile app, marketing, a hosted web app, T3 Connect and its relay, guest links,
telemetry, desktop auto-update. The host serves its own browser client (ADR-034). Source-control hosts are ported through the `Forge` seam (`ochre-engine/src/forge/`: GitHub and GitHub Enterprise, GitLab; Forgejo, Azure DevOps, Bitbucket and the niche hosts are next). Issue trackers (GitHub, GitLab, Linear, Jira) are ported: `ochre-engine/src/issues/`.

## Workspace

| Crate | Role | Reference in TS |
| --- | --- | --- |
| `ochre-core` | ids, domain types, commands, events, pure decider | `packages/contracts`, `orchestration-v2/Orchestrator.ts` |
| `ochre-engine` | SQLite store, effect worker, providers, git, the `Ochre` facade | `orchestration-v2/*`, `provider/*`, `git/`, `checkpointing/` |
| `ochre-mcp` | MCP server over the facade | `apps/server/src/mcp` |
| `ochre` (bin) | CLI, `ochre mcp`, launches the UI | `apps/server/src/cli` |
| `ochre-ui` | rune desktop UI; reaches the host only through an `ochre_client::Client` (`ochre_ui::run(client, platform, ...)`), no engine dependency | `apps/web`, `apps/desktop` |
| `ochre-git` | checkpoints as hidden refs, diffs, restore | `apps/server/src/checkpointing` |
| `ochre-terminal` | PTY + terminal grid, UI-agnostic | `apps/server/src` terminal code |
| `ochre-webview` | safe WebView2 child window behind a trait (fake for tests), CDP over COM, HTTP sign-in holds; unsafe allowed here only (ADR-021) | `apps/desktop/src/preview` (Electron) |
| `ochre-os` | editors (detect and launch) and the native pieces of SnapShots (capture, sidecar, prompt block): modifier-pair keyboard hook (pure press detector in `chord`), foreground window, `PrintWindow` capture, UI Automation tree, capture flash; the same for Linux in `src/linux` (X11, AT-SPI, desktop portals on Wayland, eSpeak NG voices); the route and address tables (`network`) and `__COMPAT_LAYER`; unsafe allowed here only (ADR-021 amended) | `apps/desktop/src/snapShot` |
| `ochre-workflows` | T3's workflows: `.ts` scripts on the real Effect v4 in QuickJS (`rquickjs`, types stripped by `oxc`), the SQLite journal and replay driver, run states, pools, triggers, definitions folder; no unsafe, no app dependency (a `Platform` trait) | `apps/server/src/workflows` |
| `ochre-wire` | the host protocol: serde envelopes (Hello, Subscribe, Events, Snapshot, Request/Response, pushes), the scope table and the DTOs clients share with the engine (`ThreadSummary`, `ThreadView`, file, diff and terminal-frame types), plus a `Replica` that follows a host; pure serde so it builds for wasm32 | `packages/contracts` RPC |
| `ochre-testdir` | temp folders for tests, removed after the runtime that uses them (dev-dependency) | |
| `ochre-host` | the remote API: `/rpc` WebSocket and `/api/ws-ticket` on the owner's loopback port, one `Session` per socket (state sync, pushes, scoped requests) | `apps/server/src/ws.ts`, `orchestration-v2` shell stream |
| `ochre-page` | what a window and the engine share about a web view: the `PageLink` protocol link, `PreviewHost`/`HtmlHost`, the capture drive (`Capturer`), the page bootstrap and theme, the capture view's proxy; no engine dependency | `apps/server/src/htmlRender`, `ServerBrowserPage.ts` |
| `ochre-web` | the browser client (ADR-034): `ochre-ui` on a canvas with its own `Platform` and WebSocket transport; built by `dev/web-build.sh` with the files in `dev/web/`, served by `ochre-host`, shipped in the release packages' `web` folder; left out of `default-members` | `apps/web` |
| `ochre-video` | H.264/MP4 encoding for browser recordings, with Windows Media Foundation or, on Linux, the first that works of ffmpeg, GStreamer and Cisco's OpenH264 (downloaded on first use); unsafe allowed here only | `apps/desktop/src/preview` recording, `apps/web/src/browser/browserRecording.ts` |

## Waves

State: `open`, `claimed by <session> <date>`, `done`.

### Wave 0: skeleton that runs a turn headless
- W0.1 core types, commands, events, decider (project/thread/turn/message/request) - done (2026-11-28)
- W0.2 SQLite event store + projections + outbox in one transaction - done (2026-11-28)
- W0.3 effect worker + Claude Code adapter (stream-json, can_use_tool approvals) - done (2026-11-28)
- W0.4 facade + CLI (`ochre project|thread|request ... --json`) - done (2026-11-28)
- W0.5 MCP server (stdio) with the ADR-012 tool set - done (2026-11-28)

### Wave 1: desktop UI
- W1.1 rune window: sidebar (projects, threads), chat timeline, composer - done (2026-11-28; live updates checked, in-window clicks not yet tested)
- W1.2 streaming markdown, tool-call cards, approval cards - done (2026-11-28)
- W1.3 settings (provider, model, permission mode, webhook, worktrees dir, connect-an-agent, import) - done 2026-11-29 (ADR-017)

### Wave 2: workspace features
- W2.1 checkpoints as hidden git refs, per-turn diff - done 2026-11-29 (`ochre-git` + before/after capture per turn, `thread_diff` on facade/MCP/CLI, refs removed on delete)
- W2.1b roll back a turn (files + Claude conversation via `--resume-session-at` at the previous turn's last assistant message) - done 2026-11-29 (`thread_rollback` on facade/MCP/CLI; "Edit from here" in the UI)
- W2.2 diff view in UI - done 2026-11-29 (changed-files card + rune DiffView panel; T3's diff sources and toolbar since Phase 2.2, see ROADMAP)
- W2.3 worktrees per thread - done 2026-11-29 (`ochre-git` worktrees, `launch_thread_in` + `thread_launch worktree:true` / `--worktree`; sessions, terminals, checkpoints, diffs, rollback use the worktree; delete keeps dirty worktrees; UI: T3's branch toolbar since Phase 2.1, see ROADMAP)
- W2.4 terminal pane (alacritty_terminal + portable-pty) - done 2026-11-29 (crate `ochre-terminal`, `Ochre::open_terminal`, Ctrl+` drawer; several terminals with saved history since Phase 2.3, see ROADMAP)

### Wave 3: breadth
- W3.1 Codex adapter (`codex app-server`) - done 2026-12-10 against a fake (`ochre-fake-codex`); not yet run against a real account (see TESTING-LATER)
- W3.2 ACP adapter (generic, strict spec), first for OpenCode (`opencode acp`) - done 2026-11-29 (ADR-016; live turns verified incl. supervised ask/deny)
- W3.3 MCP over Streamable HTTP + bearer token - done (2026-11-28, ADR-015); webhook notifier - done 2026-11-29 (thread.idle / thread.waiting-on-request, ids + status only, OpenClaw wake fields)
- W3.4 thread rename, archive/unarchive, delete - engine/MCP/CLI done; UI done (native context menu + header menu, inline rename, delete confirm, Archived section); fork done 2026-11-29 (`thread_fork`, Claude `--fork-session` at the turn cursor; UI: Fork from latest turn)
- W3.5 import from ~/.t3 (read-only, from a copy) - done 2026-11-29 (crate `ochre-import`, `Command::ImportHistory` idempotent, `import_t3` MCP/CLI; a run on a copy of a real database took 3.9 s, a second run adds nothing; Settings > Import)
- W3.6 keybindings (Ctrl+K palette, Ctrl+` / Ctrl+J terminal, Ctrl+D diff, Ctrl+N new thread, Ctrl+Shift+M picker), command palette - done 2026-11-29; i18n done in 4.9 (2026-12-03)

## Known gaps in what is done
- Check UI changes headlessly (`ochre ui --snap/--tree/--script`, see dev/ui-scripts), not by driving a real window.
- A turn imported while T3 was still running it shows as a red failure row.
- i18n: ten languages from T3's catalogs (roadmap 4.9); Ochre-only strings are machine translations marked for review. Single window, no tray, no auto-update.

### Wave 4: release
- W4.1 packaging: icon, version resources, release zip - done 2026-11-29 (`packaging/package.ps1`); MSI done in 4.9 (2026-12-03: `package.ps1 -Msi`, per-user, WiX 5.0.2 as a dotnet tool; SHA256SUMS and a winget manifest beside it)
- W4.2 provider children die with the owner (Windows job object) - done 2026-11-29 (checked by force-killing the owner mid-turn)

## Open questions
- More ACP agents (Gemini CLI, Grok, Kiro…) need only a spawn command each; which ones?
