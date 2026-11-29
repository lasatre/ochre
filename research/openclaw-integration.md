# OpenClaw: how a third-party app (T3 Code) can be driven by an OpenClaw agent

Researched 2026-11-28 from primary sources only. Abbreviations:
- O = https://github.com/openclaw/openclaw/blob/main/ (each `docs/x/y.md` is also served at `https://docs.openclaw.ai/x/y`)
- API = GitHub REST API `https://api.github.com/repos/openclaw/openclaw`

## Identity

| Fact | Value | Source |
|---|---|---|
| Official repo | `openclaw/openclaw`, MIT, ~395k stars, pushed 2026-11-29 | API |
| What it is | "open-source AI assistant that runs on your own computer and meets you in the channels you already use: Discord, iMessage, Slack, Teams, Telegram, WhatsApp, and 20+ more", with a Gateway process | O`README.md` |
| Steward | OpenClaw Foundation, a 501(c)(3). No paid tier. | O`README.md` |
| Install | `npm`/installer scripts. Node 24.16+ / 26.1+. Gateway default port 18789 (seen in hook examples). | O`README.md`; O`docs/automation/cron-jobs/webhooks.md` |
| Former names | Partly confirmed in the repo: legacy `metadata.clawdbot` skill frontmatter ("no longer read" since July 2026), the `openclaw clawbot` alias namespace, and a `@clawdbot/lobster` patch. I found no "Moltbot" string in the files I read. | O`docs/tools/skills.md` (Gating note); O`docs/cli/clawbot.md`; tree `patches/@clawdbot__lobster@2026.10.1.patch` |

Several GitHub search hits (jacobtomlinson/openclaw, Bandwidth/openclaw, etc.) are **forks**. Use `openclaw/openclaw`.

## Integration surfaces (OpenClaw-side), in order of fit for "agent drives T3 Code"

### 1. MCP servers (best fit): OpenClaw acts as the MCP client
- "an MCP server exposes tools, resources, and prompts, and OpenClaw connects to it and makes those tools available to your agents." Definitions live under `mcp.servers`. Tools still go through tool-profile and tool-policy controls. (O`docs/tools/mcp.md`)
- Transports: **Stdio, SSE, Streamable HTTP**. A definition has either `command` or `url`, never both. (O`docs/tools/mcp.md`; O`docs/cli/mcp/transports.md`)
- Adding a server: `openclaw mcp add <name> --url https://…/mcp --transport streamable-http [--include 'a,b_*']` or `--command node --arg …`. Verify with `openclaw mcp doctor <name> --probe`. (O`docs/tools/mcp.md`)
- Auth: static `headers` (e.g. `Authorization: Bearer ${MCP_TOKEN}`), or `auth: "oauth"` with `openclaw mcp login <name>`. OAuth redirects to `<gateway.publicOrigin>/oauth/mcp/callback` or to the Gateway's loopback address. `oauth.identity: "per-requester"` gives a separate account per chat sender. While OAuth is on, static Authorization headers are ignored. (O`docs/cli/mcp/transports.md`)
- Server `instructions` from MCP initialize are injected, **capped at 2,000 chars per server** (Claude CLI loopback gets the full text). (O`docs/tools/mcp.md`)
- Honoured hints: `supportsParallelToolCalls`, and the `readOnlyHint` annotation (Codex parallelism). Approvals: tools "without safety annotations" are checked in stricter modes. You can set `--approval approve|prompt|auto` per server. (O`docs/cli/mcp/transports.md`; O`docs/tools/mcp.md` "Approvals")
- `isError: true` content is passed to the agent. `outputSchema` validates successful results only. Schemas default to draft-07. (O`docs/tools/mcp.md` "Troubleshooting")
- URL-mode elicitation (`-32042`) produces a "Sign in"/"Connect <server>" button in direct chats. Form-mode elicitation needs the MCP Apps host. (O`docs/tools/mcp.md`)
- Tool catalogs are cached. A first-time discovery waits up to a 10 s default deadline. Failed servers retry with backoff from 30 s up to 10 min. (O`docs/tools/mcp.md`)
- Local `claude-cli` turns see tools as `<server>__<tool>` via the Gateway's MCP bridge. (O`docs/tools/mcp.md`)

### 2. MCP Events: push status into OpenClaw automations
- The bundled opt-in `mcp-events` plugin implements the **OpenAI webhook profile**: MCP protocol `2026-07-28` with `server/discover`, `events/list`, `events/subscribe` and `events/unsubscribe` over Streamable HTTP, delivered as signed webhooks to a public HTTPS `callbackOrigin`. "Polling, push streams, and the draft's `gap` and `terminated` webhook notifications are not part of this profile." (O`docs/automation/mcp-events.md`)

### 3. Skills (SKILL.md): teach the agent *when and how* to use your tools or CLI
- Format: a directory with `SKILL.md`, YAML frontmatter `name` (lowercase-hyphen) plus `description` (one line, <160 chars), then Markdown instructions. It follows the AgentSkills spec (agentskills.io). `{baseDir}` resolves to the skill folder. (O`docs/tools/creating-skills.md`; O`docs/tools/skills.md` "SKILL.md format")
- Optional keys: `user-invocable`, `disable-model-invocation`, `command-dispatch: tool` plus `command-tool` (a slash command that bypasses the model), and `homepage`. (O`docs/tools/skills.md`)
- Gating goes through `metadata.openclaw` (JSON5): `requires.bins`, `requires.anyBins`, `requires.env`, `requires.config`, `os`, `always`, `primaryEnv`, and `install` specs (brew/node/go/uv/download). (O`docs/tools/skills.md` "Gating")
- Load roots by precedence: `<workspace>/skills`, then `<workspace>/.agents/skills`, then `~/.agents/skills`, then `<state-dir>/skills`, then workshop, bundled, and finally extraDirs plus plugin skills. (O`docs/tools/skills.md` "Loading order")
- Distribution: ClawHub (`openclaw skills install @owner/<slug>`, `git:owner/repo@ref`, `skills-sh:…`, local path). Publish with `clawhub sync`. (O`docs/tools/skills.md` "Installing from ClawHub")
- Each eligible skill adds about 24 tokens plus the lengths of its name, description and location to the system prompt. Skills are snapshotted at session start, so a new skill needs `/new` or a restart unless the watcher picks it up. (O`docs/tools/skills.md` "Token impact", "Snapshots and refresh"; O`docs/tools/creating-skills.md`)

### 4. Plugin bundles: ship skills and MCP config as one installable pack
- `openclaw plugins install ./dir|.tgz|marketplace` accepts **Agent Plugins, Codex, Claude, and Cursor** bundle formats and maps their `skills/` and MCP config into native features. A Claude-layout bundle uses `.mcp.json` and exposes "supported stdio tools". The Agent Plugins format uses `mcp.json` with the 1.0.0 `$schema`, and there `.mcp.json` is **not** read. (O`docs/plugins/bundles.md`)

### 5. Native plugins (TypeScript, in-process)
- `defineToolPlugin` from `openclaw/plugin-sdk/tool-plugin`, scaffolded with `openclaw plugins init`. Needs Node 24.22.1+, TypeBox, and `openclaw >=2026.5.17`. Plugins can also ship `skills` via `openclaw.plugin.json`. (O`docs/plugins/tool-plugins.md`; O`docs/tools/skills.md` "Plugins and skills")
- "External apps should not import `openclaw/plugin-sdk/*`." Plugins run *inside* OpenClaw. (O`docs/gateway/external-apps.md`)

### 6. Gateway WebSocket protocol: your app talks *to* OpenClaw
- "WebSocket, text frames, JSON payloads. First frame **must** be a `connect` request." Frames: `{type:"req", id, method, params}`, `{type:"res", id, ok, payload|error}`, `{type:"event", event, payload, seq?, stateVersion?}`. Pre-auth frames are capped at 64 KiB. (O`docs/gateway/protocol/transport.md`)
- Handshake: a `connect.challenge` nonce, then `connect` with `minProtocol/maxProtocol: 4`, a `role` (`operator` | `node` | `worker`), `scopes`, `caps`, `commands`, `auth`, and a signed `device`. (O`docs/gateway/protocol/handshake.md`)
- Schemas are TypeBox, published as `@openclaw/gateway-protocol` (with `protocol.schema.json`). The reference client is `@openclaw/gateway-client`, with stable packages pinned at `2026.8.1`. (O`docs/gateway/protocol.md`; O`docs/gateway/protocol/transport.md`; O`docs/gateway/external-apps.md`)
- External apps use `agent` plus `agent.wait`, `sessions.*`, and events. (O`docs/gateway/external-apps.md`)
- **Node role.** A device connects as `role: "node"` with a `commands` allowlist. It publishes agent-visible tool descriptors with `node.pluginTools.update` and skills with `node.skills.update`. The agent calls them through `node.invoke`. Both disappear on disconnect, and both require pairing approval. (O`docs/gateway/protocol/handshake.md` "Caps/commands/permissions"; O`docs/gateway/protocol/rpc-devices-nodes-and-approvals.md`)

### 7. Inbound webhooks: your app wakes the agent
- `POST /hooks/wake` (`{"text","mode":"now","agentId"}`) and `POST /hooks/agent` (`{"message", sessionKey?, deliver?, waitForCompletion?}`). Auth is a dedicated hook token via `Authorization: Bearer` or `x-openclaw-token`; `?token=` is rejected. "Wake text is a system event… Send only a short notification you control." (O`docs/automation/cron-jobs/webhooks.md`)

### 8. Other paths (context, not recommended for this goal)
- **ACP agents.** OpenClaw *spawns* external coding harnesses (Claude Code, Cursor, OpenCode, Gemini CLI…) through ACP. That makes OpenClaw a competing orchestrator, not a client of T3 Code. (O`docs/tools/acp-agents.md`)
- **CLI tools via `exec`.** The agent can shell out under exec approvals (`deny`/`allowlist`/`ask`/`auto`/`full`). (O`docs/tools/exec-approvals.md`)
- **`openclaw mcp serve`** is the reverse direction: it exposes OpenClaw conversations to other MCP clients, with `permissions_list_open`/`permissions_respond` as an approval model to copy. (O`docs/cli/mcp.md`)

## What T3 Code already has (local repo)

- An MCP endpoint at `https://<environment-address>/mcp` with OAuth (T3 Connect, an authorized browser, or a pairing code), plus read-only, supervised and full-access grants that last 30 days. (`docs/user/outside-agents.md` in this repo)
- Tools `t3_thread_launch`, `t3_thread_wait`, `t3_thread_read`, `t3_thread_send`, `t3_thread_list`, interrupt, `t3_pending_request`, and more. Agent-internal tools (`delegate_task`, `preview_*`…) "only work for agents running inside T3 Code". (same doc)
- MCP Events (`io.modelcontextprotocol/events`): poll, stream, or HTTPS-webhook subscriptions with leases of up to 1 hour. (same doc)
- A host CLI: `t3 thread start|send|show|list` with `--wait` and `--json`. Exit codes: 1 = failure or stop, 2 = waiting for user input. (same doc; `docs/user/cli.md`)

## Recommendations: what T3 Code (or a Rust port) should expose

1. **Primary: keep the Streamable HTTP MCP server at `/mcp`** with MCP OAuth (dynamic client registration). OpenClaw connects with `openclaw mcp add t3 --url https://<env>/mcp --transport streamable-http` and `openclaw mcp login t3`. Support a **static bearer token** too, because OpenClaw honours `headers` with `${ENV}` substitution, which is useful on headless gateways where an OAuth browser round-trip to `gateway.publicOrigin` is awkward. Minimum tool set for "drive coding agents":
   - `t3_thread_launch` (project, prompt, provider/model, worktree, permission mode)
   - `t3_thread_send`, `t3_thread_wait` (bounded timeout, returns `pending` rather than blocking forever), `t3_thread_read` (paged, summarized), `t3_thread_list`, `t3_thread_interrupt`
   - `t3_pending_request` list plus **respond (approve/deny)**, mirroring `permissions_list_open`/`permissions_respond`
   - Mark read-only tools with `readOnlyHint: true` and mutating ones with `destructiveHint`, since OpenClaw approval modes key off annotations. Set `supportsParallelToolCalls` guidance in docs.
   - Keep `initialize.instructions` **under 2,000 chars**, because OpenClaw truncates beyond that.
   - Return `isError: true` with recovery text, and keep `outputSchema` to draft-07 features.
2. **Events: align with OpenClaw's `mcp-events` profile.** OpenClaw implements MCP `2026-07-28` `server/discover` and `events/subscribe` with signed webhooks only (no polling or streams, no `gap`/`terminated`). Verify T3's `io.modelcontextprotocol/events` implementation speaks that exact profile, and emit turn-completed, approval-needed and workflow events. Until that's verified, the fallback is to POST to OpenClaw's `/hooks/wake` (short, trusted text such as "T3 thread X needs approval") using a user-configured hook URL and token.
3. **Ship a SKILL.md** (e.g. `t3-code/SKILL.md`, publishable to ClawHub and also usable as `~/.agents/skills`) that teaches the launch → wait → read → approve loop, when to use worktrees, and how to avoid busy-polling. Gate it with `metadata.openclaw.requires.bins: ["t3"]` for the CLI variant, or `requires.config` for the MCP variant. Keep the description under 160 chars.
4. **Keep the CLI with `--json` and stable exit codes** (`t3 thread … --wait --json`) as the zero-config local path. OpenClaw agents can call it through `exec` under exec approvals, and a skill can document it. Make `--json` output one object per command, with stable keys (`threadId`, `status`, `pendingRequest`).
5. **Optional: a plugin bundle** (Claude layout: `skills/` plus `.mcp.json`; or Agent Plugins: `skills/` plus `mcp.json` with `$schema`) so `openclaw plugins install` wires the skill and the MCP server in one step. Remember that Claude-layout `.mcp.json` maps only stdio servers, so an HTTP server must be configured via `openclaw mcp add`, or you ship a small stdio proxy.
6. **Don't build** a native OpenClaw TS plugin or a Gateway-protocol client for this. Both tie T3 to OpenClaw's release train (protocol v4, pinned packages). The node-role path (`node.pluginTools.update`) is interesting but needs device pairing and keeps a socket open per host. MCP already covers it.

## Traps and limits

- **Fork confusion:** most GitHub search hits are forks; the canonical repo is `openclaw/openclaw`. (API)
- **The 2,000-char instructions cap** truncates long MCP server guidance in embedded runs. (O`docs/tools/mcp.md`)
- **OAuth callback reachability:** OAuth needs Settings on the Gateway's own HTTPS or loopback address. "A separately hosted UI cannot receive the Gateway's callback." Per-requester OAuth links are single-use bearer links, so they're unsafe in group chats. (O`docs/tools/mcp.md`; O`docs/cli/mcp/transports.md`)
- **A stdio env filter** silently drops `NODE_OPTIONS`, `LD_*`, `DYLD_*` and similar from a server's `env`. (O`docs/cli/mcp/transports.md`)
- **Tool policy still applies.** Connecting a server "does not bypass your policy", so users may need to allow the T3 tools per agent or session. (O`docs/tools/mcp.md`)
- **Skill snapshots:** new or changed skills apply from the next session unless the watcher catches them. Legacy `metadata.clawdbot` is ignored. (O`docs/tools/skills.md`)
- **Third-party skills are "untrusted code"**, and symlinks are constrained by realpath containment. (O`docs/tools/skills.md` "Security")
- **Hook wake text is trusted system input**, so never forward untrusted thread content through `/hooks/wake`. Use `/hooks/agent` with a restricted agent instead. (O`docs/automation/cron-jobs/webhooks.md`)
- **The MCP Events spec is experimental** and only one profile is supported. Expect drift on both sides. (O`docs/automation/mcp-events.md`)
- **Gateway protocol churn:** "Pin the OpenClaw version you test against" and "Recheck the RPC reference when upgrading". `hello-ok.features.methods` is "not a full enumeration". (O`docs/gateway/external-apps.md`; O`docs/gateway/protocol/rpc-methods.md`)
- **T3 tools that act as the current thread** (`delegate_task`, `preview_*`, `device_*`) won't work for an OpenClaw agent. Document that in the skill. (`docs/user/outside-agents.md`)
