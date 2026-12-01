# Ochre roadmap: what T3 Code has that Ochre does not

Gap analysis of 2026-11-29 against T3's user docs (`docs/user/*.md`) and the server, web and
desktop source. [MAP.md](MAP.md) is the record of what is done; this file is the order for what
is left. Sizes: S ≈ a day, M ≈ a few days, L ≈ a week or two, XL ≈ several weeks. "T3:" points
at the reference implementation to port.

Order rules: fix what is wrong before adding; build shared foundations before what stands on
them; daily-driver value before breadth; XL items only on purpose. Each phase ends usable.

## Phase 0: correctness and safety net - done 2026-11-29

All five items shipped: question panel (`RequestKind::Questions`, answers via UI, MCP
`request_respond decision:answer`, `ochre request answer`), failure/stopped rows in the timeline,
`ochre-fake-claude` + `tests/engine.rs` (8 end-to-end tests, ~2 s), window driven by real mouse
input (fixed: settings did not scroll → T3-style sub-pages; picking a thread from Settings did not
leave Settings), and restart continuation (T3's prompt and 3-in-5-minutes loop guard; queued
turns are requeued).

<details><summary>Original plan</summary>


| # | Item | Size | Why now | T3 |
|---|---|---|---|---|
| 0.1 | Agent questions (`AskUserQuestion`) as a question panel, not a tool approval | M | Today approving one gives the agent no answer: a bug, not a gap | `chat/ComposerPendingUserInputPanel.tsx`, Claude adapter question events |
| 0.2 | Show a failed turn's error in the timeline | S | Failures are invisible ("Worked for …" only) | `MessagesTimeline` error rows |
| 0.3 | Fake-provider engine test (scripted stdio agent) | M | Every later engine change needs it; turns don't run in CI today | `apps/server/scripts/dev-replay-agent.ts`, `acp-mock-agent.ts` |
| 0.4 | Drive the window with real mouse input; fix what breaks | S | Menus, rename, delete, Import were never clicked | — |
| 0.5 | Continue after restart (resume active turns, crash-loop stop) | M | Today a restart fails open turns | `orchestration-v2/RestartContinuation.ts`, `ProviderRuntimeRecoveryService.ts` |

</details>

## Phase 1: daily-driver chat (Claude Code first)

Foundation first: 1.1 unlocks 1.2, 1.7 and 3.1.

| # | Item | Size | Depends on | T3 |
|---|---|---|---|---|
| 1.1 | ✅ done 2026-11-29 (one instance per provider; multiple accounts via `CLAUDE_CONFIG_DIR` env) — Provider instances: binary path, env vars, `CLAUDE_CONFIG_DIR`, launch args, install/login status + Refresh | M | — | `provider/ProviderInstanceRegistry*.ts`, `ProviderRegistry.ts`, `ProviderInstallationGate.ts` |
| 1.2 | ✅ done 2026-11-29 (Claude; OpenCode stays free text) — Model catalog + effort/speed picker (replaces free-text model); switch model mid-thread | M | 1.1 | `provider/ClaudeModelCatalog.ts`, `model-manifest.json`, `orchestration-v2/modelSwitch.ts` |
| 1.3 | ✅ done 2026-11-29 — Auto thread titles + Regenerate (one-shot cheap-model run); reused later for branch and commit text | M | — | `server/textGeneration`, `ThreadTitleRegenerationService.ts` |
| 1.4 | ✅ done 2026-11-29 (ExitPlanMode captured and denied as T3 does; Implement/Refine in the composer, MCP `thread_implement_plan`) — Plan mode: proposed-plan card with Implement / Refine | M | 0.1 | `chat/ProposedPlanCard.tsx` |
| 1.5 | ✅ done 2026-11-29 (Claude steers with `priority: next` + `--replay-user-messages`; OpenCode queues; Stop and failures hold the queue) — Steering (message joins the running turn) + queued-message actions (send now, edit, remove, Resume) | M | 0.3 | `ProviderTurnControlService.ts`, `chat/QueuedRunsControl.tsx` |
| 1.6 | ✅ done 2026-11-29 — Composer basics: per-thread drafts, prompt history (↑/↓), stash (Ctrl+S), large paste → attachment | S | — | `composerDraftStore.ts`, `composerPromptHistory.ts`, `useComposerStash.ts` |
| 1.7 | ✅ done 2026-11-29 (`/` and `$` menu from Claude's `init` catalog, probed lazily; `/clear` fresh session with a New session divider; `/compact` and idle compaction with T3's compaction divider; CLI/MCP `--fresh`) — Slash commands (`/compact`, `/clear`, `/model`) + `$` skills menu; Claude compaction incl. auto/idle | M | 1.1 | `chat/ComposerCommandMenu.tsx`, `provider/Drivers/ClaudeSkills.ts`, `IdleCompaction*.ts` |
| 1.8 | ✅ done 2026-11-29 (paste, drop, picker; `<home>/attachments`; Claude gets base64 images + saved paths, OpenCode paths; thumbnails, file cards, lightbox; large paste → pasted-text.txt) — Image and file attachments (paste, drag, pick; thumbnails; stored outside the workspace) | L | — | `chat/useComposerAttachmentIntake.ts`, `attachmentStore.ts` |
| 1.9 | ✅ done 2026-11-29 (find bar with T3's fold rules, counts and match colours; `Shelf` on threads: pin, drag between Pinned / Active / Settled and out of Snoozed with T3's drop markers, Move up-down, settle with 7-day auto-settle, snooze presets / Indefinitely / Custom…, Woke; footer undo notice with Ctrl+Z; MCP `thread_shelve`, CLI `thread shelve`) — Find in thread (Ctrl+F); sidebar pin + reorder; settle/snooze; undo toast | M | — | `chat/ThreadFindBar.tsx`, thread-sidebar.md |
| 1.10 | ✅ done 2026-11-29 (context from Claude's stream usage, window from `result.modelUsage`; thread details card; limits from `rate_limit_event`; auto-resume timer; MCP `thread_auto_resume`) — Token usage + context meter; usage-limit banner with Resume at reset | M | 1.1 | `ClaudeTurnTokenUsage.ts`, `UsageLimitRecoveryWorker.ts` |
| 1.11 | ✅ done 2026-11-29 (T3's turn fold, grouped summaries and four modes; live command output isn't available from Claude Code on Windows, as in T3) — Tool-call visibility modes; live streaming output for running commands | S–M | — | `MessagesTimeline.logic.ts`, `CommandOutputPanel.tsx` |

## Phase 2: workspace and git

| # | Item | Size | Depends on | T3 |
|---|---|---|---|---|
| 2.1 | ✅ done 2026-11-29 (draft strip + "Search refs..." picker + details-card rows; Start from remote; semantic `ochre/<name>` branches; MCP `git_refs`/`git_switch_ref`, CLI `ochre git`; a ref checked out in another worktree moves the thread there; Previous worktree; Copy branch name; Ctrl+Shift+X/G/L) — Branch toolbar: branch picker, Local/worktree per thread, base branch; semantic worktree branch names | M | 1.3 | `BranchToolbar*.tsx`, `BranchPicker.tsx`, `GitWorkflowService.ts` |
| 2.2 | ✅ done 2026-11-29 (T3's scope menu: Changes vs the automatic or picked base, Uncommitted, Latest turn, Turn and Commits submenus; head → base picker; stacked/split, wrap, Hide whitespace changes (`--ignore-all-space`), Refresh, collapse all; Settings → Diffs; MCP `thread_diff source:` + `git_commits`, CLI `thread diff --source` / `thread commits`. T3 has no find in diff, so none was added) — Diff sources (uncommitted / vs base branch / commits); split view, whitespace, find in diff | M | — | `CheckpointDiffQuery.ts`, `DiffPanel*.tsx` |
| 2.3 | ✅ done 2026-11-29 (T3's drawer: New / Split side by side / Split stacked / Close with the 144 px list of Single, Side by side and Stacked groups, four panes per group; Ctrl+D, Ctrl+Shift+D, Ctrl+N, Ctrl+W, Ctrl+Alt+[ / ]; history saved to `<home>/logs/terminals` (5,000 lines, 8 MiB) and replayed above a new shell; layouts kept in `terminal-state.json`; close confirmation + setting; a shell that exits closes; `OCHRE_TERMINAL_SHELL`, as T3's env-only `T3CODE_TERMINAL_SHELL`) — Multiple terminals per thread, switching, persistent scrollback, shell override | M | — | `server/terminal/Manager.ts`, `ThreadTerminalDrawer.tsx` |
| 2.4 | ✅ done 2026-11-29 (projects keep T3's actions; `t3.json` read leniently and offered under "From t3.json", never written; "Run {name}" row + menu + Add/Edit Action dialog with icon, shortcut, command, run on worktree creation, delete; actions run in a new terminal with `T3CODE_PROJECT_ROOT` / `T3CODE_WORKTREE_PATH`; the setup action runs in `setup-<id>` on a new worktree while the agent starts; shortcuts run actions; MCP `project_scripts` / `project_set_scripts` / `thread_run_script`, CLI `project scripts|set-scripts`, `thread run-script`) — Read `t3.json`: project scripts (setup/dev/test, runOnWorktreeCreate, keybindings) | M | 2.3 | `ProjectSetupScriptRunner.ts`, `T3ProjectFileLoader.ts` |
| 2.5 | ✅ done 2026-11-29 (engine `workspace.rs`: git's tracked + untracked minus ignored files, 25,000 max, T3's scoreSubsequenceMatch ranking, capped safe reads; right panel tabs Diff / Files / files with "Add panel surface"; Files tree with "Search files"; read-only viewer with breadcrumb, highlighting, wrap, copy, rendered Markdown, images, T3's error strings; Ctrl+P "Go to file"; `@` mentions as chips sending `[name](./path)`, terminal context chips; editing with 500 ms autosave (files up to 256 KB); Ctrl+Shift+F content search via `git grep`; tab menu and drag; explorer pane in a file tab; ignored files dimmed; CSV/TSV tables. Not built, moved to Phase 5: the other file viewers and refreshing open files after an agent edits them) — File search + file viewer beside chat | L | — | `WorkspaceSearchIndex.ts`, `web/files/` |
| 2.6 | ✅ done 2026-11-30 (T3's review comments: the diff's "+" by a line or selection and a click or drag on a file's line numbers open "Add a comment…" with Cancel / Comment and Ctrl+Enter, the gutter off while a draft is open; a comment becomes a `foo.rs L2 to L4` chip and an inline card with Delete comment, both one record (the chip); sent as `[Review comment: <label>; ref=<id>]` plus T3's `<t3_context version="1">` envelope; "Cite" over a finished selection in an assistant message adds T3's `[Assistant quote](t3-citation://v1/...)` chip (offsets and context from the message's rendered text), sent as `[assistant-quote-N]` plus the `<assistant_citations>` JSON block, and opens T3's comment editor (Enter saves, Ctrl+Enter saves and sends, 8,000-character limit); terminal "Add to chat" sends T3's `[Terminal: ...; ref=terminal_<id>]` and `<context kind="terminal">` entry (old `<terminal_context>` drafts convert); file comment cards sit between the file's lines and move with edits; drafts, stash and edits restore every chip; the timeline shows chips by label. One deviation: rune chips have one press target, so pressing a quote chip scrolls to the cited message and opens the comment editor, where T3 splits those between the chip's link and a pencil) — Review comments: select diff or file lines → context chips in the composer; cite assistant text | M | 2.2, 2.5 | `web/diffs/`, `AssistantSelectionToolbar.tsx` |
| 2.7 | ✅ done 2026-11-30 (T3's git actions control in the details panel: quick action and menu with T3's labels, hints and reasons; Commit dialog with file selection and "Commit on new branch"; default-branch confirmation with "Check out feature branch & continue"; progress with phase, elapsed time and hook output (git trace2); inline success; Pull; Initialize Git; Publish repository wizard; Changes row with T3's file-kind breakdown; the branch's PR row with T3's hover card (state, base ← head, checks, conflicts, files and the breakdown by kind) and the sidebar PR glyph; the Changes breakdown card; toasts. Engine runs T3's stacked actions with its staging, push and PR base rules; commit and PR text from T3's prompts, writing styles, PR templates and thread digest; GitHub's REST calls through `gh api`. Settings → Source control (writer model from any enabled agent: Claude Code or OpenCode, the latter over ACP with every tool denied) and Maintenance (Git fetch interval). MCP `git_status`, `git_run_action`, `git_pull`, `git_init`, `git_publish`; CLI `ochre git status|action|pull|init|publish`. PR row actions (Resolve, Ready, Fix, Merge, watch) belong to 3.8 and Phase 6) — Commit / push / open PR through `gh` (GitHub only), AI commit and PR text | L | 1.3 | `GitManager.ts`, `GitActionsControl*.tsx` |
| 2.8 | ✅ done 2026-11-30 (deleting a thread keeps its worktree unless a rule removes it, and asks T3's "Delete the worktree too?" when it was the only user (force removal, branch kept); Settings → Worktrees: Creation (worktrees folder, moved from General) and T3's Cleanup rules: deleted threads, merged PRs (`gh`), inactive days, Advanced: settled days, unchanged, keep with local changes, plus a per-project Inherit / Off / Custom override; an hourly sweep (and one on rule changes and deletes) with T3's guards and reasons, removal by `git worktree remove` after `git clean -ffdx` for "Edited tracked files"; folders no thread uses are reported, never removed; Maintenance → Cleanup "Delete now" with the last run (counts, bytes recovered, per-entry reasons), saved in `worktree-cleanup.json`; a missing or leftover-only worktree is recreated before a turn or a terminal (local branch, pushed branch, else a new branch from the project's branch, remote HEAD or HEAD) and the setup action runs. As T3, no MCP or CLI. Differences: the per-project override is picked in the Cleanup section, since Ochre has no settings scope picker yet (2.9); the delete prompt's buttons say "Keep worktree" / "Delete worktree" instead of a native OK / Cancel; T3's settle-script, subagent and submodule guards have nothing to guard in Ochre) — Worktree hygiene: cleanup rules, "Delete now", restore missing worktree | M | — | `worktreeRemoval.ts`, `restoreMissingWorktree.ts` |
| 2.9 | ✅ done 2026-11-30 (T3's "Applying settings for [project]" scope on General, Projects, Source control and Worktrees; a project overrides the default agent and model, permission mode, commit writing style, writer model and worktree cleanup, each row marked "Overridden for this project" / "Inherited from all projects" with "Reset to inherited value" (with all projects in scope: "N project overrides"); other rows inert with "Saved on this device. Select All projects to change it."; new threads, MCP launches and the source control writer read the project's settings. Settings → Projects: Name, Project icon (Choose icon / Choose file / reset), Pin, Archive, Remove project with T3's confirmation. Pinned projects first and archived ones hidden in project pickers (sidebar scope, New thread in, palette), an archived scope reads as all, adding the folder again unarchives; palette "Pin project" / "Unpin project" and Ctrl+Shift+P in project lists. Icons: T3's picker (Icons with every Lucide name, 24 suggested, search capped at 60; T3's 30 emoji plus a pasted one; Monogram), 18 colors; T3's favicon resolver (well-known files, `<link rel="icon">` and JSX declarations, Flutter's) cached 10 min / 1 min; SVG, ICO and ICNS thumbnails; T3's monogram and color hash. MCP `project_update`, CLI `ochre project update`; T3 imports bring pins, archives and icons. Differences: T3's environment and checkout menus have nothing to pick in Ochre, so the scope is the project menu alone; overridable keys are the ones Ochre has (T3's branch naming, auto-pull, MCP servers and the like wait for those features); no NFKC normalization in monograms; the inheritance popover is the status line under each row) — Project settings overrides; pin/archive projects; project icons | M | — | `serverSettings.ts`, `ProjectFaviconResolver.ts` |

## Phase 3: agent platform (the OpenClaw story)

| # | Item | Size | Depends on | T3 |
|---|---|---|---|---|
| 3.1 | ✅ done 2026-11-30 (T3's `mcpServers` (stdio command or http URL, env and headers, `${VAR}` / `${VAR:-default}` expansion, a server with an unset variable left out) and `disabledSkills`; per project, a server of its own or a switch on an inherited one, and skill switches; per thread, `ToolOverrides` (refused while the thread works, the next turn starts a fresh session; forks and T3 imports carry them). Claude Code gets `--mcp-config` and `skillOverrides` merged into the user's `--settings`; OpenCode gets ACP `mcpServers` (commands made absolute, http only for agents that advertise it; ACP has no way to hide skills). Agent tools `mcp_servers_read` / `mcp_server_update` as T3's (ADR-017 amended), CLI `ochre project mcp-servers` / `set-mcp-server`. Settings > Tools lists servers and skills with the project scope; T3 has no page for this, only `settings.json`. Sensitive values live in the secret store (3.2); T3 has no screen for the per-thread switches, so Ochre adds a "Tools…" item to the thread menu (a dialog of switches with "Follow settings"), agent tools `thread_tools` / `thread_set_tools` and CLI `ochre thread tools --server name=on|off|settings --skill …`; copy T3's UI if it adds one) — Inject `mcpServers` / `disabledSkills` into every session, global and per project | M | 1.1 | `mcpServerSecrets.ts`, `ProjectSettingsOverrideSweep.ts` |
| 3.2 | ◑ store done 2026-11-30 (T3's `ServerSecretStore`: `<home>/secrets/<name>.bin`, base64url names, atomic writes, owner-only on Unix, unencrypted as T3's. A sensitive MCP value moves there on save, `settings.json` keeps `value_redacted`; renames copy, dropped values are removed, a failed settings write rolls the store back, a redacted value whose secret is gone is forgotten at start. Sessions read them back; `mcp_servers_read` shows `{ stored }`; `mcp_server_update` saves plain strings as written, as T3's. The Tools editor shows a stored value as `••••••` and stores a typed one. Left: 1Password `op://` references sit behind T3's `secretProviders` feature flag (off by default) and are for provider credentials, so they wait until T3 ships them; `request_secret` only reaches agents inside a thread, so it moves to 3.5) — Secrets store + 1Password `op://` refs + `request_secret` card | M | — | `server/secrets/*`, `SecretRequestRecord` |
| 3.3 | ✅ done 2026-11-30 (T3's milestone hub: 1,000 kept, 4,000 ids, epoch cursors, replay then live, fed from committed events as `thread.run_settled`, `thread.needs_input`, `thread.input_resolved` with T3's ids, payloads and actors. The MCP Events extension (SEP-3415) as T3 serves it: `events/list`, `events/poll`, `events/stream` (SSE on the POST, heartbeats, gaps, keepalives) and `events/subscribe` / `events/unsubscribe` with a signed challenge, Standard Webhooks signatures, rotation grace, retries 30 s to 4 min, 15–60 min leases, T3's SSRF guard (public addresses only, checked again as each delivery connects; `OCHRE_MCP_WEBHOOK_ALLOWED_HOSTS` for local receivers). Taken on any protocol revision rather than only `2026-07-28`. The stdio bridge runs requests side by side and streams. Guest, pull request watch and workflow milestones come with those features (3.8, Phase 7)) — MCP events: SSE stream + webhook subscriptions to turn/approval milestones (end polling) | M | — | `mcp/McpWebhookTransport.ts`, `server/milestones` |
| 3.4 | ✅ done 2026-11-30 (T3's outside tools in Ochre's names: `thread_search` (titles, branches and projects, then message text with snippets, a fifth of the slots for message hits, archived left out; no palette open counts or typo matching), `thread_configure` (model and options; the permission mode stays), `thread_send` `attachments` (a local `path` or base64 `data` instead of T3's upload URL, since Ochre's endpoint is loopback; T3's 8 / 10 MiB / 50 MiB limits), `project_read`, `project_delete` (`force` for one with threads), `project_clone` `destination_path` (new or empty, T3's messages), `worktree_status` (by `thread_id`), `queue` (list, read, cancel, send now), `environment_read` (no machine load), `thread_list` paging and filters, `git_refs` query, kind and paging, `thread_shelve` archive and ISO snooze, `thread_update` first-line titles; CLI for each. Left, each waiting on a feature Ochre lacks: switching a thread's provider, `mark_unread`, editing and reordering queued messages, themes as data. `request_respond` still approves tools, which T3's `t3_pending_request` refuses, because ADR-012 has outside agents approve for the user) — More outside-agent tools: thread search, configure, send attachments, project update/clone, worktree status | M | 1.8 | `mcp/toolkits/*` |
| 3.5 | ✅ done 2026-11-30: in-thread MCP (T3's per-session token, hash kept, revoked when the session stops; the `ochre` server in Claude's `--mcp-config` with `--allowedTools mcp__ochre` and the instructions appended to the system prompt; ACP over http or the `ochre mcp` bridge with the token, instructions leading the first prompt; thread callers default to their thread and project, write only while their turn runs, never past their permission mode, never answer tool approvals; project and settings writes need full access; events stay outside-only). delegated subagents done 2026-11-30 (`orchestrator_capabilities`, and for thread agents only `delegate_task` / `task_status` / `task_cancel`: a child thread with only the task, in the parent's checkout or a new worktree from its commit, provider and model inherited unless set, never a broader permission mode, role prefix, T3's titles, retry key; async results wake the parent with T3's message (16,000 bytes inlined), `mode: wait` up to 45 s hands it to the call instead, a child's question tells the parent, a wait cut short by a restart wakes later; children are left out of search, `thread_list` takes `include_subagents`; the instructions name Claude's `Agent` or, for ACP, `delegate_task` for every subagent. No batching of several results into one wake, no linked environments. Children stay in the sidebar until 3.6 nests them). `request_secret` done (T3's card in the thread: label, reason, sign-in link, masked inputs or several fields, Save securely / Decline, privacy line; answers go to the secret store tagged with the project; a one-use `secret_ref` from an HMAC under a stored salt, spent by `mcp_server_update` `{ secret_ref, prefix? }` within a day, or owner-only files for commands; a pasted `value` becomes a file with no card; a card closes with its run, on timeout (10 min default, 1 h most) or at restart; leftovers swept hourly; Claude gets T3's 65-minute MCP timeout; the MCP port is bound before the engine opens so a turn resumed at start gets the server too. No 1Password references on the card, as T3's are behind a feature flag) — In-thread Ochre MCP for running agents + delegated subagents (child threads, other model, worktree, capped mode), with T3's `request_secret` card (secretRef and file delivery; from 3.2) | L | 3.1, 0.3 | `OrchestratorMcpService.ts`, `orchestration-v2/Delegated*` |
| 3.6 | ✅ done 2026-11-30 (T3's subagent view: children leave the sidebar and search, an open child highlights its parent, the parent row counts running subagents; the parent's transcript keeps subagent rows out of the work-log fold, with the child's live status (Queued, Running, Waiting, Completed, Failed, Stopped) and result, opening the child; a child opens under "Subagent of" with a way back; delegated children's tool approvals are answered from cards above the parent's composer. Claude Code's own subagents (`Agent` / `Task`) become read-only child threads from `task_started`, `parent_tool_use_id` frames and `task_notification`, closed when the parent's turn ends, with T3's bar (model, "Working 12s" / "Completed in 3s", Runs on its own, Open parent) instead of the composer; milestones mark both kinds `isSubagentChild`. Children open in the main view, not T3's side panel; no "N subagents" grouping of consecutive rows yet) —| M | 3.5 | `ProviderSubagentBar.tsx`, `ChildThreadApprovals.tsx` |
| 3.7 | ✅ done 2026-11-30 (T3's scheduled tasks: interval (at least a minute), time of day with weekdays in this machine's zone, once, and webhook; a new thread each run, one thread, or one thread with fresh sessions; a project checkout, a new worktree or an existing one; kept in `scheduled-tasks.json`, apart from the event log as T3's table; a 5-second tick, no overlap, no second copy behind a queued one, a fixed-time run 10 minutes late skipped, a once task deleted after it ran, a run cut short by a restart failed, outcomes followed from the turn. Webhooks at `/api/hooks/<task>/<token>` on Ochre's loopback server (a path, not T3 Connect's public URL): token, 1 MiB, HMAC-SHA256 signature, max age, filters, 60 runs and 60 rejections a minute, 7-day replay keys, coalescing windows, 20 queued, request values filled in as untrusted data with credentials redacted, a delivery log. Tools `schedule_task` (a thread's agent schedules in its own mode, bound to its thread by default), `list_scheduled_tasks`, `delete_scheduled_task`, `run_scheduled_task_now`, `scheduled_task_deliveries`; `ochre schedule`; Settings > Scheduled tasks with T3's editor, deliveries and confirmations; a run's message folds into T3's Automation row. Not ported: binding to an existing thread from the editor (the tools can), and a fresh-session run on a busy thread runs in its current session) — | L | 3.3 | `server/scheduledTasks`, `scheduling/Scheduler.ts` |
| 3.8 | ✅ done 2026-11-30 (T3's thread pull request links and watches: `link_pull_request(s)`, `unlink_pull_request(s)`, `list_thread_pull_requests`, `watch_pull_request` (with `until` checks or merged) and `unwatch_pull_request`, hidden from delegated children; T3's evaluator ported whole (failed, passed, finished and owed checks, required checks from branch protection and rulesets, approval holds by workflow run, comments and reviews with the boundary ids and CodeRabbit acknowledgements skipped, 10 comment-only wakes, 15 minutes without checks, conflicts and rebases, a baseline that hides news from before the watch, and an earlier watch's news kept); a two-minute sweep, one `gh api` read per pull request, 8 failed reads give up; T3's wake, end and give-up messages, combined per thread, sent as queued messages carrying a notification; the end is skipped when the agent merged or closed it through `gh`; `pr.watch_wake` milestone; T3's pull request linking instructions for agents; settling ends watches and a watch blocks auto-settle. UI: the wake as T3's monitor row (eye, or alert when failed, with the message folded under it), the linked pull requests under the branch's with Copy link, Open, Watch for changes or Stop watching and Unlink, the eye on watched rows, and the Waiting / Running banner with Stop. CLI `ochre pr list|link|unlink|watch|unwatch`. Not ported: the merge-queue-removed wake (GitHub's GraphQL timeline) and T3's PR toolkit (`pull_request_*`, `ci_*`; Phase 6)) — PR watch: wake the thread on CI, review comments, merge | M | 2.7, 3.7 | `PullRequestWatchService.ts`, `PullRequestSyncReactor.ts` |

## Phase 4: breadth and polish

| # | Item | Size | T3 |
|---|---|---|---|
| 4.1 | ✅ done 2026-12-01 (ACP sessions set the model, options and mode; Kiro, Grok and fx built in; provider instances and the ACP Registry with checked installs, sign-in setup, per-agent handling, native sessions, custom models and updates; Antigravity with Google's managed runtime, its protocol and Google sign-in. Not ported: see HANDOFF) — More ACP agents (Kiro, Grok, Copilot, Cursor): a spawn command each; ACP Registry with verified installs (L) | S each | `provider/acp/*`, `AcpRegistrySessions.ts` |
| 4.2 | ✅ done 2026-12-01 (T3's Usage page: Claude Code, Codex, Grok and OpenCode logs read, deduplicated and priced from LiteLLM's table with the user's prices and mappings; Cost, Tokens and Limits with T3's chart, totals, share bars, breakdowns, model dialog and price editor; consent per agent; limit windows from Claude, ChatGPT, xAI and OpenCode Go; `/usage-limits` in the composer. Not ported: see HANDOFF) — Usage page (tokens, cost, cache from local logs) + subscription limit windows | L | `server/usage/*` |
| 4.3 | Appearance: theme picker, manual light/dark, Mermaid and math in Markdown | M | appearance.md |
| 4.4 | Keybindings editor + JSON file with `when` contexts; F2 rename (F6 area cycling and Ctrl+1..9 thread jumps were built 2026-11-30) | M | `keybindings.ts` |

T3 default keybindings that wait for a feature Ochre does not have yet (all others are built):

| Keys | T3 command | Waits for |
|---|---|---|
| Ctrl+Shift+H | `composer.host` (pick the machine a thread runs on) | remote environments (Phase 6) |
| Ctrl+Alt+N | `chat.newWithoutProject` | scratch threads (4.7) |
| Ctrl+U; C / T / L and Ctrl+Shift+1..4 on the page | `usage.open`, `usage.cost` / `tokens` / `limits`, `usage.period.*` | the Usage page (4.2) |
| Ctrl+Shift+D outside the terminal | `composer.dictation` | dictation (not planned yet) |
| Ctrl+Shift+J; Ctrl+R, Ctrl+L, Ctrl+= / Ctrl+- / Ctrl+0, Ctrl+F in a preview | `preview.toggle`, `preview.refresh` / `focusUrl` / `zoomIn` / `zoomOut` / `resetZoom` / `find` | the in-app browser preview (Phase 6) |
| Ctrl+Alt+Shift+T | `themeEditor.toggle` | a theme editor (4.3) |
| Ctrl+Alt+E | `rightPanel.toggleMaximized` | a maximized right panel |
| Ctrl+O | `editor.openFavorite` (open the folder in your editor) | editor integration |
| Ctrl+Shift+Up / Down in the model picker | `modelPicker.previousProvider` / `nextProvider` | more than two providers in the picker (4.1) |
| 4.5 | Welcome/onboarding: detect agents, sign in, offer the T3 import | M | `routes/welcome.tsx` |
| 4.6 | Diagnostics (child processes, logs), keep-awake while agents run, `ochre doctor` | M | `server/diagnostics`, `background/KeepAwake.ts` |
| 4.7 | Side chats (`/side`), multi-model send, scratch threads, triage | M | thread-sidebar.md, triage.md |
| 4.8 | Provider switch mid-thread with portable context handoff | L | `ProviderSwitchService.ts`, `ContextHandoffService.ts` |
| 4.9 | i18n (T3's translation catalogs), MSI/winget packaging | M | `apps/web/src/i18n` |

## Phase 5: file viewers

T3 previews these in the browser with JavaScript renderers; Ochre needs a Rust crate (or its own
drawing) for each. Today they show "The file is binary and cannot be displayed as text."

| # | Item | Size | T3 |
|---|---|---|---|
| 5.1 | PDF (render pages to images, e.g. `pdfium-render` or `hayro`) | M | `web/files/` PDF preview |
| 5.2 | Office documents: DOCX, XLSX, PPTX (extract text and tables; read-only) | L | `web/files/` Office previews |
| 5.3 | Audio and video playback | L | `<audio>` / `<video>` previews |
| 5.4 | Jupyter notebooks (cells, outputs, embedded images) | M | notebook preview |
| 5.5 | Fonts (glyph sample sheet) | S | font preview |
| 5.6 | Archives: zip/tar listing | S | archive preview |
| 5.7 | SQLite: tables and rows, read-only | M | SQLite preview |
| 5.8 | Refresh open files when an agent changes them on disk | S | file watcher in `web/files/` |

## Phase 6: large items, only on purpose

| Item | Size | Note |
|---|---|---|
| Preview browser (WebView2) + dev-server detection + agent `preview_*` tools + element picker | XL | Highest-value item here for web work |
| PR review page, review guides, stacks; issues (GitHub/Linear/Jira) | XL | Needs 2.7 first |
| HTML visual replies, MCP Apps UI | L | Needs the webview |
| Workflows engine | XL | Needs a JS/TS runtime or a redesign |
| Voice input (local Whisper / cloud STT) | XL | |
| Multi-repo projects, SnapShots, prompt links, other git hosts | L each | |
| Codex | M | Deferred (ADR-016); needs a subscription to record |

## Phase 7: remote control (last, once the core is ready; ADR-020)

Drive Ochre from a phone, a browser or another computer while the agents run on this one, as T3's
remote access does. T3's model to keep: the host runs everything and every surface is a client of
its HTTP/WebSocket API; sessions are paired and scoped by the host; how a client reaches the host
(LAN, Tailscale, a tunnel) is separate from who it is. Ochre's event-sourced core makes the
client side simpler than T3's: a client keeps a replica of `State` by applying the same `Event`
stream, with no second wire schema.

| # | Item | Size | Depends on | T3 reference |
|---|---|---|---|---|
| 7.1 | Engine API server: the facade's commands as WebSocket RPC, a snapshot plus event stream with a resume cursor, terminal output, file reads and diffs; grows out of `ochre serve` | M-L | — | `apps/server/src/ws*`, `packages/contracts` RPC |
| 7.2 | Pairing and sessions: one-time pairing links / QR, scoped sessions checked per call, short-lived socket tickets, Sharing & access page with revoke, `ochre pair` | M | 7.1 | `docs/internals/04_environment-auth.md`, `auth/` |
| 7.3 | Split `ochre-ui` from the in-process engine: one client interface with a local implementation and a remote one that replicates `State` from events (the riskiest item) | L | 7.1 | `packages/client-runtime` (connection supervisor, registry) |
| 7.4 | Browser and phone client: `ochre-ui` built for wasm32, served by the host; a narrow phone layout; reconnect with one retry owner and cached state shown as offline | M-L | 7.2, 7.3 | `docs/internals/09_connection-runtime.md` |
| 7.5 | Reachability: LAN and Tailscale HTTPS routes; Ochre starts and supervises `cloudflared` for a quick tunnel or the user's own named Cloudflare tunnel (T3 Connect's practical benefit without a relay) | S-M | 7.2 | `apps/server/src/cloud/ManagedEndpointRuntime.ts` |

Not in this phase: T3's relay and cloud accounts, device approval through a relay, guest links,
peer links between machines, compatibility with app.t3.codes or T3's mobile app (their API moves
fast and Connect needs T3's own relay accounts).

Until then: send new UI work through the `Ochre` facade rather than reading engine internals
directly, so 7.3 stays a refactor of one boundary.

## Not planned (ADR-001/002)

Guest links, T3 Connect's relay and cloud accounts, a native mobile app, telemetry, T3's update
infrastructure, macOS-only features (default browser, APFS checkout cache).

## Why this order

- **Phase 0 before anything:** one shipped behavior is wrong (0.1), and the engine has no
  automated turn test (0.3), which every engine item after it relies on.
- **Provider instances (1.1) and text generation (1.3) early:** they are small but sit under
  model picking, slash commands, compaction, MCP injection, branch names and commit messages.
- **Chat before git:** T3 users spend most of their time in the thread; the git items mostly
  reuse pieces from Phase 1 (titles → branch names → commit text).
- **Agent platform after both:** delegation and scheduling are what make Ochre good for
  OpenClaw, but they need instances, secrets, attachments and a test harness to be safe.
- **XL items last and one at a time:** each would stall everything else if started early.
