# Ochre: architecture decisions

Ochre is the Rust port of T3 Code's desktop app. The TypeScript tree stays in this repo as
reference only. Decisions are numbered in order and never renumbered; a changed decision gets a new
ADR that supersedes the old one.

## ADR-001: One native desktop binary, engine in-process
Status: accepted (2026-11-28)
Context: T3 Code's desktop app is the model. Today that is Electron + a bundled Node
server (`apps/server`) that owns providers, git, checkpoints and state. The
mobile app and the standalone server are left out.
Decision: Ochre is one Rust binary. The orchestration engine (the part of `apps/server` that runs
harnesses, threads, checkpoints, git, terminals) is ported and runs in-process. Dropped: hosting the
web app, remote/relay/T3 Connect, guest links, mobile, marketing site.
Consequences: No WebSocket wire contract to keep. Pure logic from `packages/contracts`,
`packages/shared` and `apps/server/src/orchestration-v2` is ported; transport code is not.

## ADR-002: No telemetry
Status: accepted (2026-11-28)
Decision: Nothing from `observability/`, `resourceTelemetry/`, product analytics or crash upload is
ported. No network calls except the ones a provider CLI or git makes itself, and opt-in webhooks
(ADR-012).

## ADR-003: Providers: Claude Code and Codex first
Status: accepted (2026-11-28)
Decision: A `ProviderAdapter` trait mirrors `packages/provider-core` capabilities. First adapters:
Claude Code (spawns `claude -p --input-format stream-json --output-format stream-json`, control
protocol on stdio) and Codex (`codex app-server` JSON-RPC). ACP, OpenCode, Cursor, Grok, Kiro, Pi,
Muse, fx, Antigravity come later behind the same trait.
Consequences: Orchestration reads capabilities, never provider names (docs/internals/03_providers.md
rules carry over unchanged).

## ADR-004: Own data directory, never write to ~/.t3
Status: accepted (2026-11-28)
Decision: Ochre stores state in `<data_dir>/ochre` (`%APPDATA%\ochre` on Windows,
`~/.local/share/ochre`, `~/Library/Application Support/ochre`), overridable with `OCHRE_HOME`.
A later, optional one-time import reads `~/.t3/userdata/statev2.sqlite` read-only.

## ADR-005: Faithful logic, native UI
Status: accepted (2026-11-28)
Decision: Pure logic (decider, projections, parsers, path/markdown helpers) is ported faithfully and
held to recorded behavior where `rust-anything record` applies. The UI is rebuilt natively with the
same features and layout as the desktop app, not pixel-copied.

## ADR-006: Name
Status: accepted (2026-11-28)
Decision: The project is **Ochre**, renamed from Hermit on 2026-11-29 because "Hermit" is already
the name of an existing project. Binary `ochre`, crates `ochre-*`, env prefix `OCHRE_`, data dir
`<data dir>/ochre`, git refs `refs/ochre/...`.
Consequences: T3 Code trademarks and branding are not used (TRADEMARK.md).

## ADR-007: One service layer, three front ends
Status: accepted (2026-11-28)
Context: LLM tools such as OpenClaw should be able to drive Ochre (research/openclaw-integration.md).
Decision: Every user capability is a method on `ochre_engine::Ochre` (the service facade). The UI,
the MCP server and the CLI are thin callers of the same methods; none holds logic of its own.
Consequences: A feature is not done until it is reachable from all three, or one is explicitly
excluded in its doc comment.

## ADR-008: Windows first
Status: accepted (2026-11-28)
Decision: Windows 11 is the primary target and is tested. macOS and Linux must compile (CI check)
and are tested later. Paths, process spawning (`.cmd` shims, no shell) and PTYs are written
cross-platform from the start.

## ADR-009: Lives in rust/ of this repo (superseded by ADR-018)
Status: accepted (2026-11-28)
Decision: The Cargo workspace is `rust/`. It may move to its own repo later.

## ADR-010: UI on rune, pinned
Status: accepted (2026-11-28)
Context: rust/research/rune-ui.md. rune has streaming markdown, diff view, virtual lists, IME and
AccessKit, but is pre-release, not on crates.io, and has no terminal widget.
Decision: `ochre-ui` depends on rune by pinned git rev with its `[patch.crates-io]` block in the
workspace root. The terminal pane is built on `alacritty_terminal` + `portable-pty`. Fallback if
rune blocks us: gpui.
Consequences: rune is isolated in `ochre-ui`; every other crate builds and tests without it.

## ADR-011: Async split
Status: accepted (2026-11-28)
Decision: The engine runs on a tokio multi-thread runtime on its own threads. The UI never awaits
engine I/O; it calls the facade through a handle that returns immediately and receives state
changes from a `tokio::sync::broadcast` of engine events, applied on the UI thread through rune's
wake hook.

## ADR-012: Agent surface for OpenClaw and other tools
Status: accepted (2026-11-28)
Decision:
- MCP server: `ochre mcp` (stdio) and Streamable HTTP on `127.0.0.1` with a static bearer token
  stored in the data dir. Tools: `project_list`, `project_create`, `thread_list`, `thread_launch`,
  `thread_send`, `thread_wait`, `thread_read`, `thread_interrupt`, `request_list`,
  `request_respond`. Read-only tools carry `readOnlyHint`. Server instructions stay under 2,000
  characters.
- CLI: `ochre <noun> <verb> --json` with stable exit codes (0 ok, 1 error, 2 usage, 3 waiting on
  approval, 4 timeout).
- A `skills/ochre/SKILL.md` teaching launch -> wait -> read -> respond.
- Optional outbound webhook (off by default) posting `{thread_id, status}` only, never thread
  content, e.g. to OpenClaw `/hooks/wake`.
- No native OpenClaw plugin, no Gateway protocol client.

## ADR-013: Core crates
Status: accepted (2026-11-28)
Decision: tokio, serde/serde_json, rusqlite (bundled) for the event log and projections, `git` CLI
for git (as the original does), `rmcp` for MCP, clap for the CLI, `uuid` v7 ids, `thiserror` in
libraries and `anyhow` only in binaries.

## ADR-014: Orchestration shape kept
Status: accepted (2026-11-28)
Context: docs/internals/01_architecture.md.
Decision: Keep command -> pure decider -> events + projections + outbox committed in one SQLite
transaction -> effect worker runs I/O after commit and feeds results back as commands. Command
acceptance means intent committed. Checkpoints are hidden git refs (`refs/ochre/checkpoints/...`).

## ADR-015: One engine owner per data dir; MCP by hand
Status: accepted (2026-11-28). Supersedes the `rmcp` part of ADR-013.
Context: The desktop app, the CLI and agents' MCP connections would otherwise each open the
engine on the same database and race to drive the same provider sessions.
Decision: The process holding `<home>/owner.lock` (the desktop app or `ochre serve`) runs the
engine and serves MCP over HTTP on 127.0.0.1, writing `<home>/endpoint.json` (port, token, pid).
`ochre mcp` (stdio) and every CLI command forward to it, starting a detached `ochre serve` when
none is running. The bearer token (`<home>/mcp-token`) persists across restarts; requests with an
`Origin` header are refused. MCP JSON-RPC (initialize, ping, tools/list, tools/call) is written by
hand in `ochre-mcp`: it is ~200 lines and avoids tracking an SDK.
Consequences: The CLI and MCP never diverge (the CLI calls the MCP tools). Streaming
notifications to MCP clients (SSE) are not offered yet; agents poll with `thread_wait`.

## ADR-016: Second provider is OpenCode over ACP; Codex deferred
Status: accepted (2026-11-29). Supersedes the provider order in ADR-003.
Context: OpenCode could be tried live; Codex could not.
Decision: A strict, agent-neutral ACP adapter (`provider/acp.rs`) runs `opencode acp`. Permission
modes are enforced by OpenCode's own permission config, passed as `OPENCODE_CONFIG_CONTENT` at
spawn (outside the ACP adapter), mirroring T3's OpenCode driver rules; a user-set
`OPENCODE_CONFIG_CONTENT` wins. OpenCode offers Supervised, Accept edits and Full access (no
Plan). Codex stays declared but unsupported until someone with a subscription records it.
Amendment (2026-12-10): Codex is built after all, against `ochre-fake-codex`,
a scripted `codex app-server` modeled on T3's frames, and everything that needs a real account is
listed in TESTING-LATER.md. Codex is an ordinary provider now (`provider/codex.rs`, one
app-server per thread, Codex's own `codex login`); T3's managed ChatGPT sign-in is not ported.
Consequences: Verified live: Supervised makes OpenCode ask before `write`, and a deny is honored.

## ADR-017: Settings are not an agent capability
Status: accepted (2026-11-29). An explicit exclusion under ADR-007.
Decision: `settings.json` (default provider/model/permission mode, worktrees folder, webhook) is
changed only from the UI. MCP and the CLI read the defaults but cannot change them, so a connected
agent cannot raise its own permission defaults or redirect notifications.
Amended 2026-11-30 (roadmap 3.1): as T3's `t3_mcp_servers_read` / `t3_mcp_server_update`, agents
may read and edit the MCP servers Ochre gives agents; every other setting stays UI-only.

## ADR-018: Ochre is its own repository
Status: accepted (2026-11-29). Supersedes ADR-009.
Decision: The workspace moved out of T3 Code's tree into its own git repository. T3 Code stays a
read-only behavior reference in a sibling checkout; doc and comment paths like `apps/...` or
`packages/...` point into it. Work is committed in small, incremental commits.

## ADR-019: Threads move between worktrees; cleanup stays in Ochre's folder
Status: accepted (2026-11-29)
Context: T3's branch picker moves a thread into the worktree that has the picked branch (and
back to the project folder for the default branch), and lets a draft start in an existing
worktree. Claude Code keeps a conversation under `<config>/projects/<cwd>` and `--resume`
looks only there. T3 relies on a fresh-session fallback; Ochre has none.
Decision: `SetThreadWorktree` (refused while a turn runs) changes the thread's folder and stops
its session. Before resuming, the Claude adapter copies `<session>.jsonl` from whichever
project folder holds it into the new cwd's folder (in `CLAUDE_CONFIG_DIR` or `~/.claude`).
Deleting a thread removes its worktree only when it lies inside Ochre's worktrees folder, as
T3's automatic cleanup does, so a reused worktree the user made by hand is never removed.
Consequences: Ochre writes transcript copies into Claude's config folder. A worktree created
under an earlier worktrees folder setting is kept on delete.
Amended 2026-11-30 (roadmap 2.8): deleting a thread no longer removes its worktree by itself; as in
T3, the cleanup rules or the "Delete the worktree too?" prompt do, still only inside Ochre's
worktrees folder.

## ADR-020: Remote control comes back, without T3's relay
Status: accepted (2026-11-30); amends ADR-001
Context: T3 Code can be driven from other devices, and Ochre should be too, after the core is done.
ADR-001 dropped remote access, the relay, T3 Connect and mobile to keep Ochre one binary.
Decision: Ochre gets a host API (WebSocket RPC over the engine facade, paired scoped sessions) and
a remote client built from `ochre-ui` for the browser (wasm32), reached over LAN, Tailscale or a
`cloudflared` tunnel Ochre supervises with the user's own Cloudflare account. No relay, cloud
accounts, guest links or native mobile app; no compatibility with T3's hosted clients.
Consequences: A wire contract exists again, but it is the core's own `Command`/`Event` types, so
it does not drift from the engine. UI code goes through the facade so it can run over the network
(roadmap Phase 7).

## ADR-021: CDP through WebView2's COM API; unsafe confined to two crates
Status: accepted (2026-12-04); amends the workspace-wide `unsafe_code = "forbid"`
Context: The preview browser's agent tools (Phase 6) drive pages with the Chrome DevTools Protocol.
The first transport was `--remote-debugging-port=0` plus a WebSocket: it leaves a local port open
that any process on the machine could attach to and use to read or drive the user's pages. T3 uses
Electron's in-process debugger for the same reason.
Decision: `ochre-webview` calls `ICoreWebView2::CallDevToolsProtocolMethod` (and the `ForSession`
form) and subscribes with `GetDevToolsProtocolEventReceiver`, through the `ICoreWebView2` that wry
hands out (`WebViewExtWindows::webview`, `webview2-com` 0.39 and `windows-core` 0.62 as wry 0.58.2
pins them). No browser argument opens a port. COM objects live on the UI thread, so calls and their
completion handlers run there; code elsewhere sends requests over a channel. The COM bindings are
unsafe to call, so `unsafe` is allowed in `ochre-webview` only: it has its own `[lints]` (the
workspace's minus the unsafe forbid), denies `unsafe_op_in_unsafe_fn` and
`clippy::undocumented_unsafe_blocks`, and every block carries a `// SAFETY:` comment. Every other
crate keeps `unsafe_code = "forbid"`; the rest of Ochre sees the safe `View` trait.
Amendment (2026-12-04): `unsafe` is allowed in exactly two crates, `ochre-webview` (WebView2
COM and the DevTools Protocol) and `ochre-video` (the Media Foundation H.264 encoder behind browser
recordings). Each keeps it behind a safe API, with the same `[lints]` and a `// SAFETY:` comment on every
block. Every other crate forbids it.
Amendment (2026-12-10): a third crate, `ochre-os`, may use `unsafe`: SnapShots (T3's both-Shift
capture) needs a low-level keyboard hook, the foreground window, `PrintWindow` and UI Automation,
which are Win32 and COM calls. It is a new small crate rather than more code in `ochre-webview`
(which is about WebView2) so each unsafe crate keeps one job. Same rules as the others: its own
`[lints]`, `unsafe_op_in_unsafe_fn` denied, a `// SAFETY:` comment on every block, a safe API
(`watch_modifier_pair`, `foreground_window`, `capture_window`, `accessibility_tree`, `flash`).
The hook only observes keys and ignores injected ones; deciding when a press counts is pure code
(`chord`) with its own tests. Off Windows the crate answers "nothing".
Consequences: A protocol call that the browser rejects loses its error text (WebView2 reports only
an HRESULT). Protocol sessions of a page are the browser's own, so emulation lasts as long as the
view. Tests use the fake view's scripted protocol.

## ADR-030: Workflows run T3's scripts on the real Effect v4, in an embedded QuickJS
Status: accepted (2026-12-10)
Context: T3's workflows are `.ts` files written as Effect v4 generator programs (`Effect.fn`,
`Schema`, `Option`, `Duration`, `Schedule`) against a `T3` API, and T3's own skill and docs teach
agents to write them. Ochre has no JS runtime. The options were a shim implementing the used subset
of Effect and Schema in Rust or JS, or running the real library.
Decision: Spike (2026-12-10): `rquickjs` 0.15 (quickjs-ng) builds with MSVC here; `oxc` 0.162
(parser, semantic, transformer, codegen) strips TypeScript types; the real Effect 4.1.6 (MIT),
bundled with esbuild into one 385 KB script (`crates/ochre-workflows/js/effect.js`, licence in
`effect.LICENSE`, how to rebuild it in `effect.NOTICE`) loads in about 75 ms in a debug build and runs
`Effect.fn` generators, `Effect.all`, `Effect.sleep`, `Schema.Struct` decoding, `Option` and
`Duration`. So Ochre runs the real library, and a script runs unchanged. A small prelude
(`js/t3.js`) builds the `T3` API on top of it; a polyfill adds `TextEncoder`/`TextDecoder` and a
timer queue the host drives. The journal and replay are Ochre's own: T3 replays a body over
`effect/workflow`'s durable machinery; Ochre replays it over a SQLite journal of its own
(`<home>/workflows.sqlite`, kept apart from the event log as scheduled tasks are): each named
primitive asks the host for its stored result first, and one with nothing stored writes an open
row and never completes, so the drive ends when the runtime has nothing left to do. A wake writes
the result and drives the body again from the top, in a fresh context.
Consequences: A bundle of a third-party library is vendored (regenerate it when T3 moves Effect).
Each drive pays the load of the bundle (tens of milliseconds in release). Scripts cannot import
Node built-ins (`node:fs`, `node:crypto`), only relative files in the workflows folder; T3 allows
the former. `store.transaction` is undone by a log rather than isolated. A signal's value is
checked against a wait's schema when the run reads it, not when it is sent.

## ADR-031: The browser client builds `ochre-ui` for wasm32; the crate split it needs
Status: accepted (2026-12-10); implements ADR-020's browser client
Context: Phase 7.4 serves a rune build of the UI to a browser or phone. Nobody had checked that
rune's web target, rune-kit and Ochre's own pure crates build for `wasm32-unknown-unknown`.
Decision: Spike (2026-12-10, `crates/ochre-web-spike`, a workspace member left out of
`default-members`; `cargo build -p ochre-web-spike --lib --target wasm32-unknown-unknown`).
- rune at rev 95ec635 builds for the browser: `cdylib` plus `#[wasm_bindgen(start)] rune::run`, the
  `wasm32-unknown-unknown` target from rustup, `wasm-bindgen-cli` at the version in `Cargo.lock`
  (0.2.130 now; `cargo install wasm-bindgen-cli --version <lock> --locked`). `native-file-dialog`
  must be off: the workspace's `rune` entry turns it on, so the web crate names rune itself.
- `rune-kit` with `markdown`, `mermaid` and `math` builds and links (math runs a bundled
  `ratex-math.wasm` in a Web Worker in the browser; rune-kit already carries the wasm-bindgen glue).
- `image` (png, jpeg, gif, webp, ico, bmp), `resvg` (no default features) and `pulldown-cmark`
  build for wasm32. `ochre-i18n` builds as is (icu_* are pure Rust; `sys-locale` compiles and finds
  no locale on wasm32-unknown-unknown, so the browser client must pass `navigator.language`
  instead of calling the OS lookup). `ochre-core` builds once `uuid` gets its `js` feature on
  wasm32 (no OS random source); that is a target-only dependency in `ochre-core`.
- Release size, with the workspace's thin-LTO release profile and no `wasm-opt`: 13.0 MB raw, 5.2 MB
  gzipped for the spike (rune with its embedded fonts, kit Markdown with Mermaid and math, the
  icu data of `ochre-i18n` is not yet linked in by the spike). `web-build.sh` sets `opt-level=s` and
  can run `wasm-opt -Oz`, which should bring it down; to be measured on the real client.
- `ochre-engine` does not build for wasm32 and should not be made to: `ring` (through `ureq`),
  `rusqlite` bundled C, `portable-pty`, `win32job` and the Windows pieces all need an OS.
- Not run: a browser needs WebGPU or WebGL2, and none was driven here (TESTING-LATER).
Consequences: The web client is `ochre-ui` split into a platform-free part and a shell. The
platform-free part (`ochre-ui` pages and widgets) may depend on `ochre-core`, `ochre-i18n`,
`ochre-wire`, rune and rune-kit, and on nothing from the engine; what it needs from the engine
(`ThreadSummary`, `ThreadView`, file and diff DTOs, terminal frames, settings types) moves to
`ochre-wire` as serde types, with the engine re-exporting them so nothing else changes. The shell
holds what is native (`ochre-webview`, `rodio`, toasts, file dialogs, `std::fs` and process use,
the in-process `Ochre`) behind a `Platform` trait, selected by `cfg(target_arch)`. Dependencies
that only the shell needs go under `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`.
`ochre-wire` is pure serde so it builds for wasm32 and native alike (the spike crate depends on it
to keep that true). 7.3's `Client` interface is the seam between the two halves.

## ADR-032: Reachability is the owner's setting, offered only where Ochre answers
Status: accepted (2026-12-11); implements ADR-020's LAN, Tailscale and tunnel routes
Context: T3 lets the person who starts the server expose it (Network access, Tailscale HTTPS, T3 Connect) and treats routes as
untrusted hints (docs/internals/05_remote.md). Ochre has no relay, so the routes are a private-network listener, `tailscale serve` and a
`cloudflared` tunnel it supervises.
Decision: (1) The host routes (`/rpc`, `/api/auth/*`, `/pair`, `/.well-known/ochre/environment`) get their own listeners: loopback on a
remembered port (what Tailscale and the tunnel point at) and, with Network access on, each private IPv4 address of a real adapter on the
same port. MCP and the hooks are never on them. A listener beyond loopback closes clients that are not on a private network themselves, and
closes its connections when it is switched off. (2) Network settings change through the owner token from loopback only (`/api/network`), never
through a paired session, even an admin one: T3 says exposure is controlled where the server process runs. (3) A route is offered for pairing
only after something answered on it as this Ochre; a pairing link never falls back to loopback (the CLI refuses, the dialog says "this machine
only"). (4) Plain-HTTP pairing is allowed from loopback and private-network peers, as T3 does for a LAN (Phase 7.2 refused every other machine);
a proxy that says `http`, or a public peer, still needs `ochre auth insecure on`. (5) Failed pairing attempts are braked per client (10 a minute,
100 in all, 429 with `Retry-After`).
Consequences: Turning things on and off needs no restart. Tailscale's route and the named tunnel's service must point at the same host port,
which is why it is remembered. `cloudflared` and `tailscale` are found on PATH (`OCHRE_CLOUDFLARED_BIN`, `OCHRE_TAILSCALE_BIN`) and never installed.


## ADR-033: The window talks to the engine through a `Client`; one typed method table, a link, and a replica
Status: accepted (2026-12-15); implements ADR-031's "7.3's `Client` interface is the seam"; plan in the Phase 7.3 notes of HANDOFF
Context: Phase 7.3 moves `ochre-ui` off `ochre-engine` so the same pages run in a browser or against a remote Ochre. The UI calls about 280
facade methods, reads state synchronously while painting and imports about 340 engine types.
Decision: (1) A new crate `ochre-client` (no engine dependency, builds for wasm32) holds `Client`, `Link`, the replica driver, thread watches and
`ClientUpdate`; `ochre-host` and `ochre-ui` depend on it. (2) Shared types grow `ochre-wire` (no sibling `ochre-model`): the wire crate already is
the engine-free serde crate every client links, a second crate would only add a name, and ADR-031 only fixes the wasm-clean rule. Split it later
if it gets unwieldy. (3) "Local" is a transport, not a second implementation: `ochre_host::local::link` runs the same `Session` and the same
dispatcher a socket does over a pair of channels. A `Link` is that pair of channels (a struct, not a trait: a transport owns the other end and
pumps it), so the in-process and WebSocket windows cannot drift. (4) One method table, `ochre_wire::method_table!`, lists each wire method with
its parameter and result types and scope, and expands to the scope table, a typed struct per method (`Client::call::<method::Send>`) and the
host's dispatch. (5) Voice transcription stays host-side (`voice_transcribe`): cloud keys never reach a client. (6) A window that starts the owner
keeps the in-process link (the fast path); it attaches over the WebSocket only when an owner already runs (service, `ochre serve`, another window).
`OCHRE_UI_LINK=ws|local|auto` overrides. A window attached to another owner never stops it on close; a window that is the owner still stops the
agents when it closes, as today. (7) A state-changing answer carries `seq`, the log head it left, and the host sends every event up to it before
the answer, so a read after a call sees its change on every link. (8) Features of the engine a client may subscribe to (pollers, samplers) are
refcounted `Feeds`: the first watcher starts the work and the last stops it.
Consequences: Each later step moves one area of facade calls onto the wire and lowers the counts in `dev/boundary/ratchet.txt`; the headless
equivalence run (`dev/ui-scripts/run-all.sh`) guards that the window still looks the same. Paths and files that cross the wire become roots and
asset references in the steps that need them.

Amendment (S28, replica-backed reads): the window's project and thread lists, the open thread and every open side chat come from the client's replica, and the update stream is the client's (`Client::listen`), not `Ochre::subscribe`. The open thread is a `ThreadWatch` held by `AppState` and handed over when the selection changes, so the timeline arrives as events and text deltas, never again as a whole thread (a host test pins the bytes one more message costs, 2.1 KB in a thread of 2 messages and in one of 300). What the plan did not say: (1) opening waits at most 2 s for the thread's snapshot (`Client::thread_ready_blocking`) so the first frame is the thread, as before; past that the thread shows as loading and `refresh()` keeps the selection while the summary exists. This blocks the window's thread on the in-process link, where the snapshot is a hop away; the ws link (S31) should turn it into a spinner row. (2) A new `ClientUpdate::Summaries` becomes `Incoming::Summaries`: the notifier looks at threads from their summaries because a thread the window does not watch sends no turn events. (3) `has_live_session` is a wire method (`thread_has_live_session`) asked for the open thread only when its running state, pending approvals or children change, and the answer is cached in `AppState`; a summary field would go stale because the engine's session map is not event-driven. Unknown or failed counts as running, so the "provider is not running" notice never shows by mistake. (4) `AppState::thread_source` (`OCHRE_THREAD_SOURCE=engine`) reads the engine as before, for bisecting; it goes with the `Ochre` field in S29. Cost measured on the in-process link: a commit reaches the replica about 0.3 ms later than the engine's own update in a short thread and about 1.2 ms later in a thread of 1500 messages (the host computes the touched thread's summary per commit); reading the open thread costs less from the replica (1.0 ms against 1.8 ms for 3000 items).

Amendment (S29, split): `Ochre` does not leave `AppState` in one step. The facade calls are gone from the window except the debug switch, `local_window` and the MCP app driver (`AppRun` holds an `Ochre` because the driver answers an app's tool calls against the engine), but 127 `ochre_engine::` paths of about 70 items remain, and the web view side of the reverse channel (`html_render`, `automation`, `mcp_app::driver`) belongs in the window by design. The step is S29a (done: the leftover calls; `Platform::attachments_dir` for the four reads of the attachments folder, which are local-only), S29b (plain types and pure functions to wire), S29c (a host method per request the MCP app driver makes) and S29d (`ochre_ui::run(client, platform, rt, args)`, `ochre-engine` and `ochre-git` become dev-dependencies, the Engine debug branch is deleted).
Amendment (S29b, where the moved code went): plain types and pure functions went to `ochre-wire` as planned. Three things did not fit it. Std-only native code both sides use (`editors`, `snapshot`) went to `ochre-os`, which already holds the window's native pieces. Code only the window used (`terminal_links`, `assistant_streaming`) moved into `ochre-ui`. The web view side of the reverse channel (`PageLink`, `PreviewHost`, `HtmlHost`, the capture drive, the page bootstrap and the proxy of the capture view) needs tokio and a TCP listener, which wire must not have for wasm32, so it is a new small crate `ochre-page` without an engine dependency; the engine depends on it and re-exports each item at its old path. The same crate takes the MCP app driver in S29c.
Amendment (S29c, the MCP app driver): the plan's "a host method per request" is three new methods, not four, because `mcp_app_tool_info` was already one (S23). The driver does not call them itself: it takes an `AppBackend` (four methods, errors as the text the app is told), which the engine implements on `Ochre` for the timeline's picture and the window implements over the client for the live dialog. So the host runs one code path for both and the engine needs no knowledge of the window. The driver and the host protocol it serves moved into `ochre-page` with it. A request the app makes is `operate` scope: it acts through the thread's running session.
Amendment (S29d, the window's entry): `ochre_ui::run(client, platform, rt, args)` is the plan's signature. The window does not build its own link: the bin crate builds the engine, the host and the in-process link and hands the UI a `Client`, so the UI crate has no `ochre-engine`, `ochre-host` or `ochre-git` dependency (the first two are dev-dependencies for tests) and a remote client can use the same entry with another link in S31. The `OCHRE_THREAD_SOURCE` debug switch and the engine read path are deleted; the replica is the only source. Two things stay on the window's own machine and are listed as gaps: the Open in editor list (`ochre_os::editors` detects what is installed here) and `Platform::attachments_dir` reads (a remote window needs `asset_get`, already used by thumbnails).

Amendment (S27, the last state reads): the plan's `family_requests` push was not needed. Approvals under the open thread are rare and short-lived, so the window asks (`thread_family_requests`) only while a descendant's summary shows a pending request and drops late answers by a counter; a push would add a topic and a refcount for a card that shows a few times a day. `ThreadSummary` took `fork_turn`, `diff_turn` and `last_reply` instead of the window asking per thread; `last_reply` is cut at 600 characters and only children carry it, so a summary stays small. Known difference: the provider subagent bar counts from the thread's first turn (the summary holds one span), where the state read used the last turn's start; a subagent has one turn in practice.

Amendment (S25, thread commands): the plan's `launch_thread_in/as` are one wire method (`thread_launch`, with an optional thread id for the fan-out) and the host ignores `delegated_from` and `requested_by` on it, because a window starts threads as the user. The typed calls live in `ochre_client::threads` and keep the facade's names so a page reads as before. A sync read that only a dialog needs (`restore_isolated`, `sole_worktree`) is asked when the dialog opens instead of becoming a summary field, which would be recomputed for every thread on every event; the catalog is a slice and the prompt suggestion a per-thread fetch (the push only names the thread).

Amendment (S24, terminals): the plan's `TerminalView` trait and a `cells` field in the frame were not needed. The frame's runs already hold one
character per cell, so the client rebuilds the engine's grid exactly, and the window has one implementation (the client's mirror) instead of
two behind a trait. What the plan did not say and the step added: frames after the first carry only the changed rows (per-client row
fingerprints on the host), the first change after a quiet spell is sent at once so typing does not wait for the 50 ms tick, input to a terminal
travels on an ordered lane (calls on one session run concurrently otherwise, so keys could swap), and the login and setup terminals are
addressed by pseudo thread ids. Known limit: the scroll position belongs to the terminal on the host, so two windows share it.

Amendment (S31, the window picks its link): `ochre::desktop` looks for an owner first. `OCHRE_UI_LINK=auto` (the default) attaches over the WebSocket to the owner that answers on `endpoint.json` (the service, `ochre serve`, or another window, which is the owner of a self-owned home), after the CLI's `refuse_other_binaries` check, and only when none answers becomes the owner in this process and uses the in-process link; if taking the home fails because another process just took it, it waits up to 5 s for that owner and attaches. `local` always owns, `ws` needs a running owner (waits 5 s for one). A window never refuses because the service owns the home any more. Connection loss is T3's: cached lists stay on screen (the replica is kept), a band bottom-left (`connection_ui`) says "Connecting...", "Failed to connect. Reconnecting... Reason: ..." while the supervisor retries, and "Connection failed. Reason: ..." / "Client not supported" with a Reconnect button when the host refused or speaks another protocol (those states wait for the user, as T3's do). A blocking call fails at once with `Closed` while the link is down and gives up after 5 s. Opening a thread no longer waits for its snapshot: the pane shows a "Loading messages..." row until `ClientUpdate::Summaries` brings it. `Client::call_blocking` is deleted (S31, rest): `call_sync` is the same call for threads that are not the window's (voice backends, thumbnail decoders, capture upload), and UI-thread code asks with `AppState::call_then`/`engine_then`/`ask_then`/`ask_with_tx` (spawn, then a closure runs on the UI thread with the answer). What a page used to read in place is kept where the page can read it at once: in a slice (`Slices.scratch`), in the window's own lists (`workspace_root_of`), or in a cache that answers its old value while it asks again; settings writes go through one ordered queue in the client (`update_settings`, `flush_settings`). Four `Client` methods still block with the same 5 s bound because their callers need the answer in place (`preview_follow`, `preview_open`, `browser_history`, `new_thread_model`; private `call_bounded`), and so does the first thread's history at start-up (2 s, before the first frame).

Amendment (S33/S34, start-up cost, fallback and default): (1) Start-up on a 2,000-thread / 200,000-item home was 30 s because building thread summaries scanned every turn per field; `State` now indexes ids by thread (`ochre-core`), and from the moment its link exists a window needs about 145 ms more over the WebSocket than in process (target 150 ms, debug build; numbers in HANDOFF 7.3 S33). (2) The default is not flipped: `auto` attaches over the WebSocket when an owner runs and otherwise owns the home and uses the in-process link; `local` always owns; `ws` always uses the socket and, with no owner running, starts one in this process and attaches to it ("always remote"; the S31 text that `ws` needs a running owner no longer holds). (3) A window attached to an owner (`auto`) takes the home over when that owner is gone: the client's link supervisor asks a `Takeover` hook after the link has been down 3 s and after each failed attempt; the hook declines while the background service's launcher runs (it restarts its owner) or the owner lock is held, and otherwise becomes the owner and serves the existing link over a session in this process, so the replica, open thread and subscriptions continue through a second `Hello` and a resume. A `ws` window never takes over: it shows the band and reconnects when an owner returns.
