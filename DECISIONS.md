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

On Linux the folder is `$XDG_DATA_HOME/ochre`, by default `~/.local/share/ochre`, and it is chosen once, when Ochre starts.
Programs get the environment of the login shell (`ochre-os/src/shell_env.rs`), read in the background after the start, and a
profile may set another `XDG_DATA_HOME` there: Ochre's own data must not move with it. The shell's answer is kept in
`shell-environment.json` in the data folder for the next start (PATH and tool folders, no sockets or displays).
`OCHRE_SHELL_ENV=0` leaves the environment as it was inherited.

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
Amended 2026-12-25: Linux is supported and tested (ADR-036 and HANDOFF, "Linux"). macOS must still compile only.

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
A folder keeps the scratch index of its last checkpoint (`ochre-git/src/kept_index.rs`), so the next one
reads only the files that changed. T3 keeps one per thread; here the threads of a folder share it. What is
in doubt leaves the index and is read again: a checkpoint must equal one made from nothing.
A message waits 5 seconds at most for the checkpoint before its turn (T3 as well). After that the turn
starts without one and says that its files cannot be reverted, while the files are read to the end so
that the next checkpoint is fast.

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
Decision: Spike (2026-12-10, a crate since replaced by `ochre-web`, ADR-034).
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
only"). (4) HTTPS (Tailscale Serve or a tunnel) is the supported route. Plain HTTP from another machine, pairing and paired sessions alike, is refused
until the owner allows it with `ochre auth insecure on` (decision D5; this item first allowed it on private networks, as T3 does). A private
or Tailscale address makes no exception. (5) Failed pairing attempts are braked per client (10 a minute, 100 in all, 429 with `Retry-After`); a good
link always pairs.
Consequences: Turning things on and off needs no restart. Tailscale's route and the named tunnel's service must point at the same host port,
which is why it is remembered. `cloudflared` and `tailscale` are found on PATH (`OCHRE_CLOUDFLARED_BIN`, `OCHRE_TAILSCALE_BIN`) and never installed.

Amendment 2026-12-22, the remote-access security review (branch `fix/remote-security`; each rule has a `sec_` test in `ochre-host/src/sec_tests.rs`):
- **The owner is told by the listener.** The owner token exists only on `endpoint.json`'s loopback port (`router_with_web`). The listeners a tunnel, Tailscale and the
  network reach, the loopback one included, run `network_router`, which has no owner token and its own tickets. So a token read from `endpoint.json` opens nothing
  remotely, before or after a Revoke. A proxy connects from loopback, so the peer's address proves nothing and is not asked. As a second line, the owner's port and
  `/mcp` refuse a request whose `Host` is not this machine's or that carries a proxy header (`access::came_directly`): a header can only take trust away. What still
  gets past: a raw TCP forward that somebody points at the owner's port, and any program that already runs as the user. The token is not replaced on Revoke: it works
  only here, where whoever could use it can read the new one, and a change would break every configured agent.
- **A paired session names no path of its own choosing.** Known folders (projects, tracked folders, worktrees) are compared as text before the disk is touched; opening
  a network share signs the user in to its server. Git runs only in a known folder itself, and the commit probe allows it no transport, whatever `safe.directory` says.
- **Keys are for admins.** Command lines, MCP server arguments and addresses, sign-in links and codes, and policy variables are left out for a session without `admin`.
  A saved key or a forge sign-in goes only to the host it is for.
- **A browser proves itself with two halves**, the HttpOnly cookie and a key in its origin's `localStorage` (`x-ochre-page`), because a cookie goes to every port of a host.
- **Revoke** acts at once even when it cannot be saved, and then says so. It cancels every unused link the session could have made (all of them for "Revoke others").
- **Nothing outlives Ochre.** The Serve route is taken down on a clean exit. With a named tunnel on, a taken host port is waited for, not moved away from.

## ADR-033: The window talks to the engine through a `Client`; one typed method table, a link, a replica and a Platform
Status: accepted (2026-12-15), final text 2026-12-17 (7.3 done); implements ADR-031's "7.3's `Client` interface is the seam"; plan and step log in HANDOFF 7.3
Context: Phase 7.3 moves `ochre-ui` off `ochre-engine` so the same pages run in a browser or against a remote Ochre. The UI called about 280
facade methods, read state synchronously while painting and imported about 340 engine types.
Decision:
1. **`ochre-client`** (no engine dependency, builds for wasm32) holds `Client`, `Link`, the replica driver, thread watches and `ClientUpdate`;
   `ochre-host` and `ochre-ui` depend on it. Shared types grow `ochre-wire` (no sibling `ochre-model`; split it if it gets unwieldy). Std-only native code both
   sides use (`editors`, `snapshot`) sits in `ochre-os`; the web view side of the reverse channel (needs tokio and a TCP listener) and the MCP app driver sit
   in `ochre-page`, which the engine depends on and re-exports.
2. **One transport, one dispatcher.** "Local" is a transport, not a second implementation: `ochre_host::local::link` runs the same `Session` and dispatcher a socket
   does over a pair of channels. A `Link` is that pair (a struct, not a trait: a transport owns the other end and pumps it), so the in-process and WebSocket
   windows cannot drift (`dev/ui-scripts/parity.sh` runs every script on both and compares against one baseline).
3. **One method table**, `ochre_wire::method_table!`: each wire method with its parameter and result types and scope; it expands to the scope table, a typed struct per
   method (`Client::call::<method::Send>`) and the host's dispatch. `Scope::Owner` is never in `Scope::ALL`: no paired session carries it, so the
   owner-only methods (Sharing and Network, the endpoint token) only work for the owner's own window or loopback with the owner token.
4. **Read-your-writes.** A state-changing answer carries `seq`, the log head it left; the host sends every event up to it before the answer, so a read after a call
   sees its change on every link. Reads the page makes while painting come from the client's replica and slices; what a page used to read in place is kept where it
   can be read at once (a slice, the window's own lists, or a cache that answers its old value while it asks again). Everything else is a call that runs off the UI
   thread and hands its answer to a closure on it (`call_then`, `engine_then`, `ask_then`, `ask_with_tx`); settings writes go through one ordered queue.
   Four `Client` methods still block with a 5 s bound (`preview_follow`, `preview_open`, `browser_history`, `new_thread_model`), and so does the first thread's
   history at start-up (2 s, before the first frame).
5. **The replica.** The window's project and thread lists, the open thread and every side chat come from the replica; the open thread is a `ThreadWatch`, so the
   timeline arrives as events and text deltas, never again as a whole thread. `ThreadSummary` carries what pages read per thread (notice, timing, fork and diff turns,
   last reply for children) so a thread the window does not watch still drives notifications. Opening a thread shows a "Loading messages..." row until its
   snapshot arrives. Terminal frames after the first carry only changed rows, input travels on an ordered lane, and the login and setup terminals are addressed by
   pseudo thread ids (the scroll position belongs to the host's terminal, so two windows share it).
6. **Feeds.** What a client may subscribe to (process monitor, host resources, port scanner) is a refcounted topic in the engine's `Feeds`: the first watcher starts the
   work and the last stops it. Voice transcription stays host-side (`voice_transcribe`): cloud keys never reach a client.
7. **Choosing the link** (`ochre::desktop`, `OCHRE_UI_LINK=auto|ws|local`). `auto` (the default) attaches over the WebSocket when an owner already runs (service,
   `ochre serve`, another window) and otherwise owns the home and uses the in-process link, which is faster; `local` always owns; `ws` is always remote (it starts an
   owner in this process when none runs, and attaches to it). A window attached to another owner never stops it on close; a window that is the owner still stops the
   agents when it closes. The default is not flipped to always-remote: from the moment its link exists a ws window needs about 145 ms more than an in-process
   one (target 150 ms, debug build), but the in-process window also skips the loopback hop for every later call.
8. **Failure.** Cached lists stay on screen while the supervisor retries; a band bottom-left (`connection_ui`) says "Connecting...", "Failed to connect. Reconnecting...
   Reason: ..." or, when the host refused or speaks another protocol, "Connection failed" / "Client not supported" with a Reconnect button. A blocking call fails at
   once with `Closed` while the link is down. A window in `auto` mode takes the home over when its owner is gone: the link supervisor asks a `Takeover` hook after 3 s down
   and after each failed attempt; the hook declines while the service launcher runs or the owner lock is held, otherwise becomes the owner and serves the existing link,
   so the replica, open thread and subscriptions continue through a second `Hello`. A `ws` window never takes over.
9. **`Platform`** (`ochre_ui::platform`) is everything native or private to the client machine that the pages need: background jobs (`spawn`, `spawn_blocking`; the window
   holds no tokio `Handle`), sound and system toasts, the keyboard (`virtual_key`, `key_down`, `watch_modifier_pair`), the PATH offer, the speakers (`audio_output`),
   web views (`view_factory`), Snap Shot capture and power, the voice fake, an environment lookup, the home folder and files (`read`, `write`, `write_atomic`, `append`,
   `copy`, `list_dir`, `is_file`/`is_dir`/`exists`, ...), and the data folder for client-private files (composer memory, terminal layouts, drafts, welcome selection,
   remembered repositories). `NativePlatform` is the desktop's and lives in the `native` module, which is not built for wasm32, together with ochre-os, ochre-voice and
   rodio as native-only dependencies; `StubPlatform` answers "nothing here" for tests and for the browser build until it has a platform of its own. Engine-side effects stay host-side
   behind wire methods: `editor_open`, git, terminals' processes, and the list of installed editors (`editors_available`: a window on another machine lists the host's
   editors, not its own).
Consequences: Each step moved one area of facade calls onto the wire and lowered the counts in `dev/boundary/ratchet.txt` (now 0 facade calls and no engine path); the
headless equivalence run (`dev/ui-scripts/run-all.sh`, 165 trees) guards that the window looks the same on both links. `ochre-ui` still does not build for wasm32: what stops
it is listed in HANDOFF 7.3 as 7.4's starting point.

Amendment 2026-12-21, reconnects (branch `fix/reliability`):
- **Request keys** (`ochre_wire::request_key`). A request that creates or sends something carries an idempotency key: `Client::call` makes one UUID per call for the methods in
  `KEYED` (messages, threads, projects, answers, git actions, comments, scheduled runs, imports, ...). A call the socket left unanswered no longer fails at once: it stays
  pending and the client asks again, under the same key, right after its resume `Subscribe` on the next connection. The host runs the work once and gives every ask the first
  result, an error too; an ask that arrives while the first run is still going waits for it. The caller sees one slow call, so no page needed a change.
- *Scope.* A key belongs to the session that sent it (the owner, or one paired session) and to one method and parameters; anything else under it is refused. A list of methods,
  not "every write": the host keeps the results, so they must be small and hold no secret (`access_create_grant` is left out), and repeating a call that only sets a value is harmless.
  So `queue_resume` (it can send a message again) and `thread_move_workspace` (it can make a folder, and a second run is refused or stops the session the first one's message started)
  have a key; `thread_group_set` and `thread_group_edit` only set a value and have none. A launch into a group is a `thread_launch`, which had one.
  Unkeyed calls fail as `Closed` when the connection drops, as before, and nothing retries them. Terminal input and the browser queues are streams and are not repeated.
- *Retention.* In memory in the owner process, shared by its sockets (`ochre_host::answers`): 10 minutes after the request finished, 512 at most, the oldest finished one first,
  never one that still runs. A client asks again only within 5 minutes, and only a host with the same `host_id` (new with each owner process) that announces the `request-keys`
  feature. After an owner restart or a takeover the call fails as `Closed` and the timeline says whether the message arrived. Persisting keys with the event log was not worth
  a table and a write per request for that case.
- *What stays open.* A person who sends again after the call itself gave up (120 s without a connection, or the restart above) makes a new request; by then the replica is back
  and shows what happened. Calls made while the link is down still fail at once: they never left, so repeating them is safe.
- **Roles.** `Client::host_claim` remembers the role; each new connection claims it again and reports the shown tabs again, until `host_release`. A browser page never claims
  (its `Platform` has no web views), so there is nothing to claim again. A repeated claim names its window and asks `again`: it replaces nobody or the window's own dead socket, never
  another window that took the role meanwhile (a first claim still takes it from anyone). A change of window drops the engine's page links, so the next tool call attaches anew.
- An answer names a seq only when this socket was sent every event up to it. It used to be named after a 2 s wait too, and the client then skipped those events when they came.

Amendment 2026-12-22, the browser page (branch `feat/web-block-c`):
- **What a page keeps belongs to one pairing.** The ticket and `/api/auth/session` answers name the home and the session, and the page's copy (lists, 5 threads, drafts) is read and written only for that pair. A cookie is HttpOnly and is replaced without the page knowing, so the identity comes from the host's answer, and the pairing page drops the mark itself. While the host is away the last accepted identity counts.
- **A copy is discarded, not migrated**, whenever the build differs: a resume never sends again what an older decoder dropped.
- **Calls made while the link is down still fail at once** (above), except a person's message in a page, which waits up to 15 s before it leaves. The wait is the page's (`ochre_ui::outage`), before the call, so a keyed request is still made once.
- **Attachments of a page travel over HTTP**, not the socket.

How it differed from the plan, and why (history):
- Replica-backed reads (S28). Opening a thread waited at most 2 s for its snapshot at first (the ws link made it a spinner row, S31); `has_live_session` is a wire method asked
  only when the thread's running state, approvals or children change, because a summary field would go stale (the engine's session map is not event-driven); the engine read path
  and its `OCHRE_THREAD_SOURCE` switch were deleted with the `Ochre` field. A commit reaches the replica about 0.3 ms (short thread) to 1.2 ms (1,500 messages) after the engine's own update.
- Reads that became asks (S25, S27). The plan's `family_requests` push was not needed: approvals under the open thread are rare, so the window asks while a descendant's summary shows
  a pending request. Thread launch is one wire method (`thread_launch`), and the host ignores `delegated_from` and `requested_by` on it because a window starts threads as the user. A sync read
  only a dialog needs is asked when the dialog opens instead of becoming a summary field. Known difference: the provider subagent bar counts from the thread's first turn.
- Where moved code went (S29b, S29c). Three things did not fit `ochre-wire`: std-only native code (to `ochre-os`), code only the window used (into `ochre-ui`), and the web view side of the
  reverse channel and the MCP app driver (to the new `ochre-page`, behind `AppBackend`, with one host code path for the timeline's picture and the live dialog).
- Entry (S29d). `ochre_ui::run(client, platform, args)`: the bin crate builds the engine, host and link and hands the UI a `Client` and a `Platform`, so the UI crate has no
  `ochre-engine`, `ochre-host` or `ochre-git` dependency outside tests, and a remote client can use the same entry with another link.
- Terminals (S24). The plan's `TerminalView` trait and `cells` field were not needed: a frame's runs already hold one character per cell, so the client rebuilds the grid exactly.
- Start-up (S33). A 2,000-thread, 200,000-item home took 30 s to its first frame because building thread summaries scanned every turn once per field; `State` indexes ids by thread now
  (3.8-4.3 s local, of which 3.2-3.8 s is the engine opening; 0.7 s ws against a running owner).
- Platform (S35). The seam grew from `data_dir` and `host_is_local` as areas moved (power, sound, toast and capture in S20, attachments in S29), and was finished last. `ochre-webview`
  (the `ViewFactory` and `View` traits, `ViewSpec`, `Bounds`, the fake) stays a plain dependency because it builds for wasm32; only the WebView2 factory and the window glue are native.
  The dictation engine (`voice_ui`, `voice_page`, `ochre-voice`'s capture and Whisper) is not behind a trait: it is native-only and stays so until 7.4 decides between a browser microphone
  and leaving dictation out.

## ADR-034: The browser client: compile-time gating, one supervisor, files beside the program
Status: accepted (2026-12-24); implements ADR-031 and ADR-020's browser client. Step log in HANDOFF 7.4.
Context: The host is reachable (ADR-032) and the window already talks through a `Client` (ADR-033). A browser needs the same UI,
a way to get its files, and protection a loopback-only API did not need.
Decision:
1. **One UI, gated at compile time.** `ochre-web` is `ochre-ui` compiled to wasm32 with a `Platform` of its own. What needs an
   operating system sits under `ochre-ui/src/native/` or `cfg(not(target_arch = "wasm32"))`; what differs at run time asks
   `Platform::capabilities()` or `Platform::browser()`. Voice modules become empty shells. `ochre-page` builds for wasm32 too, so
   the reverse-channel code is shared and a page simply never claims the web view roles.
2. **The reconnect supervisor is one piece.** `ochre_client::supervisor` is generic over `Transport`, `Socket` and `Clock`; the
   native WebSocket and the page's are thin implementations. Retries, backoff and liveness have one owner.
3. **Serving.** The host serves static files at `/` and `/app/` from a folder: `--web-dir` or `OCHRE_WEB_DIR`, `web` beside the
   program, `web` in the data folder. The files are not embedded, so a normal build needs no wasm toolchain; the release zip and
   MSI carry the folder (`packaging/package.ps1`). `dev/web-build.sh` writes the version into `version.txt` and the host serves
   only a folder of its own version. A page that outlives an update learns the host's version from `Hello`
   (`version:x.y.z`) and asks to be reloaded; a window of its own takes any version and checks only `PROTOCOL`.
4. **Auth hardening.** Public static files hold no secrets. A browser request's `Origin` must be the host's own on the socket and
   on every request that changes something; `index.html` carries a CSP without inline script; a session is an HttpOnly cookie plus
   a key in the origin's `localStorage`; plain HTTP from another machine is refused unless the owner allows it (ADR-032). The
   offline copy (lists and the last 5 threads) is dropped on sign-out, revoke, another home or session, and after 30 days.
5. **Not supported in a page:** the preview browser, live HTML and MCP app dialogs (timeline rows show their stored pictures),
   Snap Shot, dictation, native notifications and sounds beyond the browser's own, host-only actions (open in an editor,
   network settings), queued settle, snooze, pin and approvals while offline, and push while the page is closed.
Consequences: A release build of the page is about 12 MB gzipped, fetched once per version. Packaging needs Git Bash, Python, the
wasm32 target and the exact `wasm-bindgen` CLI; `-NoWeb` leaves the page out. CJK and emoji have no font in a page.

## ADR-035: The window is still; only what floats or is dragged moves
Decided 2026-12-24. rune springs every layout change and fades every new element for about a third of a second unless told not
to, so switching a thread, a page or a Settings section moved for 0.3 to 0.8 s. T3's switches are instant.
1. `ochre-ui` `motion.rs` is the one place that decides. The window's content is `still`: layout, rows, colours, and what appears or
   goes land at once. Hover colours keep rune's 0.1 s fade out.
2. What opens over the window (menus, dialogs, the palette, toasts) is `floating`: `view.rs` gives every overlay a 120 ms fade in
   and a 100 ms fade out. A new dialog needs nothing of its own. rune draws its own tooltips.
3. What explains itself by moving says so where it is drawn: `following` for a dragged sidebar row and a swiped one, `panel`,
   `beside` and `over_drawer` for T3's panel animation setting, and the switch that was just pressed.
4. The numbers are one constant (`PACE`), so they could become a setting. The system's Reduce Motion wins over all of it, in rune.

## ADR-036: Linux gets one AppImage that needs glibc and little else
Decided 2026-12-25.
1. **One file, one program.** `packaging/appimage.sh` packs `ochre`, the `web` folder (ADR-034), the skill and the notices with the
   static runtime, which needs no libfuse on the user's system. `ochre-app` is a link to `ochre`, which goes by the name it was
   started with. `AppRun` opens the window without arguments and is the command line with any.
2. **No bundled libraries, no `LD_LIBRARY_PATH`.** Agents, editors and terminals are children of Ochre and would inherit it. Only
   glibc and libgcc_s are needed to start. libstdc++ is linked in; ALSA and xkbcommon load at their first use through generated
   stand-ins (`packaging/linux/lazy-lib.py`), so `ochre serve` runs on a server without either; X11, Wayland, EGL and Vulkan are
   looked up at run time already. The script fails when a new library becomes necessary. A plain `cargo build` links as usual.
3. **Built on Ubuntu 22.04** for its glibc 2.35. musl systems are out of scope.
4. **The mount outlives the first process.** The runtime unmounts when the last process that inherited its pipe is gone, so an owner
   that a command left running keeps its files. A path that is stored for later must still be the AppImage's own, not the mount's.
5. **Updates.** Ochre does not look for new versions of itself on any system. The AppImage carries update information for the tools
   that do, and each release has the `.zsync` file they read.
