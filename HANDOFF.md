# Handoff

Read [MAP.md](MAP.md) first, then [DECISIONS.md](DECISIONS.md) (ADR-016 and ADR-017 are the
newest). Codex is built against a fake (see "Codex" below).

## Where it stands (2026-12-03)
- Waves 0-3, Phase 4 (4.1-4.9) and Phase 5 are done (Codex built 2026-12-10, untested against a real account). Phase 5: 5.8 is done;
  5.1-5.7 (PDF, Office, audio/video, notebooks, fonts, archives, SQLite viewers) are not planned.
  Phase 6's preview browser is done (see "Preview browser" below). Next: the open Phase 6 and
  Phase 7 items.
- Providers: Claude Code (stream-json + control protocol; rollback and fork via
  `--resume-session-at` / `--fork-session`) and OpenCode over ACP (permission modes enforced via
  `OPENCODE_CONFIG_CONTENT`).
- `cargo clippy --workspace --all-targets -D warnings` and `cargo test --workspace` pass.
- UI is checked headlessly (`ochre ui --script dev/ui-scripts/<x>.json --snap out.png --at mark:end`,
  throwaway `OCHRE_HOME`); never with injected cursor or key events. Synthetic SetCursorPos input
  produced a false "settings won't scroll" report; `settings_body_scrolls_with_the_wheel` covers it.
- Release: `packaging/package.ps1` -> `dist/ochre-<version>-windows-x64.zip`; `-Msi` also builds the MSI and `SHA256SUMS`.

## Start screen and first run
- While there is no thread at all (archived ones count) the main area, and a phone's list, is `start_screen.rs`: the projects by name,
  T3 Code's database when it is there, the agents' sessions (through Welcome's review) and Welcome itself. A window on another
  device shows the projects only: setup belongs to the host's own window.
- Setup counts as done when Welcome is finished, or when Ochre starts with a thread already there. Projects alone no longer count.
- Before a T3 Code import the screen says what is copied, not how much: counting would copy the whole database first.
- Motion: ADR-035.

## Pictures, video, audio and file links in replies
- `chat_media.rs` draws them (T3's `MarkdownImage`), `media_cache.rs` decodes and bounds the pictures, `media_player.rs` plays clips
  with rune's player, `reply_html.rs` turns `<img>`, `<picture>` and Windows paths into Markdown the renderer reads. rune calls an
  image hook per image and stacks them, so the first image of a paragraph draws the whole row and the rest draw nothing.
- What may be read: the owner's window reads any file on this machine's own disks by its whole path (`AssetRef::Media`, by extension;
  `workspace_read` and `file_list` for a link's text or folder), never a network share outside the workspace. A paired session reads
  only folders Ochre knows, also after links are followed (`media_files.rs`). A web picture is fetched by the host, with nothing but
  its address sent; for a paired session only one a reply of the thread shows, from a public address.
- A picture a tool answers with is stored as an attachment (`tool_images.rs`; 8 a call, 10 MB each) and marked in the call's output;
  a call that read a picture file shows the file. Attachments are not deleted with their thread.
- A clip is compared with its file (time and length) when it is drawn, at most once a second, and at a press on Play; one that plays is
  left to finish. Two replies that name the same file both play what it is now, as in T3.
- Left out: AVIF, TIFF and HEIC; pictures inside links, tables and headings, and `<img>` in an HTML block with text (they stay text);
  clips in the browser client and from the web are a card that saves or opens the file. A picture in a sentence stands on its own line.

## Next
Phase 0 and Phase 1 of [ROADMAP.md](ROADMAP.md) are done; each item was compared with a live T3
(see [dev/t3-compare](dev/t3-compare/README.md)). Phase 2 has started: work one item at a time,
compare it with the live T3 before calling it done.

**2.1 (branch toolbar) is done**, including T3's worktree moves (a picked branch checked out
in another worktree moves the thread there; ADR-019), Previous/Current worktree, "Copy branch
name" and Ctrl+Shift+X/G/L.

**2.2 (diff sources) is done**: the diff panel has T3's scope menu (Changes, Uncommitted, Latest
turn, Turn, Commits), the head → base picker, stacked/split, wrap and whitespace toggles, and a
Settings → Diffs page (`ochre-git` `review.rs`, `ochre-ui` `diff_sources.rs`). T3 has no find in
diff, so the roadmap's "find in diff" was left out.

**2.3 (terminals) is done**: several terminals per thread in groups and splits with T3's list,
history saved per terminal and replayed after a restart, close confirmation, and the
`OCHRE_TERMINAL_SHELL` override (`ochre-engine` `terminals.rs`, `ochre-ui` `terminals.rs` and
`terminal_view.rs`).

**2.4 (project actions / `t3.json`) is done**: `ProjectScript` on projects (`ochre-core`),
`project_file.rs` and `run_project_script` (`ochre-engine`), and `ochre-ui` `actions.rs`.

**2.5 (file search and viewer) is done**: `ochre-engine` `workspace.rs`, `ochre-ui` `files.rs`
(right panel tabs, Files tree, viewer), quick open in `palette.rs`, `@` mentions in
`commands.rs`; then editing with autosave, content search (`search.rs`), tab menu and drag, the
explorer pane, ignored files, CSV tables and composer chips (`commands::serialize` / `restore`).

**2.6 (review comments and citations) is done**: `ochre-ui` `review.rs` (T3's records and
wire text: `to_wire` on send, `parse_wire` to read sent text back into chips) and `review_ui.rs`
(diff and file comment cards, draft, "Cite" and its comment editor) and `file_comments.rs` (the
file stays one field; a commented line ends in a zero-width "gap" chip whose inline image is as
tall as its cards, and a gutter drawn over the field lays the lines out again invisibly, so
numbers match wrapped lines and the cards sit in the gaps; the chips move with edits and tell
each comment its new line; they're stripped before saving or copying). A comment exists only as
its composer chip, whose id is T3's `<context kind="review-comment">` element (terminal chips:
`kind="terminal"`); `poll` syncs the diff's annotations and the files' gap chips to the composer
chips each frame.

**2.7 (commit / push / PR) is done**: `ochre-git` `vcs.rs` (status, T3's staging and push
rules, hooks via `GIT_TRACE2_EVENT`, PR base and templates), `ochre-engine`
`source_control.rs` (T3's `runStackedAction`), `scm_text.rs` (T3's prompts and writing styles)
and `github.rs` (GitHub's REST calls through `gh api`; `OCHRE_GH_BIN`, and
`ochre-fake-gh` for tests and headless checks), `ochre-ui` `git_actions.rs`. Headless checks
give the scratch repo an `https://github.com/...` origin rewritten with `url.<bare>.insteadOf`.

**2.8 (worktree hygiene) is done**: `ochre-git` `cleanup.rs` (local-change checks, removal,
recreate) and `ochre-engine` `cleanup.rs` (the sweep, its report in `<home>/worktree-cleanup.json`,
`sole_worktree` / `remove_worktree` for the delete prompt, `restore_worktree` called from
`start_session` and terminal open). Core's `DeleteThread` no longer removes worktrees. Headless
checks copy a home only for screens: the copy's worktrees sit outside its managed folder, so
run removal against the real throwaway home.

**2.9 (project settings, pin/archive, icons) is done, closing Phase 2**: core `ProjectPatch` /
`UpdateProject`; engine `settings.rs` `ProjectOverrides` and `Settings::for_project`,
`favicon.rs` (T3's resolver), `Ochre::settings_for` / `project_of_folder` / `project_favicon`;
UI `projects.rs` (icons, pickers, Projects page, scope sentence) with the Lucide data in
`ochre-ui/resources/lucide.tsv` (generated from T3's `lucide-react` import map; ISC licence
beside it). In the settings view, `scoped_row` marks overridable rows and `settings_row` goes
inert in project scope; `AppState::edit_scoped` turns scoped edits into overrides. Popup menu
item ids must not be empty (the menu does not open). Phase 3 is next.

Rule (2026-11-30): match every T3 behavior; leave a difference only when Ochre's
way is genuinely better, or matching costs far more than T3's own version (the Phase 5 file
viewers). Say which, for each one left.

Seed threads for headless checks with `ochre-fake-claude` (dev/ui-scripts/README.md): set
`OCHRE_CLAUDE_BIN` before the first CLI command on a home. The CLI refuses an owner started with
other binaries.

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

## Audit 2026-11-30 (done items: Phase 0, 1.1-1.11, 2.1-2.9, against T3's source)
Fixed in small commits (see `git log`): feature-branch collision loop, title cleanup and
truncation markers and the branch-name prompt, favicon rel and image types, "Start from remote"
setting (default on) and cleanup first-enable age 8 days with "Off", snooze wake label and turn
duration format, delete-thread prompt text, question panel strings, 100-attachment cap, terminal
focus guards for Ctrl+K / Ctrl+Shift+P / Ctrl+Shift+M, inline pull result, restart continuation
and auto-resume guards for settled / snoozed / archived threads, `/` menu fallback descriptions.

Still open (differences left, each a candidate for a decision):
- Question panel is one card with all questions; T3 steps through them ("Next question").
- Title prompts lack T3's rules about tool lookups, images and fork/linked context (Ochre's call
  has no tools); initial prompt label is "The user's first message", not "User message".
- Idle compaction: fixed 70 minutes, no "Before the cache expires" / "Never" modes, no
  compaction failed/stopped rows. Claude's `contextWindow` select (Opus 4.6 and Sonnet 4.6: `--model <slug>[1m]` by
  T3's `modelSuffixes`, the choice named on the trigger) and a typed Ultrathink (the word in the prompt reads
  "Ultrathink" on the trigger and locks the Reasoning column with T3's note; an `Ultrathink:` prefix gives way to a pick;
  an `effort: ultrathink` option, from MCP or the CLI, sends the prefixed prompt) are ported.
- Tool visibility "hide all" hides every tool call; T3 hides only command, file, search and
  dynamic tools.
- Snooze wakes only on a new request; T3 also wakes on a fresh run failure.
- Auto-settle days fixed at 7 and view-derived (T3: 1-90 days or never, server-side, PR merge).
- Diff panel: "Hide test files" and "Hide file tree" toggles are ported (saved in `settings.diffs`). No incomplete-diff status lines: Ochre reads whole patches (no size limit, no deferred untracked read), so nothing is ever incomplete.
- `t3.json` `runOnSettle`, `stopOnSettle`, `async`, `previewUrl` and the length limits are dropped.
- Usage-limit banner lacks "Snooze until reset" / "Wake now"; failure text is the fixed fallback.
- Rollback always restores files (no "Revert and keep changes", no shared-workspace refusal).
- Missing keybindings: Ctrl+Shift+N/C/E/H/K/T/[/], Ctrl+Alt+N/B, Ctrl+U, F6, Alt+Up (queue edit).
- Composer: the approval placeholders follow T3 ("Send feedback to decline this request" where the agent takes the
  reason, Claude only; "Send a message to decline and redirect the agent" elsewhere, where the typed message then goes
  out as a normal message after the decline); the stash empty state is T3's one muted line.
- Restart continuation does not prepend T3's cancelled-background-work note.
- `--permission-mode manual` is what Claude's CLI accepts today; T3 sends `default`.

**Follow-up to the 2026-11-30 audit (all built)**: T3's question stepper (one question per step,
`2/3`, radio and checkbox options, digit keys, Previous / Next question, folding); snooze early
wake (an approval, a question asked or a failure after the snooze; answering or pinning clears
it; the "Snoozed, 3h left" / "Woke from snooze" line); usage-limit recovery settings and banner
buttons on a new Settings > Threads page; engine-side auto-settle (`settle.rs`: merge or close,
1-90 inactive days, keep threads with a PR, all project-overridable); idle compaction modes with
a Claude override (`schedule_idle_compaction`, the cache life from Claude's usage); "Revert files
too" / "Revert and keep changes" with T3's isolated-worktree rule; choosing which tool kinds the
hiding modes hide; T3's remaining keybindings (the ones waiting on missing features are listed
under roadmap 4.4); t3.json's `async`, `runOnSettle`, `stopOnSettle`, `previewUrl` and `iconPath`
(`scripts.rs`; run-once terminals through `SpawnOptions::command`); `--permission-mode default`;
the restart note on cancelled background work. Deliberate differences: a preview URL opens in
the default browser (Ochre has no in-app browser); Ctrl+Shift+C copies the PR link, else the
thread's title and id (T3's hosted thread links do not exist here); the question panel keeps its
own answer field instead of borrowing the composer. Headless checks of pending requests must be
driven from inside the UI script (type into `composer`), since stopping a CLI owner fails open
turns; the thread details card covers the timeline's right edge, so hide it (Ctrl+Shift+B)
before tapping message actions.

**3.1 (MCP servers and skills) is done**: `ochre-engine` `tools.rs` (model, resolution, `${VAR}`,
Claude and ACP shapes) and `agent_tools.rs` (`tools_list`, thread switches, T3's two agent tools);
core `ToolOverrides` with `SetThreadToolOverrides`; UI `tools_ui.rs` (Settings > Tools, and the thread menu's "Tools…" dialog, which T3 lacks; copy T3's if it ships one). 

**3.2's store is done**: `ochre-engine` `secrets.rs` (the store, T3's MCP secret names, the
save plan `update_settings` runs, `materialize` for sessions). The UI's `mcp_server_save` takes
`{ "secret": v }` and `{ "stored": true, "as": old }`; agents get T3's `mcp_server_update`.
1Password waits on T3's feature flag; `request_secret` moved to 3.5, where thread agents get
Ochre's MCP.

**3.3 (MCP events) is done**: `ochre-engine` `milestones.rs` (hub and derivation), `ochre-mcp`
`events.rs` (list, poll, SSE stream) and `webhooks.rs` (subscribe, challenge, signing, retries,
SSRF guard); `ochre mcp`'s bridge is concurrent now. When 3.8 adds PR watches, publish T3's
`pr.watch_wake` from the same feeder.

**3.4 (outside-agent tools) is done**: `ochre-engine` `thread_search.rs`; the rest are handlers
in `ochre-mcp` `tools.rs` over existing engine calls, plus `ochre_git::clone_into` and
`paths::expand_home`. The ROADMAP row lists what still waits on missing features.

**3.5 step 1 (in-thread MCP) is done**: `ochre-engine` `thread_mcp.rs` (tokens, instructions,
`OchreServer` in `AgentTools`), provider injection in `claude.rs` / `acp.rs`, and `ochre-mcp`
`tools::call_as` (T3's caller rules). The fake Claude's `show-args` prompt echoes what a session
got.

**3.5 step 2 (delegated subagents) is done**: core `Thread.delegated_from` (`Delegation`) and
`SetDelegation`; `ochre-engine` `delegation.rs` (start, view, cancel, the feeder that wakes the
parent); `ochre-mcp` routes the task tools for thread callers in `call_as`. 3.6 should nest
children under their parent in the sidebar and show the parent's subagent rows.

**3.5 is done** with step 3, `request_secret`: core `ItemKind::SecretRequest` with
`OpenSecretRequest` / `CloseSecretRequest`; `ochre-engine` `secret_requests.rs`; the UI card in
`secret_card.rs`. The fake Claude's `ask-secret` prompt calls the real tool, for end-to-end checks
(`sc1.json`-style scripts tap `secret-input-` and `secret-save`).

**3.6 (subagent view) is done**: core `Thread.provider_subagent` and `StartProviderSubagent`;
Claude's translator emits `SessionOutput::Subagent` (keyed by the `Agent` tool use id) and
`delegation.rs` turns it into the child thread; UI `sidebar::parent_of` / `listed`, the parent
link, subagent rows and the provider subagent bar in `view.rs`. The fake Claude's `subagent` and
`delegate:<task>` prompts drive both kinds.

**3.7 (scheduled tasks) is done**: `ochre-engine` `scheduled_tasks.rs` (tasks, schedule math, the
tick, runs) and `scheduled_webhooks.rs` (the request pipeline, templates, filters, dedupe, log);
core `Turn.scheduled_task_id` / `SendMessage.scheduled_task_id`; `ochre-mcp` `post_hook` and the
tools; UI `schedules_ui.rs`.

**3.8 (PR watch) is done**: core `Thread.pull_requests` (`PullRequestLink`, `PullRequestWatch`),
`SetThreadPullRequests`, `Turn.notification` / `SendMessage.notification`; `ochre-engine`
`pr_watch.rs` (the evaluator, messages, links, the sweep) and `github.rs` `watch_read` /
`remarks`; `ochre-mcp` tools; UI `pr_watch_ui.rs`. The fake gh reads `check_runs`, and each
pull request's `comments`, `review_comments` and `reviews`, from its state file. Phase 3 is done
apart from what its rows defer.

**4.5 (welcome) is done.** UI `welcome.rs` (the first-run gate, shown once when Ochre starts
with nothing in it, the page with its Agents band, the empty home, Settings → About with a
Welcome row), `welcome_terminal.rs` (the install / sign-in terminal under an agent row) and
`welcome_projects.rs` (the Projects band: consent, candidate list grouped by folder, tri-state
selection stored in `<home>/`, Start, import progress and results). Engine `agent_sessions.rs`
scans Claude Code's history for projects and `agent_sessions_import.rs` imports a project's recent
threads; `provider/mod.rs` and `ochre.rs` check Claude Code's sign-in with `claude auth status
--json`; MCP `agent_sessions_scan` / `agent_sessions_import`; CLI `ochre sessions scan|import`.
Ochre additions: Settings → About (T3 has the row in its About section) and the "Bring in your T3
Code projects" row on Welcome. Not ported: the Phone band (T3 Connect, out of scope); the telemetry
notice (no telemetry); the Pi history source (Codex came with "Codex gaps"; the setup card
and sign-in came with "Codex"); the "Still connecting" / settings-read recovery screen (settings are local and
synchronous); the route-leave blocker (the buttons are disabled while importing instead);
managed-policy filtering; "Start without a project" in the empty home (built in 4.7);
Settings search terms (built later, see "Misc audit fixes"); the CLI "Add to PATH" row (built later, see "Misc audit fixes"); the broken-CLI "Update" action (no compatibility advisory in Ochre);
Antigravity's "Installed · Sign-in not checked" (Ochre's check is definitive); "This connection
cannot control terminals / manage agents" (Ochre is local only). Known differences: the setup
terminal refreshes the agent after 2 s of quiet output instead of on process exit (Ochre cannot
observe the command's child process), and has no MCP / CLI. The Claude check relies on `claude auth
status --json` `loggedIn`; the signed-out output shape was not observed against a real CLI, so
verify it. Session import: T3's "N earlier messages were not imported" notice now follows the first user message (an
`ItemKind::Notice`); a changed transcript takes its new messages into a thread nobody continued (batch H: `Command::ReplaceImportedHistory`, the thread's history is replaced; one that has a turn of its own is left alone, as T3); the 100,000-record cap
is not enforced (a 32 MiB budget instead); the model is kept only if it is in the catalog;
directory identity is by real path, not inode; no managed-policy runtime ceiling. Projects band:
the warning toast uses the error toast style; the band is hidden when Claude Code is disabled even
with a stored selection; the candidate list is not virtualized; no Codex / Pi source columns.
Next is 4.6 (Diagnostics).

**4.6 (diagnostics) is done.** Engine: `trace.rs` (a `tracing` layer writing T3's `effect-span`
NDJSON to `<home>/logs/server.trace.ndjson`, batched, rotated 10 MiB x 10; env `OCHRE_LOG_LEVEL`,
`OCHRE_TRACE_MIN_LEVEL`, `OCHRE_TRACE_MAX_BYTES`, `OCHRE_TRACE_MAX_FILES`, `OCHRE_TRACE_FILE`,
`OCHRE_TRACE_TIMING_ENABLED`, `OCHRE_TRACE_BATCH_WINDOW_MS`, installed by `ochre::init_tracing` for
the UI and `serve` only; the background owner's output goes to `<home>/logs/server-child.log`),
`trace_diagnostics.rs` (T3's reader; `ochre trace summary`), `process_monitor.rs` (resource stats,
timeline and live process tree), `host_resources.rs` and `host_pressure.rs` (machine load: CPU,
memory, IO and disk levels with T3's hysteresis, and the pressure notice's state), `keep_awake.rs`,
`doctor.rs` (`ochre doctor`) and `reclaim.rs` (Settings' reclaim request, run at the next start).
UI: `diagnostics_ui.rs` (the Diagnostics page: trace failures, slow spans, logs),
`process_monitor_ui.rs`, `machine_load.rs` (the card, and the environment details item),
`pressure_notice.rs` (the sidebar warning) and `database_notice_ui.rs` (the reclaim notice in
Settings, with the free-disk-space check before a request). Keep-awake is a Settings row. Ochre
additions: MCP `trace_diagnostics`, `process_diagnostics`, `process_signal`; `environment_read`
carries a `machine` block; CLI `ochre diagnostics processes|signal`; debug-only
`OCHRE_DEBUG_PRESSURE`. Not ported:
- Diagnostics page: the Host & collection section (Electron power, idle and thermal state, sidecar
  health), Instrumented application I/O (T3's server counters), the duplicate legacy Live
  Processes and Resource History sections and the Desktop and Monitor overhead cards (the Retry
  monitor action, the CPU speed limit stat and a Host & collection section with Ochre's own
  health rows are in: see "Parity batch E"). Battery is sampled every 5 s (no safe battery API). The
  inner table scrolls and has no horizontal min-width scroll (columns shrink instead).
- Processes: Windows listing comes from the owner's job object (1024-pid cap; a process that
  escapes the job is not shown; with no job only the owner), and Windows INT terminates, like T3.
- Traces: no exclusion of closed subscriptions (Ochre has no RPC streams), no OTLP export or URL
  credential redaction, no crash-safe rotation journal (rotation is skipped while a reader holds
  the file on Windows), no sampling of routine spans, byte-order tie-break for equal-count span
  names (T3 uses `localeCompare`).
- Keep-awake: uses T3's PowerShell hold on Windows; the macOS, Linux and WSL spawns are untested
  here and the Linux `tail` child may linger; the Maintenance page already has the profile
  selector row (T3's BackgroundActivitySettingsRow, above the keep-awake row); settings are UI-only (no MCP or CLI).
- Doctor: no legacy pre-0.1.0 database handling, no pruning of superseded events (the event log
  trims itself), no FTS rebuild, no pausing of background services; before/after sizes use page
  count (T3 mixes measures); the interactive multi-select is untested in a real terminal.
- Reclaim: the repair runs at the next start, not on exit (no supervisor); Ochre adds Cancel; no
  copy-command row; the dismissal is stored in the data dir.
- Machine load: no per-agent breakdown, heaviest agents or Force stop, and no per-thread pressure
  indicator (no thread-to-process attribution or cgroups), no Linux cgroup limits, no macOS
  memorystatus or `vm_stat` (memory pressure stays none on macOS), details are shown inline rather
  than in a popover, and the wording is single-machine only.
Next is 4.7 (Side chats, multi-model send, scratch threads, triage).

**4.7 (side chats, multi-model send, scratch threads, triage) is done.** In five parts.
- Scratch threads ("No project"): engine `scratch.rs` (the project at `<OCHRE_HOME>/scratch`, one
  folder per thread `<date>-<words>-<id8>`, refused when the home is inside a git work tree so
  checkpoints never walk into a parent repo). Facade `scratch_root`, `scratch_unavailable`,
  `ensure_scratch_project`, `is_scratch_project`, `scratch_project`, `scratch_folder_for_thread`,
  `launch_scratch_thread`, `create_project_from_thread`; any `launch_thread_in` into the scratch
  project rewrites a new-worktree request to the thread's own folder. MCP `thread_launch scratch`,
  CLI `thread launch --scratch`, `project_delete` guard, cleanup (age, settled and deleted rules,
  "Has local files" unless keep-when is tracked-changes, orphan report), import exclusion. UI
  `scratch_ui.rs`: Ctrl+Alt+N (`chat.newWithoutProject`), the palette's "New thread without a
  project" and its "No project" row in "New thread in...", the empty home's "Start without a
  project", the draft hero ("or start without a project", and on a No project draft "What should we
  work on?" with a "No project" selector that opens a "Search projects..." palette view and moves
  the draft with its prompt), header "No project", git controls hidden, the scratch project left
  out of `pickable` lists (still in Settings -> Projects with T3's reset of name and icon, and
  Remove). Availability is probed once at start (`AppState::probe_scratch`). "Turn into project":
  core `Command::AdoptThreadFolder` (`thread.project.adopt-folder`), T3's `ScratchThreadPromotion`
  with its errors verbatim, thread menu item and toasts; no MCP tool or CLI, as T3 has only the RPC.
- Side chats: core `side_chat.rs` plus decider, events and model (a side chat is a thread with a
  parent and a relationship, cascaded on delete), engine `ochre.rs` (fork beside a thread, digest
  context, cascade in `cleanup.rs`, `provider/mod.rs`, search exclusion), MCP tools. UI
  `side_chat_ui.rs` (`/side` and `/btw`, the pane, tabs kept per thread, opening where the
  setting says, chips and divider as T3, the Settings -> Subagents and side chats section),
  `relationships_ui.rs` (Lineage and Side chats in thread details, approvals roll up to the
  parent). `composer.rs` is the refactor behind it: one composer renders for any thread.
  `ComposerState` lives in `AppState::main_composer` for the open thread and in
  `SideChats::slots` per open side chat; composer code asks for the subject (`cs()`, `cs_mut()`,
  `view()`, `subject_id()`, `ckey()`) instead of naming fields, `view::composer(state, kit, pane)`
  draws either, and handlers run through `composer::act*` / `owned*` so they fire for the pane
  they were drawn for. The pane's keys are `side-<id>-composer` etc. (still ending in `composer`),
  `handle_global_key` takes the subject from the focused key so `when` contexts and commands
  follow focus, and background results (attachments, `@` search, failures) carry their pane. The
  pane omits T3's embedded extras (branch toolbar, header, PR watch). `/usage-limits`, file drops
  and `composer.sendAndNewThread` work from the pane as in T3 (the last sends there, then starts a
  new thread in the main view). `/side` and `/btw` are listed in every composer, disabled on a
  draft ("Side chats start after the first message."). Hiding the right panel keeps its tabs
  (`Files::hidden`); closing a tab or "Close all" deletes unused side chats.
- Multi-model send: `fanout.rs`. Shift-click (or Shift+Enter) in a new thread's model picker
  selects several models (`ComposerState::multi`; the current model seeds the set, fewer than two
  collapse, a plain pick resets), only in a main-pane draft in a Git project. The workspace shows
  a locked "New worktree" and the branch picker picks the base. Sending starts one background
  thread and worktree per model via `Ochre::launch_thread_as` (a caller-chosen thread id, so a
  failed launch that already made its thread is an "uncertain" send: toast with Open thread /
  Allow retry, and the same send is refused until allowed). Failures keep their models selected
  and restore the prompt, in place or behind a "Restore prompt" toast. A draft keeps its
  selection while another location is open, for the session (T3 keeps it per route, not saved).
- Triage: engine `triage/` (`cli.rs`, `context.rs`, `playbook.rs`, `service.rs`, `session.rs`),
  `ochre triage`, `.github/triage/PLAYBOOK.md` and `.github/ISSUE_TEMPLATE/via-triage.yml`, for the
  repo `lasatre/ochre`; UI `triage_ui.rs` (Triage an issue from the palette, T3's draft hero).
- Thread details card: `details_layout.rs` (the card no longer covers messages, and its popover
  closes on Escape and outside clicks). Found during 4.7, fixed as T3 does.

Not ported, with reasons.
- Scratch: the sidebar group header (Ochre's sidebar is flat, so "No project" is a project chip on
  each row); "Add a project to start" / "<selector> to start" draft headings (an Ochre draft
  always has a project); the draft selector is a palette view rather than an inline combobox with
  pin buttons; T3's workspace lease around removal (Ochre has no lease); docs/user pages.
- Side chats: T3's "worktree still being set up" refusal has nothing to refuse (a thread's worktree exists before the
  thread does). The delete confirmation follows the new Settings > General "Delete confirmation" switch
  (`confirm_thread_delete`, on by default; it also governs deleting a thread). Batch H (after 4.7) ported subagents as panel tabs (a subagent opens as a `Tab::Side` beside its parent or in its place from timeline rows, Lineage rows and the banner's side chats; no header, the tab's close never deletes it, provider subagents show T3's read-only bar), the subagent roll-up (banner "Subagent waiting", child approval cards, sidebar need dot and the snoozed
  thread's early wake count every side chat, delegated task and subagent under a thread at any depth: `ochre_core::side_chat::descendants`),
  Lineage merge-back (the fork's parent row), Stop on a working delegated task, "Disconnect agent session" (`Ochre::disconnect_session`),
  general thread @-mentions (the `@` menu lists other listed threads and the open thread's own side chats) and the thread chip hover card in
  sent messages (`relationships_ui::chip_card`; the composer's own pills have no hover hook in rune). Not ported: Lineage workflow
  groups (T3's provider-native workflow phases; Ochre has no such subagent grouping); Stop on a provider-native subagent (T3 allows it only for
  Claude's strong task refs, Ochre has no handle to interrupt one); details card's densities (no measured height, so the layout does not adapt to content).
- Multi-model: the server-outdated gate and the worktree-layout approval gate (Ochre has
  neither); "Draft changed while preparing" (no async preparation); per-model traits for the extra models (T3 has none either: only the composer's own
  model keeps its options, which the picker's Reasoning column and speed toggles now edit in a multiple-model send; the others use defaults);
  Shift+Enter toggles the first listed model, since Ochre's list has no
  highlighted row.
- Triage: OpenCode `--model`; T3-only paths (the Codex agent came with "Gaps batch F"). The repo `lasatre/ochre` does not
  exist yet: `ls-remote` falls back to `main` and the clone fails until it does;
  `OCHRE_TRIAGE_REPO` overrides it. The "Starting triage..." toast is untested headlessly.

**4.8 (provider switch with portable context handoff) is done**, in three commits (81a9378 and
05ca3eb engine, ee3eecd UI and CLI, 31c1677 other uses of the handoff). Core `handoff.rs` builds
T3's handoff text (history, side context, then "User message:"; a token budget and templates;
"Recovered context" when nothing fits, else T3's failure message) and `handoff_tests.rs` covers it.
A `Thread` keeps parked sessions per provider (switching back resumes the parked native session
and sends only what it missed) and handoff records, delivered once the provider starts the turn;
a slash command keeps the handoff for the next prompt. `Turn.selection` records the provider and
model a turn was sent with; `ItemKind::Handoff` (pending and delivered), `ItemKind::Notice`
("Native fork failed") and `ItemKind::Interrupt` (why a turn stopped, for the history) are new.
`Thread.pending_context` (`Fork` or `Imported`) makes the next prompt carry the thread's history
("Fork context" / "Imported context"). `ForkThread` branches natively only where T3's
`decideForkExecution` would (`ProviderKind::can_rewind`, a completed cut with cursor and session),
else portably, and a native fork that never reports a session falls back
(`fall_back_to_portable_fork`). Side chats that cannot branch get the parent's history through the
stable turn (`prepare_side_chat`) then the digest, and may switch provider (only subagents stay
locked). `RollbackThread` on a provider that cannot rewind drops the session and replays the kept
turns ("Recovered context"). The importer brings T3 `handoff` rows across as delivered dividers
and gives threads without a provider session `Imported`. Engine tests `provider_switch` and
`portable_context`. Facade `switch_provider` and `send_to`; MCP `thread_configure` takes
provider/instance and `thread_read` reads one item in pieces (`item_id`, `text_offset`,
`max_chars_per_item`, as the handoff text promises); CLI `ochre thread configure
--provider/--instance`. UI `provider_switch.rs`: the picker unlocks cross-provider picks in an
open thread and applies them lazily (the composer holds the pick and the next message carries it),
T3's pending and committed "Context handoff" rows, the model/effort divider, turn selection, and
T3's locked strings for a running turn, side chats and subagents.

Not ported, with reasons.
- Imported context applies only to T3-imported threads (Ochre's own threads always have a session
  record); history headers print `provider-thread=none` instead of a thread id.
- No `restart_and_resume`: it exists for T3's shared-config provider instances and Ochre has none.
- No native history injection into a provider (no adapter takes one); handoff is always text.
- Merge-back and `fork_delta` strategies (T3's workflow groups, also unported in 4.7).
- The attachment token allowance is not counted in the budget; attachments ride the prompt as usual.
- A parked Claude session is tied to the folder it ran in, so a move to another worktree makes
  switching back start fresh with the handoff.
- Provider subagents cannot switch provider (they stay locked as in T3's UI).
- (Checked against T3: its picker lock is live, its footer is always the selected model's, and a first run has no
  divider unless it forks, so the three "leftovers" that were here are T3's behaviour too. A queued message records
  the selection it is delivered with, as T3 does.)
- A parked native fork gets "Fork context" only while the context is pending.
- No provider chooser on fork (T3 has none).
- The fork divider's `from` needs the source turn's selection; older turns without one show none.

Next is 4.9 (i18n with T3's translation catalogs, MSI/winget packaging).

**4.4 (keybindings) is done.** Engine `keybindings.rs` (T3's defaults, `parse_shortcut`,
`parse_when` / `When::eval` / `print`, `merge` where a user rule replaces every default of its
command, `resolve` last-match-wins, and the file: `sync_defaults` seeding `<home>/keybindings.json`
like T3's startup sync, `upsert` with sibling defaults, `remove`, JSONC read, issues) and
`keybinding_service.rs` (cached, re-read when the file's mtime changes, `Update::Keybindings`). UI
`keys.rs` dispatches every shortcut through the rules with T3's context keys (window, composer
and terminal; the terminal passes bound keys on except Ctrl+B for tmux), `run_command` maps each
command; `keybindings_ui.rs` is the Settings page; F2 / double-click rename in `sidebar.rs`.
Palette shortcuts read the live bindings. The binaries link with an 8 MB main stack (debug view
code overflowed 1 MB). Not ported: the `when` clause's visual condition tree editor (the
expression is edited as text, with T3's validation and unknown-condition warning), macOS glyph labels and Option
glyphs, the web-only browser-shortcut notice, and `composer.cycleHost`, which can be bound but does
nothing. `composerRequiresModifier`, increase/decrease effort,
the maximized right panel, `editor.openFavorite`'s menu label and editing a project action's
shortcut from this page are in: see "Parity batch E".

**4.3 (appearance) is done.** Markdown: rune's mermaid and math features with `md.rs`
(math escaped unless `appearance.render_math`, Show code / Show diagram / Expand). Appearance:
palette Themes / Appearance views, glass, effort bars, panel animations, composer context
(`appearance_ui.rs`), Typography (`theme::typography`, fonts set in the poll hook), thread details
items and order (`details_items.rs`), sidebar row layouts (`row_layout.rs`). Custom themes:
engine `themes/` (`palette.rs` T3's color maths and `createVividThemeColors`, `mod.rs` the theme
file format and built-ins, moved to `ochre-engine/resources/themes.json`, `vscode.rs` the VS Code
importer and pairing) and `theme_service.rs` (`<home>/themes.json`, install/update/remove,
`use_theme` taking one half for a single-appearance theme, `Update::Themes`); MCP `theme_read` /
`theme_set`; CLI `ochre theme set|clear|show`; UI `theme_editor.rs` (the floating editor with a
live preview through `theme::set_preview`, Add a theme, Remove, card actions). Not ported:
custom CSS, Inspect app colors and background images (no CSS in rune), collections' multi-remove
dialog, "Show where used", the
editor's eyedropper, HTML preview width, environment identification and the row layout's
Environment and Linked issues items (one environment, no issue links), glass on pop-up
menus, font smoothing (macOS) and Mermaid's render-error text (rune falls back to the code block).
Open VSX search, the resizable editor panel and the installed-font picker are in: see "Parity
batch E".

**4.2 (usage) is done.** Engine `usage/` (pure: `readers.rs` per CLI log format with the state
each carries, `pricing.rs` LiteLLM's table parsed with tiers, speeds, bare aliases and the user's
prices, `mod.rs` the scan cache (`usage-scan-cache.json`: per file size, mtime, records, resume
offset with an FNV guard and parser state; deleted logs kept for the 92-day retention), dedupe,
aggregation and the page's merged `View`; `limits.rs` the Claude, ChatGPT, xAI and OpenCode Go
endpoints) and `usage_service.rs` (rates fetched daily to `usage-model-rates.json`, consent in
`Settings.usage_access`, limits every five minutes keeping the last good read); UI
`usage_page.rs` (Ctrl+U, sidebar chart button, palette "Open usage"; `c`/`t`/`l`, Ctrl+Shift+1..4).
Verified on real logs: Claude's logs and OpenCode's database scan in
0.9 s (release) and 56 ms cached. Live checks:
`live_usage_summary`, `live_claude_limits` (ignored by default). Not ported: Pi, Muse and
Antigravity usage (Ochre has none of those providers' logs readers; Antigravity's are protobuf),
Cursor limits, the CLIProxyAPI hub and HTTP quota sources, reset-credit redemption, Codex's
service-tier lookup in T3's database, multi-environment merging and the environment filter (Ochre
has one environment), provisional cached answers, account pooling across several accounts of one
provider (Ochre reads one account each). The chart's screen-reader table is in ("Parity batch E").

**4.1 (more ACP agents) is done**, in four steps agreed with the user: (a) done: ACP
sessions set the model, the agent's options and its mode (`acp.rs` `configure`, per-agent
`acp::Profile`), and the picker reads each agent's probed catalog (`models::acp_catalog`,
`Ochre::models`); (b) done: Kiro, Grok and fx (`provider::acp_profile`, `sign_in_check`), off by
default; (c) done: provider instances and the ACP Registry (`acp_registry.rs`: fetch, search,
binary installs checked against SHA-256, npm/uv installs at pinned versions, receipts;
`ProviderKind::Acp` + `Thread.provider_instance`; `Settings.acp_agents`; UI `acp_ui.rs`), verified
live with GitHub Copilot. Since then: the sign-in setup screen (`acp_auth.rs`, UI `auth_ui.rs`:
agent, terminal and credentials methods, URL elicitations, confirmation per launch, sign-out; the
built-in CLIs sign in with their login command in the same terminal), T3's per-agent handling
(`provider/acp_forms.rs` forms; Copilot events and restarts, Devin grouping, Kimi's log), native
sessions (`acp_sessions.rs`: list, import with replayed history, delete), custom models and a
15-minute registry update pass. Not ported: Copilot and Claude ACP subagent routing, Devin's
client terminals, ACP v2 (Claude ACP's experimental mode), Vibe retries, GLM usage, configurable
providers (`providers/*`); (d) done: Antigravity (`antigravity.rs`: Google's manifest, download
checked against SHA-512 and by an ACP handshake, `active.json` and install records, resolve as
custom path > managed > `agy` on PATH, per-profile launch env; `Flavor::Antigravity` in `acp.rs`:
eager authenticate, `session/resume`, model before its thinking level, permission answers from
the thread's mode, `interaction_` questions, `ask_question` forms, command tool calls, steering,
`provider/antigravity_outcome.rs` reading agy's session log for quota and API errors, the
15-minute inactivity stop; Google code sign-in through `agy --login`, Enterprise link, key
methods, `logout`; UI `antigravity_ui.rs`). Verified live: Google's real 1.5.21 release installs
and passes the handshake (`live_antigravity_install`, ignored by default); a real Google sign-in
was not done (no account). `ochre-fake-agy` is the test agy; `OCHRE_ANTIGRAVITY_MANIFEST_URL`
(or `Ochre::use_antigravity_manifest`) points at a development manifest. Not ported for
Antigravity: subagent child work (read from agy's sqlite and protobuf records), post-settle
replies from background commands and timers, edit patches built from chunks, `update_steps` as a
plan (Ochre has no ACP plan view), client file reads, image/audio/PDF prompt blocks, usage reading,
skills discovery, the `/logout` chat command, the free-space check, the compatibility advisory
feed, and more than one Antigravity instance. `OCHRE_ACP_REGISTRY_URL` (or `Ochre::use_acp_registry`) points
at a development registry whose `file://` downloads are allowed. Cursor is not ACP in T3 (Cursor SDK). The `ochre-fake-acp` binary is
the test agent (echoes model, effort, mode, auth and launch args).

## 5.8 Files follow agent changes (done 2026-12-03)
Phase 5 decision (2026-12-03): 5.1-5.7 are not planned; they are far more complex than their
value, and those files keep showing "The file is binary and cannot be displayed as text.".

T3 has no disk watcher; it refetches on a workspace mutation id. `ochre-ui` `workspace_sync.rs`
ports it: `mutation_id` (latest finished tool call that may write, via `tool_may_touch_files`, plus
the latest turn's after-checkpoint; running calls skipped; `None` when neither), and `advance`
(per-thread baseline on first look, so opening a thread refetches nothing; a draft that became a
thread compares). `sync_workspace` runs from `refresh()` (the Update stream) and `show_thread`;
no polling. A new id: open files reread (`Incoming::FileReloaded`), images reload in place
(`Thumbnails::reload`), the tree reloads keeping open folders, quick open, the `@` popup and
Ctrl+Shift+F rerun, `refresh_git(false)`, and the Changes/Uncommitted diff signature includes the
id. The refresh button rereads everything and has T3's aria label "Refresh workspace files" and
tooltips "Refresh files" / "Refreshing…". Engine: the file index for a thread's folder is
dropped when its turn finishes (T3's passive refresh). The fake Claude takes
`write:<file>=<text>`; the approval buttons have the key `request-allow`.

Dirty buffers (`file_drafts.rs`, T3 #62524): unsaved text is an `AppState.file_drafts` entry by
workspace and path, not part of the open tab, so closing the tab or switching threads still saves
it. `workspace_write` carries `replaces`, the revisions of the texts the save may replace; the
engine (`workspace::write_file`) holds a per-file lock over the check and the rename and answers
`changed-on-disk` when the file holds anything else or is gone. The editor then keeps the typed text,
stops autosaving and asks: Save (writes once without `replaces`, also a deleted file) or "Load the
file and drop my changes". A file out of sight says it in a toast and asks when opened again. One
save per file is in flight; each lands as the next one's base; one without an answer adds its own
text to `replaces` and is sent again when the link returns. A clean buffer takes the new text; the
caret stays at its byte offset, clamped to the new length; scroll is rune's own. Missing files show
"'path' does not exist."; other failures the engine's text, or "Workspace query failed." for a task
failure.

**Not ported / caveats**
- Text typed less than 0.5 s before the app quits, and a draft that waits for the person's choice, are lost when the app quits (as in T3's desktop app; T3's browser asks before a reload, Ochre's web client does not).
- The lock covers Ochre's own saves. Another program, or a checkpoint restore, can still write in the moment between the check and the rename.
- The Files tab's refresh also rereads every open file (T3 rereads only the selected one).
- The file explorer beside an open file has no refresh button of its own.
- A tool call that changes files outside the thread folder still counts as a mutation; a
  read-only Bash command also counts (T3 does too: commands may mutate).
- Comment gaps follow a file the agent changes on disk: `file_reloaded` remaps comments and the open draft with the same line mapping as typed edits (`remap_file_comments`).
- The refresh icon does not spin (no continuously repainting animations).

## 4.9 i18n and packaging (done 2026-12-03)
Commits: 5196c62, c848bf5, 3acd0cf, a9100b6, aedf439, 72c48da, 0f1c322, 016923c, a46b544,
fc67eae (i18n); 2d28f24 (packaging, was a17ecec before a history rewrite).

**i18n, `crates/ochre-i18n`.** Strings are keyed as T3's gt-react does (a hash of the English ICU
text, context and format, `key.rs`), so T3's catalogs apply unchanged. Write `t!("English {var}",
var = x)` (T3's `gt()`; `context = "..."` is `$context`), `jsx!("Plain text")` for T3 `<T>` text
with no variables (its own key, no ICU), `msg!("...")` + `Msg::text()` for constant tables. One
sentence is one string: never insert a translated word into a sentence; pick between whole
sentences by value (T3's rule). `icu.rs` is a small ICU MessageFormat (`plural`, `selectordinal`,
`select`, `offset`, `#`) with CLDR plural rules for the ten locales; `locale.rs` resolves the
`language` setting ("system" or a locale) as T3 does; `format.rs` formats dates, times, numbers
and relative times in the user's locale as T3's `Intl` calls do (Settings > General: Language
and Time format).
`cargo run -p ochre-i18n -- generate` scans `crates/*/src` for `t!`/`jsx!`/`msg!` and writes
`i18n/<locale>.json` (T3's text for the keys Ochre uses, "T3 Code" renamed to Ochre; a string
with "Ochre" is also looked up under its "T3 Code" wording). `generate --check` writes nothing
and fails on a missing key, a stale `.ochre.json` entry or an out-of-date catalog (must print
`missing 0` for every locale). `--export-missing <file>` lists untranslated keys for translators.
`<locale>.ochre.json` holds Ochre-only translations (`_machine_translated: true` until a person
reviews them); T3's text wins over it for the same key. `i18n/T3-LICENSE.txt` ships with T3's text.
**T3's catalog format (General Translation 12, T3 #46460).** T3's catalogs are message trees, not ICU
strings, and their keys are a hash of the tree (`{dataFormat: "MESSAGE_TREE"` for `gt()` text, `"JSX"` for
a `<T>`, `source`, `context?}`, sorted keys, SHA-256, 16 hex): plain text is a string, `["Thread on ",
["machine"]]`, `["count", "plural", {"one": ..., "other": ...}]`, `0` for `#`. Ochre keeps its own keys
(the hash of the ICU source, `key.rs`) and its `.ochre.json` files untouched; `ochre_i18n::tree` builds the
tree T3 would have for an Ochre ICU message to look it up, and writes T3's translated tree back as ICU
(a select keeps the branch order of the Ochre source, a plural is in CLDR order; apostrophes are doubled next to
an argument as T3's old catalogs did). A string with markup or elements (`{t, i, c}`) is not a message and is
skipped. Plain text is also tried under the other format, since T3 writes one English text as `gt()` in one
place and `<T>` in another. The old format (ICU strings under the hash of the ICU source) is still read.
`generate` reads T3 from a git revision, not the working tree: `--t3-repo` (default `../t3coderust`) and
`--t3-ref` (default `origin/main`; `git fetch` there first), so a stale checkout cannot matter; `--t3 <dir>`
reads `<locale>.json` files from a folder instead. A translation the committed catalog has but T3's revision no
longer does (T3 reworded or removed the string since the catalog was written) is kept and counted as `kept` in the
report; it leaves when Ochre stops using the string. The gate stays `generate --check` (`missing 0` everywhere).
After adding or changing a string: run `generate`, translate what `--check` lists into all ten
`.ochre.json` files, run `--check`. The headless checks in ru, ja and de showed no leftover
English besides names, ids and provider-reported text.

**Packaging.** `packaging/package.ps1 -Msi` builds the zip and a per-user MSI from
`packaging/ochre.wxs` (WiX 5.0.2, installed as a dotnet global tool: `dotnet tool install -g wix
--version 5.0.2`) and writes `SHA256SUMS`. `packaging/winget/` holds the manifest
(`lasatre.Ochre.yaml`) and `fill.ps1`; `.github/workflows/release.yml` builds and attaches them.

**Not ported / caveats**
- T3 `<T>` strings with tags or variables are objects in T3's catalogs and do not match Ochre's
  keys; those places use plain `t!` strings of Ochre's own.
- Ochre-only strings are machine translations (marked): review is welcome.
- Palette keywords stay English (T3's too); engine and server text stays English (T3's too),
  including model effort names a provider reports ("Medium").
- Numeric dates are padded differently from `Intl` in de.
- USD formatting is a per-language table, not CLDR currency data.
- The schedule "Once" time uses a text input, not T3's date-time picker.
- Message times: a hover row under each user and assistant message shows T3's day-aware time with its tooltip ("3:05 PM,
  10th December 2026" in English, "{time}, {date}" with the locale's long date elsewhere). The subagent elapsed labels
  (`AgentElapsed`) are ported (batch H): the timeline row's full form, the Lineage row's compact form, ticking once a second
  (`relationships_ui::subagent_elapsed_tick`); a Claude `Agent` call without a child thread shows its time only while it works (its end is not recorded).
- Wording that inserts a translated name as a variable is left where T3 does the same
  ("Move {label}", "Decrease {label}", "{field} price for {model}", "Reasoning: {word}",
  "Pull request #{n}, {state}: {title}", "{days} at {time}"); in languages with cases the
  inserted word stays in its dictionary form.
- ja: rune breaks lines with ICU4X's `new_for_non_complex_scripts`, so the Chinese/Japanese
  dictionary is not loaded and debug builds print "ICU4X data error: No segmentation model for
  complex script" to stderr on every layout. It is icu_provider's `eprintln!` under
  `debug_assertions` (release builds log nothing) and it does not change wrapping: ideographs
  break between characters either way, as UAX #14 allows. Not fixable without changing rune.
- The git actions dropdown was not snapped in de or ru.
- Packaging: the MSI is unsigned (SmartScreen warns); the ARP DisplayIcon is not set; a prerelease suffix is dropped from the MSI
  version (MSI versions are numeric); the release workflow has not run (it needs the
  `lasatre/ochre` repository); the winget manifest needs a real release URL and SHA256.

## Preview browser (Phase 6, 2026-12-04)
Done, in steps 2-6 and a round of fixes (last commit of the round: `docs: the preview browser is done`).

**Where it lives.** `crates/ochre-webview` is the only code that touches `wry`/WebView2 (child windows, a
safe trait API, `fake.rs` for tests; `cdp.rs` speaks CDP through WebView2's COM API with no debugging port
and `auth.rs` holds HTTP sign-in requests; unsafe is allowed in this crate and `ochre-video` only, ADR-021).
`crates/ochre-video` encodes H.264/MP4 with Windows Media Foundation (the OS encoder, BGRA to NV12 in Rust).
`ochre-engine`: `preview.rs` (T3's address-bar rules, per-project history in `<home>/browser/history.json`,
the per-thread tab registry, viewport and zoom math, the viewport rail resize math), `browser_profile.rs`,
`automation/` (the agent tools' engine: plain async Rust over a `PageLink` and a `PreviewHost`; `snapshot.rs`
builds T3's `ariaSnapshot` text from the AX tree and DOMSnapshot, refs are `ochre-<generation>-eN`;
`control.rs` is `SessionControl`; `focus.rs` is the focus emulation), `recording/`, `terminal_links.rs`,
`port_scanner.rs` (configured `previewUrl` probing). `ochre-mcp/src/preview_tools.rs` has the twelve tools
with T3's schemas and descriptions (golden test). `ochre-ui`: `browser_ui.rs` (views, events, airspace),
`browser_view.rs` (toolbar, empty state, error pages), `browser_tools*.rs` (More menu, zoom, appearance, find,
device toolbar, rails, aspect lock), `browser_agent.rs` (the window's side of the tools: a request travels to
the UI thread as a `BrowserJob`), `browser_annotate.rs` + `annotate/` (T3's Annotate overlay as plain JS/CSS),
`annotation.rs` / `annotation_card.rs` (the wire and the sent card), `browser_capture.rs` (camera button),
`browser_settings.rs`, `browser_profiles.rs`, `browser_popout.rs`, `browser_float.rs` (floating player),
`browser_auth.rs` (HTTP sign-in card), `links_ui.rs`.

**Choices worth knowing.** A native web view covers anything rune draws over it, so: pages stay alive per tab
(six at most, least recently shown closed and reloaded from the registry), a page hides while any modal or
intersecting overlay is open, and everything that T3 draws over the page sits beside it: the find bar and the
HTTP sign-in card under the toolbar, the device viewport rails in the margin the layout leaves for them, the
floating player's resize handles around it. Agents: tabs belong to the thread that opened them (8 per agent, 32
overall); a person's own input in the page takes control for 5 s; the agent's input is focus-emulated
(`Emulation.setFocusEmulationEnabled`) while it uses the page, for the whole turn (T3's `PreviewAgentActivity`,
fed by `TurnStarted`/`TurnFinished`), for 5 s idle outside a turn, and while a screencast runs, which is also
what keeps a hidden tab painting for a recording. A new tab made with an address waits for the document's own
ready state, since its load event is gone before the agent attaches (this was the 15 s wait of `preview_open`).
An agent's idle tab (hidden, 30 min unused) gives its slot to a new tab only when all 32 are taken (T3's
`freeIdleAgentSlot`). Results of tools that work a page carry T3's `toolIcon`; the work log shows that page's
favicon. HTTP Basic and Digest prompts are held (`BasicAuthenticationRequested`), shown as T3's "Browser
dialog", and reported by `preview_status` as an `auth` dialog; an agent can only dismiss it with its
`authChallengeId`. The configured `previewUrl`s are handed to the port scanner while the empty state shows.
Annotation envelopes keep T3's `screenshot: ref=` line but name the attachment Ochre sends
(`preview-annotation-<id>.png`); the sent bubble hides that link. The floating player keeps the page's shape, starts
under the details card, stays out of the composer and the card (T3's `previewMiniPlayerLayout`).

**Debug-only hooks** (debug builds): `OCHRE_DEBUG_OPEN_BROWSER=<url|blank>`, `OCHRE_DEBUG_BROWSER_SETUP`
(`zoom=1.5;device=iphone-se;appearance=dark`), `OCHRE_DEBUG_BROWSER_LOG`, `OCHRE_FAKE_WEBVIEW=ok|refused|download`,
`OCHRE_DEBUG_AX_DUMP=<file>`, `OCHRE_DEBUG_ANNOTATE=<json>` (`dev/annotate/`),
`OCHRE_DEBUG_BROWSER_CAPTURE=screenshot|record:<secs>`, `OCHRE_DEBUG_BROWSER_POPOUT=<secs>`,
`OCHRE_DEBUG_AUTH_ANSWER=user:password`. The fake Claude's `mcp-script:<file>` prompt runs a JSON list of tool
calls (`@tab` is the last tabId, `@auth` the last `authChallengeId`, `aria-ref=@text` a ref from the last
snapshot) and writes `<file>.out.json` with each answer and its `ms`; drive it with
`ochre thread send <thread> "mcp-script:<file>"` and `OCHRE_CLAUDE_BIN` set to the fake. Real-window checks use
throwaway `OCHRE_HOME`; no OS input is injected, so rune controls cannot be pressed in a real window (the
headless `ochre ui --script` covers them).

**Settings and data.** Settings > Browser (agent access with a per-project override, link target, floating
preview, search engine, default size/zoom/appearance, recordings, browser profiles); Maintenance > "Artifacts
and logs" (`browser_artifacts_after_days`, hourly sweep). Profiles are folders `<home>/browser/profiles/<id>`
(Incognito is WebView2 InPrivate, its folder deleted at start); artifacts `<home>/browser/artifacts`; favicons
`<home>/browser/favicons`; recordings an agent stops are moved to `<home>/attachments`.

**Not ported (and why).**
- Voice input in the overlay (Phase 6 voice); react-grab's bippy hook, `Xt` frames and source maps (T3 sends only
  `stack[0]`); the overlay's key isolation starts at pick start; a bare `element` pick (T3 has no producer either).
- Cookie import ("Import from") and passkeys (desktop-only heavy features); Incognito tabs share one private session until
  the last closes. A removed profile's open tabs stay open (T3's); their cookies are cleared at once and the folder
  is deleted when the last tab closes (a restart before that leaves the folder).
- HTTP sign-in: proxy challenges (WebView2 does not say it is a proxy, so there is no "The proxy" prefix) and
  NTLM/Negotiate (WebView2 raises the event for Basic and Digest only; the rest use the browser's own prompt).
  The card sits under the toolbar, not over the page. A dismissed prompt leaves the page as WebView2 shows it
  (its error page) where T3 shows the 401 body.
- Agent tools: Playwright selector engines beyond `aria-ref`, CSS, `css=`, `xpath=`, `text=`, `role=name[...]`,
  `a >> b` chains of css/xpath/text and `:has-text("...")` (no `:text-is`, `:visible`, `nth=`, `>> nth` or a role inside
  a chain, which reads the accessibility tree); cross-process iframes (their content
  is not in the tree); native HTML5 drag and drop (drag sends mouse events only); a generic wrapper without text,
  focus or a hand cursor is left out of the snapshot; no "Take control" button (T3's is on its server-hosted browser;
  the desktop has none, the page's own input does it). T3's 5 s grace on closing a tab is the server browser waiting
  for `pagehide` of a page the desktop host will destroy; WebView2 unloads its own page on close, so Ochre has no wait. Idle tabs are reclaimed only when full, there is no 1-minute sweep (T3's desktop has none either).
- Recording: T3's pulsing dot (a static red dot: no continuous animation); hardware encoding; WebM/VP9; MP4 only;
  a recording stops 1 MiB past the 50 MiB agent limit and is then refused as T3 does (T3 has no cap on a person's);
  the agent cursor and the click rings follow the window's colours (T3's key badge is a fixed dark pill too); the "Copied!" toast has no disabled state; the recording
  indicator of an agent's tab refreshes only when the tab registry moves; T3's "Storage" row for rotated logs.
- Separate preview window: its title is fixed at creation, as T3's is; it is a tool window (no taskbar button).
- Floating player: the chat column reflows around it as T3's canvas does (batch E); position and width carry over to the
  next tab that floats and are dropped when it closes, as T3's; no pill over the page (Ochre has a header with Open in right panel and Close; T3's pop-out
  pill action is the separate window in the More menu); the player's size is that of the page when it floated.
- Device toolbar: no size pill over the page while dragging a rail (the toolbar's fields show the size); no 150 ms
  commit delay for arrow keys.
- Browser: the find bar sits under the toolbar (a native window covers rune); the Zoom row of the More menu is three
  items and Appearance a flat radio list (pop-up menus have no inline buttons); Download reveals the saved folder
  (T3's button hands the server's copy over again; the file is already in Downloads here); the tab strip has no per-surface duplicate; the work log's page icon only shows for
  origins whose favicon was fetched in this run; HTML visual replies and MCP Apps (Phase 6 "Needs the webview":
  both are built, see below); terminal links across wrapped lines (the grid has no wrap flag),
  paths relative to a terminal's own cwd (the workspace folder is used).

## HTML visual replies, step 1 (Phase 6, 2026-12-04)
`html_preview` and `html_render` (T3's `toolkits/html`) with the storage and the capture view. Step 2 (the timeline
row, hiding the tool's work-log row, "Open full screen", timeline snapshots) is the next section.

**Where it lives.** `ochre-engine` `html_render/`: `bootstrap.rs` (T3's `injectHtmlRenderBootstrap`; the page script
posts through `window.ipc` when it has no parent frame, ids are `ochre-theme` / `ochre-contain-scroll` /
`ochre/notifications/*`), `theme.rs` (Ochre theme roles to T3's CSS variables, the guides), `page.rs` (file rules, caps,
vh rejection, image inlining by bytes), `protocol.rs` (what the host reads from a page, for step 2), `capture.rs` (the
CDP drive over a `PageLink`), `proxy.rs` (SOCKS5 that refuses private addresses), `facade.rs` (`Ochre::html_preview`,
`html_render`, `set_html_host`), `mod.rs` (`Reference`, `frame_height`, `reference_from_tool_call`). `ochre-mcp`
`html_tools.rs` (the two tools, hidden from outside callers via `THREAD_ONLY`). `ochre-ui` `html_capture.rs` (the
window's host: one shared capture view). Agent text: `thread_mcp.rs` "Visuals and preview". Published pages are
`<home>/attachments/<thread>-<uuid>-html.html`; the `Effect::DeleteCheckpoints` handler removes a deleted thread's.

**Capture view.** One sandboxed WebView2 (`ochre_webview::Sandbox`): own InPrivate profile (`<home>/browser/capture`), no
page script of ours, no devtools, new windows and downloads refused, top document pinned to `about:blank` and
`http://ochre-page.localhost`, every request through the proxy (`--proxy-server`, loopback included, WebRTC UDP off), and
a request interceptor (CDP `Fetch`) that serves the page from the made-up origin, answers a main-frame navigation away
with 204 so the page stays, and fails other requests to that origin. Its IPC posts only arrive as `ViewEvent::Page`, which
the capture ignores. It is kept "visible" at 1x1 and (-64,-64) because a hidden view never paints (a screenshot waits for
ever); it closes 90 s after its last use. One capture at a time. Pages are measured sequentially at T3's nine widths in the
same view (6 s for all; a failure publishes without heights), previews take 20 s.

**Not ported (and why).**
- T3 measures with Arial-metric fonts because its server is not the client; Ochre measures with the real default fonts
  (Segoe UI), which is what the live view uses.
- The viewer's theme is the theme set for that appearance in Settings (the contrast slider and the theme editor's draft
  are ignored); an `appearance` override uses the other half of the same settings, where T3 falls back to its own palette.
- `McpProviderSessions.recordHtmlRender` (recovering a render across a provider restart) is not built; the tool item's
  output carries the reference.
- A page whose subresources never finish, or that navigates while loading, waits for the 20 s timeout, as T3's does.
- The host to page messages (`theme_message`, `deliver_script`) and the readers in `protocol.rs` are built and tested, not
  yet used; CLI-started owners have no window, so previews there say so and renders publish without heights.

## HTML visual replies, step 2 (Phase 6, 2026-12-04)
The timeline row, its snapshots and "Open full screen". Commits cff5a60 (row) and the one after it (full screen).

**A deliberate difference from T3.** T3 keeps every page live in the timeline (an iframe each). Ochre shows a cached
PNG of the page and runs one live view only for full screen, because a live child web view in a scrolling list cannot be
clipped to it, takes the wheel from the list, draws over overlays (menus, toasts, dialogs) and costs 30-80 MB each.

**Row.** `html_row.rs`. `view.rs` turns a completed, non-error `html_render` tool item (`reference_from_tool_call` on its
output) into `TimelineRow::HtmlRender`, placed after the turn's "Worked for" fold and before the reply (while the turn
runs, where it happened); its tool row is not drawn; a failed or running call stays a tool row. The row is as wide as the
preview lane (`lane`: T3's `resolveChatCanvasLayout` without a floating player; Settings > Appearance > HTML preview
width, T3's Match chat / Wide / Full) and as tall as `frame_height` says, using the picture's measured height (or the last
one in the 200-entry height cache) where T3 uses the live page's. A static placeholder shows while it renders, "Unable to
load {title}" when it cannot. The hover action is T3's "Open full screen" (Maximize icon, top right, tooltip left).
Rune's virtual list puts its own layout callback on a row's root, so the row's column is measured by an inner element.

**Snapshots.** `ochre-engine` `html_render/snapshot.rs` and `Ochre::html_snapshot(page, width, scale, theme)`: the page
file is loaded in the capture view at the width rounded down to 8 px, shot at the display scale (`captureBeyondViewport`,
at most 8192 px a side) and saved as `<attachments>/<page>.w<width>.s<scale%>.t<theme hash>.h<css height>.png`. A key found
on disk is returned without a capture. A new theme removes the page's other-theme pictures, at most 6 per page are kept,
and `delete_thread_pages` removes them with the thread. The UI (`html_rows_tick`, every frame) asks only for rows built in
the last 3 s, one request per key, and shows the newest finished picture while a new one renders. Decoded images are let go
of (rows not built in 3 s, beyond 12 pictures or 192 MB, oldest first). The page's theme is `theme::html_theme`: the roles
the window paints with (the theme-editor draft, the theme-lacks-this-appearance flip and the contrast slider included), so
pictures match what is on screen; `HtmlHost::theme` replaced `dark`.

**Full screen.** `html_dialog.rs`. One more sandboxed view (`Capturer::show` serves the page through request interception
as the capture view does; the task that holds the `Capturer` ends when the dialog closes). The modal is the only overlay:
it reserves the page area's rect and the view hides when any overlay built above it covers the rect
(`Browser::overlays_above`). Sizes are T3's: card `min(92vw, 1176px)`, at most `min(86vh, 100vh-160px)` tall, `p-4`; zoom
50% to 200% in 25% steps sets the view's page zoom, so the layout width is `width / zoom`; Close, Zoom out, Reset zoom, Zoom
in and "Expanded {title} preview" are T3's strings. Links, images and shortcuts a page posts count only while someone is
using the page: the host asks the browser (`capture::user_is_active`: `navigator.userActivation` read in an isolated world
the page's scripts cannot change) and acts only on a yes, T3's activation rule. A link goes through `open_link` (the
Browser tab or the system browser per the setting; Ctrl or the Windows key is the system browser); inline images open the
lightbox (saved under `attachments/html-images`, removed when the dialog closes); a key runs only if it matches a chord of
one of T3's `HTML_RENDER_SHORTCUT_COMMANDS` and no other binding; Escape closes. Open pages get theme changes through the
host message.

**Debug hooks (debug builds).** `OCHRE_DEBUG_HTML_SNAPSHOT=<png>` (every picture is this file, for headless checks with no
capture view), `OCHRE_DEBUG_HTML_DIALOG=<zoom%>` (opens the first page on screen full screen) and
`OCHRE_DEBUG_FLIP_SCHEME=<secs>` (switches light and dark once). The fake Claude's `mcp-script` now also reports
`html_render` calls as tool calls, so the page shows on the thread.

**Not ported (and why).**
- T3's "Page unavailable / Reconnect to the environment and try again." toast is for a remote asset URL; a missing local
  file shows "Unable to load {title}" instead.
- A live page in the timeline (the difference above): a page's animation or interaction is only in full screen; the
  picture has no selection, wheel scrolling or find, and chat find does not search a page.
- Pictures over 8192 px a side are cut. Images at a web address open through the link rules (system or Browser tab), not the
  lightbox: the viewer reads files, and fetching a page's remote image needs the proxy that refuses private addresses.
- The dialog's page scrolls inside the card rather than the card scrolling (a native view cannot sit in a scroll area), and
  the card has no shadow. T3's `onFullscreenChange` pin (for its virtualized rows) has nothing to do here.
- A font setting reaches an open page with the theme message; a language change has nothing to send (a page carries no
  UI text of Ochre's).

## MCP Apps (Phase 6, 2026-12-10)
T3's MCP Apps for Claude Code. Commits: `mcp_app` helpers, host state machine, control requests and capture, driver
and picture, UI.

**Where it lives.** `ochre-engine` `mcp_app/`: `mod.rs` (reference, `resourceUri`, visibility, Claude tool names, result
shapes, the forgery guard `without_forged_app`, the stored document), `csp.rs` (domain rules, policy, injected `<meta>`),
`host.rs` (sans-IO `makeMcpAppHost`: every message checked, requests handed back as `Effect::Ask`), `claude.rs` (`mcp_status`
parsing, `find_tool` refusing ambiguous prefixes, deny-rule check `rules_may_cover_mcp_tools`, `tool_for_apps`, `capture`),
`context.rs` (`ui/update-model-context` notes: in memory plus `<home>/mcp-app-context/<thread>.json`), `driver.rs` (runs a
host in a `Capturer`; `Interaction` is what asks a person), `facade.rs` (`Ochre::mcp_app_*`, `mcp_app_snapshot`). Claude
adapter: `SessionInput::Control` sends a control request and `control_response` is matched by id; `init`'s `capabilities`
are kept; a finished `mcp__` call (not Ochre's own server) is held as `Action::CaptureApp` and reported once the document
was read (20 s limit, else the plain row). The item's output is `{"ochreMcpApp": ref, "result": mcp result}` (T3's
`t3McpApp`); `app_from_tool_call` accepts it only for the item's own server and tool. `ochre-ui` `mcp_app_ui.rs` (row helpers,
dialog, confirmations).

**How the page talks to the host.** The app is the top document of a sandboxed view, so a script added to every new
document makes `window.parent` a stand-in whose `postMessage` calls a CDP binding (`Runtime.addBinding` `ochreIpc`); the
host replies with `window.__ochreDeliver(msg)`, which dispatches a `message` event whose `source` is the stand-in (the SDK
checks it). Both are removed when the capture ends because the view is shared. A main-frame navigation is held (204) and
the dialog says "left its page and was stopped".

**Differences from T3.**
- The timeline shows a picture (as HTML replies do, see above); the live app is in the dialog only. The picture waits for
  the host protocol, then for the app's first `size-changed` (350 ms quiet, 2.5 s at most) and clamps it to 80..2000.
  Nothing that needs a person is done for a picture (writes, messages, links, downloads are refused).
- "Inline" display mode is the dialog's card; "fullscreen" fills the window under a header with "Exit full screen"
  (Escape also leaves it). Full screen needs someone using the page (`navigator.userActivation` in an isolated world), no
  question waiting and no open request on the thread; T3's "no input elsewhere in the last 5 s" has no equivalent because
  the page only has the keyboard when Ochre does not.
- Links need a click in the app (same check); a link goes through the link rules. Downloads are saved to Downloads under
  a free name (T3 offers a browser download), after "Save {names} from {server}?".
- The document has the page origin `http://ochre-page.localhost` (T3's iframe is opaque), so T3's cookie bootstrap and
  MessageChannel document binding are not needed; storage the app writes is shared with other previews in the capture profile.
- Model context notes: kept in memory and a file per thread; a note is dropped when its item no longer exists, and a
  `/clear` run (not a scheduled one) clears the thread's older notes (T3 also keeps fork lineage). Sent once per change, as quoted blocks ahead of a turn or steer, not
  to a slash command.
- Titles of tools (`annotations.title`) are not reported by Claude, so confirmations name the tool by its own name.
- A third-party frame an app declares in `frameDomains` could call the binding if it guessed its name; it can only speak
  as the app.
- The dialog forwards no shortcuts: T3's MCP App frame does not either (only HTML replies carry T3's shortcut
  bridge); Escape and Close leave it.
- ACP agents: not applicable (T3's ACP path has no MCP Apps; Codex has them since "Codex"). Threads of other providers give
  "This thread's provider cannot run MCP app requests."
- An agent-reachable tool for any of this: none, as T3 has none.

**Also fixed.** The adapter's `init` arm for the slash command and skill catalog was shadowed by the session id arm and
never ran; it runs now.

**Real-window check (2026-12-10).** Debug hook `OCHRE_DEBUG_MCP_APP_DIALOG=<secs>` opens the first app on screen live after that long. With a throwaway home, a scenario whose resource is a hand-written protocol fixture, a plain `ochre.exe` window and a `PrintWindow` of that process, the real capture made the picture and the live dialog ran the app (tool call through the session worked). It found that a page the host navigates to counts as user-activated for its first seconds (browser-started navigations carry a gesture), so `user_is_active` now also needs the document to be 5.5 s old (`performance.now()`): an app or HTML page cannot open links or ask for full screen on its own at load, and a real click in the first 5.5 s is ignored.

**Testing.** `ochre-fake-claude` plays a scenario (`OCHRE_FAKE_CLAUDE_MCP_APPS=<file>`, format in its header) and
`mcp-app:<server>/<tool>`; `tests/mcp_apps.rs` covers capture, calls, deny rules, notes, deletion, the whole host protocol
over a fake page and the picture. The real page (shim, binding, CSP, sizing) is in TESTING-LATER.md.


## Small batch 2 (2026-12-10): question attachments, suggested prompt, background activity, outside-agent tools

### Attachments on question answers
`AppState.question_files` (per answer key) holds the files saved for each question; paste, drop, the main paperclip and the
card's own paperclip all go to the open question (`question_target`, unless its panel is folded), through
`attach_paths` / `attach_bytes` / `attached(target, ..)`. The strip is `attachments::strip_of`. Submitting calls
`Ochre::respond_answer`, which appends T3's `Attached <image|file> "<name>": "<abs path>"` lines (JSON-quoted) after a blank
line (`provider::attachments::append_answer_files`), at most 100 files per request. `RequestDecision::Answer` is unchanged.
MCP `request_respond` takes `attachments` (question -> `{path}` / `{name, data}` list); CLI `ochre request answer --attach
QUESTION=PATH`.
Not ported: T3's "Answer changed while preparing attachments" and "Wait for attachments to finish uploading" errors (Ochre saves
files before they show, so nothing is in flight); the ` (text extracted to: ...)` suffix (Ochre has no document-text
extraction; the agent reads the saved path); `allowCustomAnswer: false` questions (Ochre has no such flag).

### Suggested next prompt
Settings > Labs (a new page) > Beta > "Suggest next prompt", default off (`Settings.prompt_suggestions`). The description is
T3's without its "Space on mobile" (see U3). On: Claude starts with
`--prompt-suggestions=true` (the flag's value is optional, so it is joined with `=`; checked against `claude --help` and the
CLI's own choice validation, no turn run). `Translator` turns a `prompt_suggestion` message after `result` into
`SessionOutput::PromptSuggestion`, only for a finished turn that is not a continuation and when no turn runs; the facade keeps
the last 256 in memory (`Ochre::prompt_suggestion`). Not for delegated threads or side chats (not asked at spawn). The composer
(`prompt_suggestion.rs`): placeholder plus a Tab key cap (the cap sits at the area's trailing edge, not after the text, since
rune's text area has no placeholder suffix); Tab takes it into an empty draft, Esc dismisses it per turn, the click on the cap
takes it. A running or waiting thread, a ready plan, a fresh-session banner, or a non-empty draft show the default placeholder.
`lib.rs` chains one `.on_focus` that calls `window_focus_changed` (background activity) and `notify_focus_changed`
(notifications, clears the badge), plus `.on_visibility`.

### Background activity profiles and provider update checks
Engine: `background.rs` (T3's preset table, Advanced overrides with `normalized`, the pure policy `may_run_scoped` /
`may_run_host_work`, `host_poll_secs`, a `Timer`; unit-tested with explicit times), `host_power.rs` (one PowerShell query
with `GetSystemPowerStatus`, `GetLastInputInfo`, `OpenInputDesktop`, as `keep_awake` does, so no `unsafe`; no other platform
reports anything), `provider_updates.rs` (install kind, latest-version URLs, parse and compare, cache 1 h / 1 min, 4 s timeout).
`Settings.background_activity` replaces `source_control.fetch_interval_secs` (an old value loads as an override).
UI (`background_ui.rs`): the Maintenance row (select + gear), T3's Advanced dialog, a host reading on the profile's active /
idle interval, the Git fetch and PR lookups gated by the policy, a provider health timer (enabled providers' `--version`
checks, every `provider_health_secs`), the Providers page "Updates" section (switch, "Update all") and the per-provider
"Update available" row with "Update now". T3's "client" is the one window: foreground = visible and (focused, or a key
press within 45 s); Windows Battery saver counts as host and client low power. The check starts after Claude Code's status
arrives; "Refresh" checks by hand and reports "Could not check provider updates".
Provider environment hooks for installs T3 would find otherwise and for tests: `OCHRE_CLAUDE_INSTALL=native|npm`,
`OCHRE_CLAUDE_LATEST_URL`.
T3's model-manifest fetch is in: see "Model list download". Not ported: other providers' version checks and
updates (the package managers pnpm, bun, yarn and mise are in: see "Parity batch E"); T3's thermal state;
per-environment scopes (one local environment); T3 uses the idle-time input signal only for the Diagnostics Host state (done); the policy never reads it (a window in the background counts as
background even if the user is busy elsewhere).

### Outside-agent tools
- `mark_unread`: `Thread.track.visited_at` (T3's `lastVisitedAt`; `ThreadTrack` also holds `fork_base` and `merges`). A thread
  made here starts visited; a turn completed since then is unread (`ThreadSummary.unread`, `merge::is_unread`), shown as
  T3's green "Completed" status in the sidebar. The open thread is marked visited while the window has focus
  (`visit_selected`). Imported threads (no visit) are never unread. `thread_shelve action: mark_unread`, `ochre thread shelve
  <thread> mark_unread`, T3's refusal "Thread {id} has no completed run to mark unread." T3 has no separate unread dot any more: its status slot reads "Done" (or "Failed") wherever the layout puts the time, as Ochre's does.
- Settling one's own thread: `thread_shelve settle` from the thread's own agent during its turn returns
  `{settles_when_turn_ends: true}` and settles after the turn if it completed and nothing else is open
  (`Ochre::settle_when_turn_ends`; T3 also waits out automatic follow-ups and watches, which Ochre does not).
- `thread_fork`: `source_point` (`latest_stable` default, `run`, `checkpoint` by ref name or commit), `merge_back` and
  `status` actions, `target_thread_id`. A merge records a pending `ContextMerge` on the target (decider refusals are T3's
  messages); the next prompt that is not a slash command carries it as a "Context handoff (merge_back /
  fork_delta_summary)" block built from the fork's turns after its branch point with the portable-handoff budget
  (`merge::prompt_context`, `handoff::select_history`), and `MarkTurnStarted` consumes it. Works for side chats too. `status`
  lists the thread's fork and merge transfers. CLI `thread merge-back`, `thread transfers`.
  A delivered merge leaves a "Context handoff" notice on the turn that carried it (T3 shows a handoff row; Ochre's is an
  `ItemKind::Notice`, "What happened in "<thread>" went to the agent with this message."). Not ported: T3's
  `refuseAboveDispatchModeLimit` for forks.
- `output_schema` on `delegate_task`, `thread_send` and `thread_launch` (and `ochre thread send --output-schema`):
  `Turn.output` holds the schema and the value; the prompt gets T3's instructions appended at the provider (not in the
  transcript); `submit_output` (thread agents only, allowed in plan and read-only modes) checks with the `jsonschema` crate
  (default features off, so no network references), up to 200,000 characters, T3's rejection wording; `thread_wait` returns
  `output` and takes `until_output`; `task_status` returns it. Slash commands, a missing message and unusable or over-32,000
  character schemas are refused as T3 does. Not ported: T3's "owing" rule across `/clear` boundaries.
- `tool_search`: thread agents only; T3's scoring (name 100 / part 3 / description 1), 10 results, schemas under 8,000
  bytes. Ochre lists every tool up front, so it only finds and describes tools and loads nothing.
- Skipped: `t3_feedback` (T3 analytics).

## Small batch 1 (2026-12-10, branch `feat/small-batch-1`)

Four T3 features: branch naming settings and title instructions, "Open in" editors, thread notifications, `/goal`.
Settings stay UI-only (ADR-007), so none of the new settings has an MCP or CLI route; T3 has none either
(`t3_environment_preferences_update` does not carry them).

**Branch naming and title instructions.** `branch_naming_mode` (`static` | `semantic` | `custom`), `branch_name_prefix`
(default `ochre`; T3 uses `t3`), `branch_name_instructions` and `thread_title_instructions` are settings and
`ProjectOverrides`, edited on Settings > Worktrees ("Branches") and Settings > General, with the usual project scope and
reset. `ochre_git::format_generated_branch_name` is T3's `formatGeneratedBranchName`; `create_worktree_with_prefix` gives a
static-mode worktree `<prefix>/<8 hex>` at once (T3 does the same in `ThreadLaunchService`), `rename_branch_exact` is
custom mode (the name is taken as given and fails when taken). `textgen::branch_name_prompt(message, mode, instructions)` and
the two title prompts follow `textGenerationPrompts.ts`; title instructions are appended as "Title instructions from the
user:" and replace the 3-8 word rule. Not ported: the commit-writing `policy.branchInstructions` T3 appends in non-custom
modes (Ochre's source-control instructions do not feed branch names); semantic mode shows its hint as the row's
description instead of a second status line.

**Open in (`crates/ochre-engine/src/editors.rs`, `crates/ochre-ui/src/open_in.rs`).** T3's catalog and
`resolveEditorCommand`: PATH with PATHEXT, Zed stable over preview/nightly, Kiro's `ide` only for the router, the Windows
install-folder fallbacks (`%LOCALAPPDATA%\Programs`, Program Files, JetBrains Toolbox scripts and numbered scripts), the 60 s
cache (stale answer returned at once, refresh off-thread, started when the engine opens), per-editor arguments (`--goto`,
`--new-window` for folders, JetBrains `--line/--column` with the project root, Zed's collision rule), cmd-shim unsafe-argument
rejection. Unlike T3, folders and reveals go straight to the file manager Windows is set to (`ochre-os/src/file_manager.rs`:
the registered handler's verb through `ShellExecuteExW`, `SHOpenFolderAndSelectItems` for Explorer, `/select` for the
replacements known to take it), with no PowerShell in between. The picker is in the thread details card ("Open in editor" block, movable and
switchable like the others) and the file viewer header (compact); picking an editor only sets the favorite
(`last_editor` in settings, T3's `t3code:last-editor`); the button opens; Ctrl+O opens the thread's folder in the favorite.
`Ochre::open_in_editor`, `ochre open [thread] [path] [--editor id] [--line n] [--column n] [--reveal]` (no thread lists the
editors), MCP `open_in_editor` (confined to the thread's folder) and `editors_list`. Editors break away from Ochre's job
object (`process.rs` now allows breakaway; provider children do not ask for it) so they outlive it. "Opened in {editor}" is a
toast (T3 announces it for screen readers only). Not ported: macOS/Linux discovery (macOS bundles, Linux `zeditor`, the
Cursor and OpenZFS `--version` probes, WSL, remote editor links over SSH, graphical session discovery) because Ochre is
Windows-only; icons in the menu (a native menu's item takes no colored picture; `open_in::item_icon` draws one for a menu
the app draws itself); the file manager's "unavailable until a path read settles" state; the shortcut label on the favorite.
Ochre adds Settings > Appearance > Open in: a button for each program (the split button returns where they do not fit),
programs switched off, ordered and added (`Settings::open_in`, guarded like every host setting; `ochre-os/src/programs.rs`
starts them without a shell, so batch files are refused). A program's own icon is read by the host
(`AssetRef::ProgramIcon`, by the program's id, never by a path a client names).

**Thread notifications (`thread_notify.rs`, `notify_ui.rs`).** `NotificationMode` (off by default) and
`in_app_notifications` are settings, edited at the top of Settings > Notifications. The gate (`Gate`) is T3's
`createThreadNotificationGate` as pure logic with its tests; the grace is driven by a clock passed in, `Gate::due` and
`next_due` replace its timers. `see()` reads a thread (pending request, usage limit, failed turn, completed turn; children
are not listed so never notify). Mapping choices: "background wake" is a turn a pull request watch started
(`Turn::notification`), "stopped" is an interrupted last turn, "snoozed" follows `Shelf::sleeping` and T3's rule for
completions during a snooze. The UI looks at every thread once at startup (so history is never announced), then at the
threads each committed batch touches; a lagged update stream re-observes everything with the grace timers paused (T3's
reconnect). Sounds: T3's two mp3s (`crates/ochre-ui/assets/sounds`, copied from `apps/web/src/assets`; T3 records no
separate origin for them, so they are covered by its MIT licence in `T3-LICENSE.txt`) play through `rodio` on their own
thread, one slot per kind. Windows toasts use `tauri-winrt-notification` with Ochre's AppUserModelID `lasatre.Ochre` when
the installer's Start-menu shortcut exists and PowerShell's id otherwise (dev); a click sends `Incoming::OpenThread` to the UI
loop through the same sender and waker `spawn_message` uses, which focuses the window and opens the thread. The taskbar count
is rune's own `WindowHandle::set_taskbar` badge (an overlay icon with the count and "9+"), so ADR-021 needed no change and
`ochre-webview` gained no unsafe code; its disc is rune's Windows 11 red, not T3's `#e5484d`. Cleared on focus and when its
thread opens. A thread's newer toast replaces its older one in Notification Center (`ochre-os` `show_toast` sets `ToastNotification.Tag` and a group; the wrapper crate is gone). Not ported: closing toasts that left Notification Center, and the browser
permission flow. Headless checks must not pop real toasts: in debug builds `OCHRE_NOTIFY_LOG=<file>` writes sounds, toasts
and badge counts as JSON lines instead (`OCHRE_NOTIFY_CLICK=1` also fires the click).

**`/goal` (Claude Code).** `ochre_core::goal` has `parse_goal_command`, `goal_command_stops_active_run` and
`ProviderGoal` (stored as `Thread::goal`, set by `Command::RecordProviderGoal`, dropped by `/clear`). The Claude translator
follows T3's `nextClaudeGoal`: "Goal set: ", "Goal active: <objective> (not yet evaluated | N turns)", "Goal cleared: ",
"No goal set", "Goal cleared after an unrecoverable error (", Stop hook feedback "[objective]: reason" counted as a check
with its reason, completion when a turn ends after the goal was checked with no subagent running; the CLI's "Goal set" and
"Goal cleared" confirmations stay out of the chat; a goal command is one text block. `Ochre::steer` and
`send_queued_now` stop running work first when the command sets or replaces a goal or ends an active one, and never steer a
goal into the turn; Claude's pause and resume are refused with T3's message. The banner above the composer (`goal_ui.rs`)
has T3's titles, the check count, the objective on hover and Resume/Clear; the sidebar says "Goal" for work a goal drives.
The fake Claude answers `/goal <objective>` (an objective containing `unmet` fails its Stop hook once), `/goal` and
`/goal clear`. Codex goals came with "Codex", pause and resume included. Not ported: OpenCode goals (native RPC in T3, not ACP), and the "slash commands wait until the turn ends"
exemption, since Ochre has no such rule.

**A fork never pursues its source's goal** (side chats and ordinary forks; `claude_session/goals.rs`, `codex.rs` tests). A native
fork copies the goal, and only the source keeps it:
- Claude Code: the first message of a `--fork-session` process is `/goal clear`, and the turn's own message waits for the answer
  (`DroppingGoal` in `provider/claude.rs`). The answer is swallowed. The new session id and `TurnStarted` come only after it, because
  `MarkTurnStarted` ends the thread's `provider_fork`: a start that fails, is stopped or is cut off by a restart before that forks
  again from the source. Any answer lets the turn go on, so a CLI without `/goal` still forks.
- Codex: `thread/fork` copies a goal only with `deferGoalContinuation` (read in Codex's source, 2026-12-25), which Ochre does not
  send. `thread/goal/clear` runs after every fork all the same, before the session id is reported; a refusal is ignored.
- Pi has no goals; its branch is a copy of the session file. Muse, OpenCode, Kiro, Grok, fx, Antigravity and added ACP agents are never
  forked natively (`ProviderKind::can_rewind`): the fork is a fresh session with the history as context. They resume only a
  thread's own session, whose goal is the thread's own.
- The history and the digest can quote the source's `/goal ...` message. Both already say that they are context and not a request,
  so nothing is filtered. Delegated tasks and scheduled runs beside a conversation start fresh sessions.
- A fork that got its session before this fix keeps the copied goal until `/goal clear` is sent in it.

## Small batch 3 (2026-12-10, branch `feat/small-batch-3`, on top of `feat/small-batch-1`)

**Timeline minimap** (`timeline_minimap.rs`; T3 `TimelineMinimap.tsx`, `timelineMinimapItems.ts`, the
`resolveTimelineMinimap*` helpers). Pure logic with T3's tests ported (items, mark grouping, fisheye,
turn visibility, current turn, hit strip, 1,500-unit preview clamp, thread autolink "a thread", tight
lists, footnotes). `view.rs` `timeline_in` wraps the scroller in a box and adds the rail as absolute
children; the lit turns come from rune's `on_visible_rows` on the virtual list (`AppState::minimap_visible_rows`),
the jump is `Tx::scroll_key_to(row, 24)`, the wheel is `wheel_scrolls("timeline")`. The main timeline's rect
now redraws the view when it changes size (the rail is placed by it). Persistent when the lane's left gutter
is at least 48 px (wide window, no inline details card), else only while hovered or focused.

Not ported:
- The reply text of a turn still running comes only from its streaming row, and narration folded into a
  "Worked for" fold or tool group is not read: only reply rows shown in the timeline count (cheap, and
  T3 shows the last message anyway).
- Context chips and assistant quotes read as their labels through the timeline's own `inline_refs`, not T3's
  `assistantCitationsToPlainText`; the thread-autolink rule is kept for `t3-thread://` text although Ochre makes no
  such links.
- T3 forwards a wheel through a smoothed glide (`timelineMinimapWheel.ts`); Ochre uses rune's own wheel scroll.
- Hover on touch/"pointer:fine" media queries, and the tooltips of the two turn buttons use rune's help text.

**Boring sidebar** (`boring_sidebar.rs`, `sidebar.rs`, `settings_view.rs` Labs page, `row_layout::folder_layout`).
On the Settings → Labs page (one Beta section, boring sidebar rows first, then "Suggest next prompt", as in T3):
"Boring sidebar (group by project)" and the nested "Two-line folder rows", both device-level, default off (`boring_sidebar`, `boring_sidebar_multiline`). Grouping,
preview of six, open-thread rule and the folder dot follow T3's logic with its tests. Folder open state is kept in
`boring_sidebar_closed` (default open); "Show more" state is not kept, as in T3. Active and working threads share the
folders, sorted by `ThreadSummary.latest_user_message_at` (new engine field: newest non-resumed turn); drag reordering
and the Working section are off in this mode.

Not ported:
- A row that waits for its subagents reads "Waiting" with the time since its own turn ended (`sidebar::waits`): it counts
  delegated and provider subagents that have work left. A background command that holds a thread is not on the wire yet.
- (The folder dot's "failed" state is built: `ThreadSummary.failed` is T3's `hasUnseenRunFailure`, the latest turn failed
  after the thread was last opened; a thread never opened, as an imported one, stays quiet. The row says "Failed", and
  "Done" (T3's current word) where it said "Completed".)
- The folder's drag-to-composer and the sidebar tree-navigation ids (`data-sidebar-parent`).
- Folders per project group across environments (Ochre has one environment); the legacy per-cwd expansion keys.
- `workflowSkippedRunsKept` and the other Labs rows (guest links, linked environments, workflows, simlock,
  agent feedback) need T3 features Ochre does not have.

## Pull request and CI tools (2026-12-10)

T3's agent PR toolkit (`apps/server/src/mcp/toolkits/pullRequests`), engine, MCP and CLI; the PR page UI is a later task.
Names are T3's (`pull_request_read`, `pull_request_list`, `pull_request_create`, `pull_request_update`,
`pull_request_respond`, `pull_request_review`, `pull_request_merge`, `ci_logs`, `ci_rerun`) with Ochre's snake_case
arguments (`review_thread_id`, `expected_head_sha`, `add_labels`, `tail_lines`, `include_resolved`, `next_cursor`).

Where it lives. `ochre-engine/src/github_pr.rs`: every GitHub call (`impl Gh`, REST and `gh api graphql --input -` with
the document and variables on stdin), pure helpers (`is_head_sha`, `actions_job_id`, `tail_log_lines`).
`ochre-engine/src/pull_requests.rs`: the tool operations on the facade (`pr_read`, `pr_list`, `pr_create`, `pr_update`,
`pr_respond`, `pr_review`, `pr_merge`, `ci_logs`, `ci_rerun`, `pr_scope`, `thread_has_forge`), returning the tool JSON.
`ochre-mcp/src/pull_request_tools.rs`: definitions and argument checks. `ochre pr browse|read|create|update|respond|review|
merge|logs|rerun` call the same tools (`pr list|link|unlink|watch|unwatch` keep their meaning: a thread's linked PRs).
`ochre-fake-gh` was rewritten as a state-file fake of every endpoint and GraphQL operation used (see its header for the
state keys; it records reviews, merges, auto-merges and re-runs for tests to read). Tests: `ochre-engine/tests/github_pr.rs`
(GitHub layer), `ochre-engine/tests/pull_requests.rs` (each tool end to end, with a local bare repository behind
`url.<bare>.insteadOf` for the push), `ochre-mcp/tests/pull_request_tools.rs` (visibility, scoping, live-turn rule, argument
checks).

Targeting follows T3's `locate`: `url` (extra), else `repository` + `number`, else the PR of the checkout's branch (open one
first, then any state); a thread agent acts for its own thread, an outside client must pass `thread_id` or `project_id`
(T3 needs a thread; Ochre's CLI cannot have one). A thread whose project has no GitHub remote does not list the tools nor
call them (T3 `hiddenWithoutForge`); `tool_search` hides them too. Scoping is Ochre's existing rule (ADR-012/017): the three
reads work for any thread agent, every write needs the caller's own live turn and refuses a `thread_id` above the caller's
permission mode. The agent instructions gained T3's "use pull_request_* instead of gh" sentence.

How GitHub is asked, so the real thing can be compared with T3: reads use REST (`pulls/N`, check runs and statuses, compare
for `behind_by`, `issues/N/comments`, `pulls/N/reviews|comments`, the diff with the `application/vnd.github.diff` Accept
header, then the paged files API when the whole diff is refused or over 8 MiB); the listing is the GraphQL `search` T3 uses
(`is:pr`, state, `author:`/`review-requested:` for involvement, a quoted phrase, `sort:updated-desc`, `repo:`); review threads
are GraphQL (100 per page, 10 comments each, then `node(id)` for the rest; `unresolved_threads_truncated` after 10 pages); edits
are REST `PATCH` (title, body, state) and GraphQL (ready, draft); replies and resolve/unresolve are GraphQL after checking
the thread belongs to the PR; reviews are REST with `commit_id` pinned to the head `expected_head_sha` names (a hex prefix of
7 or more characters works, a moved head refuses with T3's text); merges read `PullRequestActionState`, merge directly or arm
auto-merge (always auto in a merge queue; with `auto` asked, auto only when `mergeStateStatus` is not clean, has-hooks or
unstable, like `gh pr merge --auto`), with `expectedHeadOid`; the repository's `allow_*_merge` and `allow_auto_merge` are checked
first. Stack: `GET repos/o/r/stacks?pull_request=N`, the open layers are pinned to the heads read, then `PUT
pulls/N/merge-async` and a poll (5 minutes), or `enablePullRequestAutoMerge(includeStack: true)` for auto, with T3's
"The stack changed..." errors. CI: log tails by `actions/jobs/ID/logs` (5 failing checks read, the rest named), the check run's
conclusion, output and annotations when a log is missing, re-runs by run (`rerun-failed-jobs`) when the selection is exactly a
run's failed jobs, else one job at a time; a re-run clears `checks_pending` on the thread's watches (T3's `checks-reopen`).

Not ported:
- Review guide tools: ported 2026-12-10 (see "Pull request page, second pass").
- `pull_request_create` `private` (GitHub has none; fails with T3's message, nothing pushed) and the push-hooks approval
  question (Ochre has no hook-approval state; the push runs the repository's own git hooks as `git push` does).
- T3's viewer-permission pre-checks (`ACTION_ACCESS_REFUSALS`) and merge capabilities per host: GitHub's own refusal text is
  returned instead. The `removeAgentCreditsOnMerge` merge-message rewrite (a T3 setting Ochre lacks).
- Reviewer candidate matching: `request_reviewers` sends logins and `org/team` slugs straight to GitHub and maps its refusal
  to "No reviewer named X can be requested on this PR."
- Revert (the page action, GitHub `revertPullRequest`) is in the actions menu of a merged pull request with an inline confirm. Stack rebase, `update-branch`, delete-branch and approve-workflows are page actions, not tools.
- `conversation.truncated` for comments (T3 caps the activity read; Ochre reads up to 500 per list and does not say when it
  stopped), response caching and ETag revalidation, request batching and GitHub quota tracking.
- Check de-duplication across workflows (the check-runs API already answers the latest run per name), `description` on checks,
  `visibility` (private PRs), and the timeline row labels T3 gives each of these tools (`t3McpToolPresentation.ts`; Ochre
  shows MCP calls as plain tool rows).
- Other hosts (GitLab, Forgejo, Azure, Bitbucket): ADR-001 does not exclude them. GitLab and GitHub Enterprise are built (see "Other source-control hosts"); the rest are part 2.

## Pull request page (2026-12-10)

T3's `/pull-requests` page and detail (`routes/_chat.pull-requests.tsx`, `components/pullRequest/*`), native.
Opened from the sidebar footer (git-PR icon) and the palette ("Open pull requests"; T3 has no shortcut for it). Escape closes
menus, then the page.

Where it lives. Engine: `ochre-engine/src/pr_page.rs` (pure: T3's `parsePullRequestQuery`, filters, merge-readiness /
blocked-on-me / size / date sorts, groups, `ListPrefs`, saved views and their name rules, link and commit-URL resolution; unit
tests), `github_page.rs` (`impl Gh`: the rich GraphQL listing with repo qualifiers and filter qualifiers, detail with viewer
permissions and merge methods, activity with commits and verdicts, viewed files, update-branch, approve-workflows, delete-branch,
disable-auto-merge), `pr_page_ops.rs` (facade: `pr_page_list|detail|activity|diff|files_viewed|set_viewed|act|merge|comment|
resolve_thread|review|edit|set_labels|checkout`; reviews, comments, merges and edits reuse the agent tools' operations). Git:
`ochre-git/vcs.rs` `fetch_pull_request_head`, `checkout_branch_at`, `has_tracked_changes`. Settings: `pull_request_links_open_in_app`
(default on) and `pull_requests {list, views}` (list controls and saved views, per device, in `settings.json`; T3 uses
localStorage). UI: `pr_page.rs` (state, list, rows, link routing), `pr_filters.rs` (Sort / Filters / Views menus, view dialog),
`pr_detail.rs` (header, actions, confirms, checkout), `pr_tabs.rs` (Summary, Timeline), `pr_code.rs` (Code tab, draft line comments,
composer). `ochre-fake-gh` answers all of it. Tests: `ochre-engine/tests/pr_page.rs`, the `pr_page` unit tests.

Behaviour worth knowing. The list is one GraphQL search per host over every project's repository (T3 does the same); typed
qualifiers override the Filters menu per key, as T3's `{...menuFilters, ...typedFilters}`; the host gets the text after 300 ms, the
rows narrow locally at once. Group order and ranking are T3's. Detail opens beside the list as tabs; from a thread a PR link opens
a `Tab::PullRequest` in the right panel instead. The header's primary control is T3's `resolvePullRequestPrimaryControl`
(Resolve conflicts / Ready for review / Merge / Enable auto-merge / armed badge / Merged / Closed); "Confirm ...?" arms for 3 s
and Escape disarms. Merges and reviews are pinned to the head the reader was shown (`seen_head`), "Load new commits" moves it.
Review line comments are a local draft (Add to review) until "Submit review"; per-file Viewed marks call GitHub's
`markFileAsViewed` / `unmarkFileAsViewed` and show "Changed" for `DISMISSED`. "Check out" fetches `refs/pull/N/head`: in a
worktree it reuses an existing worktree of the branch, else makes one (a fork or a taken name becomes `pr-N-<branch>`) and opens a
draft thread there; "Resolve conflicts" does that with T3's prompt in the composer. Links go through `open_link` (chat, terminal,
git actions, linked rows); Ctrl-click always goes external.

Not ported, with reasons.
- The stats batching and optimistic overrides, response caching, the `Replay`/multi-environment/server and Host (non-GitHub)
  pickers: single environment (Ochre has one machine, ADR-001). The quick actions show on row hover and on every row while Shift is held
  alone (`on_modifiers`, `pr.speed_mode`); "close by dragging across rows" (T3's sweep) is not ported (far more machinery than a click per row).
- Not ported: the checks popover and the cut-line notes of the file tree filters.
- Ported (gaps/b): "Add to agent" on the lines of a diff or guide-excerpt draft (a new thread in the project with `add_selection`'s
  prompt) and "Add to chat" on a comment, review or thread (a new thread with `pr_handoff::add_comment`: T3 attaches a context
  chip to the composer beside the page; Ochre's page has no composer beside it); task-list checkboxes of the description toggle
  and save it (`toggle_description_task`); reactions have T3's names, the "You, A and 2 others reacted with ..." tooltip (the
  host's actor logins are read) and bars on reviews (GraphQL, REST has none) and on each review thread comment.
- The Author and Label filter pickers list values from the rows read; the Author menu's "Search people..." asks the host. The
  reviewer picker lists collaborators (no search box inside a menu: rune's Menu has none) and does not offer teams.
- The Views and Filters menus are Ochre's menus (checkmarks, not radios). State and Involvement are in Filters as in T3 and also
  always shown as two quiet dropdowns beside the page title: T3 shows those only once the list is scrolled (its condensed topbar);
  rune gives scroll offsets only to `Live` values, which cannot switch interactive elements, so Ochre shows them always.
- A thread's "pull-requests" surface (the list of linked items); linked rows open the PR directly.
- Preview browser: a link a page opens in a new window routes pull request links to the page; plain top-level navigations stay
  in the tab (T3's coordinator also catches those).

## Pull request page, second pass (2026-12-10): guides, stacks, editing

Review guides (`ochre-engine/src/review_guide.rs` pure: T3's stored shape, prompt, output schema, clean-up against the real diff,
excerpt lines read from the PR diff; `review_guide_ops.rs`: the run). A run fetches `refs/pull/N/head` and the base into a scratch
worktree under `<home>/review-guide-scratch` (hooks off, removed afterwards with its private ref), reads the change with
`git diff --unified=0`, runs Claude Code with `Read,Grep,Glob` and `Bash(git diff|log|show:*)` only (`--permission-mode dontAsk`,
`textgen::generate_reading`) and stores `<home>/review-guides/<host>/<owner>/<repo>/<n>.json`. Running/Failed are in memory like T3's.
Stale = the stored head differs from the PR's. Only Claude Code can write guides (an ACP text generator cannot investigate a
checkout; T3's refusal is kept: "Review guides need a coding agent that can read the checkout..."); the model is Settings > Commits &
pull requests > Review guides (a Claude model, else the writer model when it is Claude, else Sonnet). Tools `write_pull_request_guides`
(1-20 PRs) and `read_pull_request_guide`, CLI `ochre pr guide-write|guide`. UI `pr_guide.rs`: rail, stops, attention, excerpts,
lettered notes, files (open in Code), questions that open a thread with the stop in the prompt, Finish review opens the composer.
Ported in gaps/b: comments on excerpt lines (click a line number: Add to review joins the Code tab's pending comments, Add to agent starts a thread), the tour position kept in the session when the tab closes (`pr.guide_progress`, keyed by pull request and guide head, as T3's `guideRunStore`; T3 does not keep it across restarts either) and per-project guide model and instructions (`ProjectOverrides`, Settings > project scope).

Stacks: the header's stack button, menu (layers, Merge stack, Auto-merge stack, Cancel stack auto-merge, Rebase stack) and a
confirmation dialog listing the layers (`pr_stack.rs`). T3's rebase is a git cascade, not GraphQL: `ochre-git` `cascade_rebase`
replays each open layer onto the rebased one below in a scratch clone and pushes with `--force-with-lease`; `Gh::rebase_stack`
adds T3's checks (pinned heads, top layer, the `PullRequestBranchAccess` GraphQL permission check). Errors are T3's, including
"The stack changed at PR #N after K layers. Earlier updates remain on GitHub." (a failed lease). The clone uses the project's remote
URL, so the user's own git credentials push (T3 injects a token header). Layer titles are the head branch (the stacks endpoint
read here has no title).

Handoffs (`pr_handoff.rs`, `pr_handoffs.rs`): Ask a question, Explain, Fix findings in a thread (worktree checkout + prompt), Fix in
a thread on one review thread, Resolve conflicts. T3 attaches the context as composer chips; Ochre puts the same words in the
composer text.

Editing (`pr_edit.rs`): title and description in place, "+" pickers for reviewers and labels, Allow edits from maintainers. Also:
reactions (`pr_reactions.rs`, REST per subject), row quick actions, "Load more files" (diff cursor), `#diff-<sha256 of path>`
anchors scroll to the file, composer as a popover on the Review button, `ochre-fake-gh` learned all of it.
## Small batch 4 (2026-12-10, branch `feat/small-batch-4`, on top of `feat/small-batch-3`)

**Managed policy** (`ochre-engine/src/policy/`, `ochre/src/policy_cli.rs`; T3 `apps/server/src/policy`,
`packages/shared/src/managedPolicyFile.ts`, `packages/contracts/src/managedPolicy.ts`, `docs/user/managed-policy.md`).
The schema (`document.rs`, unknown keys refused), the loader (`source.rs`: `C:\Program Files\Ochre\policy.json`, the
registry key `HKLM\SOFTWARE\Policies\Ochre\Ochre` as one `Policy` JSON string or Group Policy template values and
checkbox subkeys, exactly one source, T3's refusal messages, exit code 77), a `PolicyEnvironment` trait for tests and a
`winreg`-based reader (`registry.rs`, safe API, 64-bit view). It loads when the engine opens (`Ochre::with_store`; tests use
`Ochre::with_policy`). `Ochre::settings()` is the effective settings (policy locks and pins over the user's stored ones, a
default permission mode above the ceiling lowered); `update_settings` refuses a write that moves a locked path
("{path} is managed by {org} and cannot be changed.") and keeps the user's stored values under locks. Enforced:
`maxRuntimeMode` (thread creation, mode switches and turns; Plan counts as the narrowest, Ochre has no `auto` mode),
`providers.allowedDrivers` and `instances` (T3's driver ids, pins on binary, args, env of each provider and added ACP
agent, everything launch-related under a ceiling), `webhookTasks` (webhook triggers answer 403 `blocked_by_policy`, tasks
say why instead of "Listening"), and settings `{value, locked}` keyed by `settings.json` dot paths
(`ochre policy settings` lists them). UI: Organization row in About, "Managed by {organization}." on locked rows (New
threads, Notifications, Webhook, provider cards). CLI `ochre policy check|show|settings|templates` (ADMX and en-US ADML with
Ochre names). The owner reports its loaded policy in `endpoint.json`, so `policy show` can say a restart is due.

Not ported / decisions:
- Plain-file path is the literal `C:\Program Files\Ochre\policy.json`, not `%ProgramFiles%` (T3's reason: the variable is
  user-settable). `OCHRE_DEV_MANAGED_POLICY_PATH` reads a file instead in debug builds only (T3's dev override).
- Parsed and validated but with nothing to restrict in Ochre: `clients`, `connect`, `previewTunnel` (no remote clients, no
  T3 Connect), `browserCookieImport` (no cookie import yet), `worktreeLayoutCommands` (enforced since multi-repo; no layout commands until multi-repo
  projects), `telemetry` (Ochre sends none), `updates` (no auto-update). The template lists them with a "no effect" note.
- No macOS profile (`.mobileconfig`) or Linux path: Ochre is Windows-first (`/etc/ochre/policy.json` is read off Windows for tests).
- Settings paths are Ochre's snake_case `settings.json` paths, not T3's camelCase. Ochre saves its whole settings file, so a
  policy default (unlocked) applies until the first save and is then the user's value; T3 keeps defaults out of the file.
  A writer or review guide model whose provider the policy bars is cleared (T3's `textGenerators` clearing; Ochre has no other text-generator field). Locks reach project overrides only
  for the keys a project can override. Only a subset of settings rows dim as "Managed by" (the rest are refused on save, with the
  error banner); an `acp_agents` lock is by agent id.
- No "restart needed" nudge in the window: T3 has none either (only `policy show` says whether the running server loaded the installed policy, which `ochre policy show` ports).

**Background service** (`ochre/src/service.rs`; T3 `apps/server/src/cloud/bootService.ts`, `serviceLauncher.ts`, `cli/service.ts`,
`docs/user/background-service.md`). `ochre service install|status|restart|uninstall [--home]`: a Task Scheduler task
`ochre-<domain>-<user>` (XML from T3's, UTF-16LE, logon trigger plus a one-minute repeat with IgnoreNew, `conhost.exe --headless`)
running `ochre __service-launcher`, which holds `<home>\runtime\service-launcher.lock`, runs `ochre serve` with
`<home>\service.env` (dotenv syntax; `PATH`, `OCHRE_HOME`, `OCHRE_SERVICE_LAUNCHER` cannot be overridden), logs to
`<home>\logs\boot-service.log` (10 MiB, then `.1`), starts the owner again 5 s after it exits (15 s when it dies young, 60 s
after a policy refusal). `/End` kills the headless console host without telling the launcher, so the launcher watches its parent
process and stops (and ends its owner) when the host goes. Status, problems (`service-disabled`, `service-stopped`) and the
other-home refusal follow T3's wording.

Not ported / caveats:
- Windows only (T3 also has systemd and launchd); `service protect`, `t3 up`/LAN, `t3 update`, `t3 uninstall` and version
  selection have no counterpart. No `restart-pending` problem (no versioned runtimes).
- The owner holds the data directory exclusively (ADR-007): while the service runs, the window cannot start on that directory
  ("the Ochre background service owns ... run `ochre service uninstall`"). The window is not a client of a running owner yet.
- Agents cannot install the service (CLI only, like T3's).

**Prompt links** (`ochre-engine/src/prompt_link.rs`, `ochre-ui/src/prompt_link_ui.rs`, `ochre/src/{lib,scheme}.rs`,
`packaging/ochre.wxs`; T3 `packages/shared/src/promptLinks.ts`, `apps/web/src/components/promptLinks/`,
`docs/user/prompt-links.md`). `ochre://new?prompt=&repo=&provider=&model=&pr=` (and T3's `https://app.t3.codes/new?...`)
parse as T3's do (8,000 cap, hidden and tag characters removed with the count, a joiner kept only inside emoji, T3's error
sentences with Ochre's name) and open a draft: in the project whose primary remote is that GitHub repository (the newest if
several), else in "No project" when it exists, else the project a new thread would use. Provider and model apply when the
provider is set up and allowed, else a note. A draft that already has text is not overwritten without the toast's "Replace
draft". Never sends, never changes mode, branch or worktree. "Copy prompt link" (and "...with repo and model" when the project
is a GitHub repository) in the command palette and on a sent message copy `ochre://new?...`. `ochre-app.exe "<link>"` or
`ochre "<link>"` forwards it over the owner's endpoint (MCP tool `open_prompt_link`, refused for agents inside a thread) to the
open window, or starts Ochre with it. `ochre scheme register|unregister` writes the per-user `HKCU\Software\Classes\ochre`
keys the MSI also writes (the wxs header no longer says "no URL scheme").

Not ported:
- T3's hosted landing page on app.t3.codes ("open in the app / browser / download page", Remember my choice) is T3's server.
- Thread prompt links (`/<environment>/<thread>?prompt=`) and thread references (they name T3 environments).
- A pull request link (`pr=`) finds the newest non-archived thread that has the pull request linked (`thread_linked_to_pull_request`, local threads only; T3 also asks other environments) and opens it with the prompt in its composer; else, with the repository here, a toast asks "Check out {pullRequest}?" and the button makes the worktree (`pr_page_checkout`) and opens a thread there with the prompt. A missing repository's "Clone" button clones under `<home>/projects` (Ochre has no new-projects-root setting, T3's ghq layout is not ported) and opens the link again in the new project, keeping the prompt (T3 asks to open a pull request link again). A model the catalog does not offer falls back to the default with T3's note (no catalog loaded yet: the name is taken as is).

## Multi-repo projects (branch `feat/multi-repo`, 2026-12-10)

Ported from T3's `docs/user/multi-repo-projects.md`, `WorkspaceFolders.ts`, `TaskFolders.ts`, `LayoutCommandApprovals.ts`.

**Where it lives.** `ochre-engine`: `workspace_folders.rs` (discovery, `t3.json` `ignoreRepositories`, `.code-workspace`, `.gitmodules`, 128 added folders), `task_folders.rs` (plan, create, remove, restore, add repository, rename, links, layout commands, approvals as sha256 in `<home>/layout-approvals.json`), `multi_repo.rs` (facade: `project_folders`, `track_folders`, `layout_commands`, `approve_layout_commands`, `thread_folders`, `thread_repositories`, `restore_task_folder`), `project_file.rs` (`worktreeLayout`, `ignoreRepositories`). The thread's record is `WorktreeRef.task_folder` (no separate task-folder table); `path` is where the project folder sits inside it. Turns carry `folder_checkpoints` (one before/after pair per other repository); `RecordFolderCheckpoint`, `SetTaskFolder` are the new commands. `diff_in`, `diff_all`, `review_diff_in`, `review_commits_in`, `rollback_report` are the per-repository reads. Claude Code gets `--add-dir` for folders outside its cwd. UI: `repositories_ui.rs` (repositories control, details sections, settings sections, Add folder and approval dialogs); the diff panel has a repository picker; the one git panel follows the open section (`repos.target`). CLI `ochre project create|add --track`, `project update --track/--untrack`, `thread launch --repository`; MCP `project_create/update/read`, `thread_launch repositories`, `thread_diff repository`, `worktree_status`, `thread_rollback` (`unrestored_repositories`). Layout commands use `T3_*` and `OCHRE_*` variables; agents get no approve tool or CLI.

**A project folder that is no repository itself.** `Ochre::git_folder` answers where Git works for a thread or project: the folder itself when it is in a repository, else the only repository inside it, else the folder itself. Every read and write that needs "the repository" asks it (status, branches, commits, push, pull, pull requests, issues, publish, review, auto-pull, cleanup, settling, worktree handoff), so a plain folder with one repository behaves as that repository. The agent still starts in the project folder. With several, `ref_scope` lists the first and says which, a change must name one (`RefsParams.repository`, MCP `repository`, CLI `--repository`; publishing takes `folder`), and the pick switches in place without moving the thread. The branch controls name the repository ("api · main") and open a list of them; in the details card they follow the open section. T3 has no branch controls there at all: this goes further than T3 on purpose.

**Discovery.** A plain project folder is searched five levels deep and at most 2,000 folders, nearest first; a project folder that is a repository keeps T3's two levels. Not entered: `node_modules`, dot folders, links and junctions, found repositories, and build or package folders (`HEAVY_FOLDERS`) past their first level. Status polls and branch reads use `recent_project_folders`, whose answer stands for three seconds or twenty times what the search took; opening the project's folders, or naming a repository it does not know, searches again. Nothing searches on the window's thread.

**Limits of nested repositories**
- A submodule belongs to its repository and is not listed as one of its own (as T3).
- With several repositories, the Pull requests and Issues pages, the sidebar's pull request badge and auto-pull do not cover them; pull requests are reached from each repository's section in the details card and from the agent tools by `repository`.
- With several, the base of a new worktree is the text field in the repositories control (as T3), not the branch picker.
- Checking a pull request out in a worktree gives the thread that repository's own worktree as its folder, not a copy of the plain folder around it.
- A plain folder below a repository counts as part of that repository.
- "Initialize Git" makes the project folder itself a repository, also when there are repositories inside.
- There is no branch rename UI (nor in T3's client); only the automatic naming of new worktree branches.

**Not ported, and why**
- Submodules: new worktrees (thread, task-folder checkout, restore) run `git submodule update --init --recursive` (`ochre_git::init_submodules`, failures only logged); `worktreeSubmodules` is read from `t3.json` only (top-level, none), T3's settings and project-override fields for it are not ported, and there is no "Init submodules" setup stage (no setup-stage UI).
- T3's task-folder database row, workspace lease and "record before checkout" crash recovery: the record is on the thread, and a failed create rolls back in place; a crash mid-create can leave a folder under the worktrees directory that cleanup's orphan report lists.
- Mobile Git sheet and the web-only picker limits: no mobile.
- Per-repository base branch: T3 has the same single text field, so nothing is missing; repositories the project tracks outside the project's anchor on another drive are refused as in T3.
- Cleanup of a task folder applies the time rules (deleted, inactive, settled) and keeps any checkout with local changes; the "unchanged" and "merged" git rules are not applied to it, as in T3 (which says they compare one branch with one default branch).
- The last repository choice and base branch of each project are kept in `<home>/repository-choices.json`, as T3 persists them; thread pins stay in memory for the run, as T3 keeps them for the session only.
- Windows without symlink rights: plain-folder files fall back to junctions for folders and hard links (or copies) for files, recorded in `.ochre-linked.json` so removal tells them from files the thread wrote; an editor that saves by rename breaks a hard link.
- `worktree_handoff` (agent tool, `worktree_handoff.rs`): the worktree is made at once and the move waits for the turn to end; T3 moves during the turn. The result's `continuation.delivery` is always `queued`.
- Worktree setup card (gaps/b): while a new thread launches with a worktree, the draft shows T3's "Setting up worktree…" card with the Fetch base branch and Check out files stages and the repository a task folder is on ("api (2 of 3)"), read from `Ochre::worktree_setup` (`worktree_setup.rs`). Not ported: the Init submodules, Run setup script and Start agent stages, per-stage elapsed times, a spinner (nothing repaints continuously), Cancel and "work locally" buttons, and the card for a launch made by MCP or the CLI (the UI shows it only for its own launch).

## Codex (branch `feat/codex`, stacked on `feat/multi-repo`, 2026-12-10)

Built without a Codex account, against `ochre-fake-codex` (a scripted `codex app-server` that speaks T3's frames; its header lists
the prompts). Ported from `CodexAdapterV2.ts`, `CodexProvider.ts`, `CodexThreadRevert.ts`, `CodexMcpElicitation.ts`,
`codexUsageLimits.ts`. ADR-016 is amended. Nothing here has run against real Codex output: TESTING-LATER lists what to try.

**Built.** `provider/codex.rs` (translator + session loop, one `codex app-server -c thread_unload_delay_secs=0` per thread),
`provider/codex_wire.rs` (policies, thread config, elicitation answers, rate-limit windows, model catalog and sign-in probes),
`mcp_app/codex.rs`. Initialize with experimental API and the MCP app extension; `thread/start|resume|fork`; a failed resume
fails the turn and the next message starts a fresh session with the conversation so far. Rollback = resume, `thread/turns/list`
(desc, paged) to the kept turn, `thread/revert` before the oldest newer one; the turn cursor is the native turn id, fork is
`thread/fork` with `lastTurnId`. Turns carry T3's mode defaults (Supervised/Plan: `untrusted` + read-only, Accept edits:
`on-request` + workspace-write with `--add-dir` roots, Full access: granular + danger-full-access), plan mode as
`collaborationMode`, `reasoningEffort` and `serviceTier` options (models from `model/list`), app notes and Ochre's tool text as
`additionalContext`, images as data URLs. Approvals: command, file change, permissions and the old `execCommandApproval` /
`applyPatchApproval` become Bash / Edit / Permissions approval cards (Full access answers commands and elicitations itself, as T3);
`item/tool/requestUserInput` becomes a question card answered by question text; an MCP elicitation is an approval (form answered
with its "once" choice or defaults, a link is cancelled). Items: messages (streamed), reasoning, plan (proposed plan card),
`update_plan` row, commands (Bash), file changes (Edit), MCP calls (`server.tool`), dynamic tools, web search, view image,
compaction (before/after). Steer (`turn/steer`, queued until the turn is named), interrupt (refuses waiting requests, pauses an
active goal), `/compact` (`thread/compact/start`), `/goal` through `thread/goal/*` with T3's 4,000-character error, pause and
resume (Codex can), and the five second hold for a goal's next turn. Token usage fills the context meter; `account/rateLimits`
(read at open and updated live) replace the Codex windows on the Usage page; a usage-limit failure records the reset (windows, else
the "try again at" text) and the Codex label. MCP apps use `mcpServerStatus/list`, `mcpServer/resource/read`, `mcpServer/tool/call`
through a pass-through control request. Models and the sign-in check each start a short app-server (`account/read`; message names
`CODEX_HOME`). Settings: the ordinary provider rows plus a `CODEX_HOME` hint; Welcome installs with T3's native installers and
signs in with `codex login`; `ochre-fake-codex` via `OCHRE_CODEX_BIN`. Prompt suggestions: the adapter asks `thread/sample` when
`SessionConfig.prompt_suggestions` is on and emits `SessionOutput::PromptSuggestion`; this branch passes `false` and drops it,
because the Labs switch and store live on main (`feat` small batch 2): after merging, pass `settings().prompt_suggestions` where
`ochre.rs` builds the config and keep the ingest arm from main.

**Not ported, and why**
- T3's managed ChatGPT OAuth, account picker and "Manage usage" buttons: optional, large, and Ochre uses the CLI's own login.
- Image generation (`imageGeneration` items and the flag): not trivial; the item is ignored.
- Cyber access programs (Daybreak) and `model_reasoning_summary` pass-through: niche.
- One app-server per thread instead of T3's shared one: simpler isolation; costs a process per open thread. Shadow homes and
  multiple instances: use the instance's `CODEX_HOME` env only.
- (Approvals take T3's "Always allow this session": `RequestDecision::AllowSession`, offered by `RequestKind::ToolApproval.session_grant`.
  Codex answers `acceptForSession` / `approved_for_session` / permission scope `session` / an elicitation's
  `_meta.persist: "session"` (offered only when the elicitation names the session); the Claude `can_use_tool` reply carries
  `updatedPermissions` (the CLI's `permission_suggestions` scoped to `session`, else an allow rule for the tool); ACP picks
  `allow_always` (offered only when the agent lists one, which also covers OpenCode, Kiro's workspace-saving one being
  excluded as T3 does by not offering what it cannot answer); Pi remembers the confirmation's title+message for the session.
  T3's separate "Always allow" (`acceptAlways`, persistent) and the approval card's "Cancel" are not ported: no provider
  Ochre has gives a persistent grant the user cannot already scope, and a cancel is the turn's Stop. T3 binds no keyboard
  shortcut to these choices, so there is none here. `request_respond` takes `allow_session`; `ochre request allow --session`.)
- Async questions (`agentMessage` with `delivery: async`), MCP OAuth sign-in notices, `/feedback`, background terminals, wake
  turns Codex starts on its own (their items are dropped when no Ochre turn is open), subagent threads (`collabAgentToolCall` shows
  as a plain `agent.<tool>` row), the `ochre-direct` second registration of wait/delegate tools, `$skill` mention rewriting and
  re-sending additional context after a compaction.
- (Done since, see "Gaps batch F".) Triage (`ochre triage`) has no Codex agent; `codex exec` text generation (titles, commit messages) is not wired: those use the
  writer model setting as before.
- (Done since, see "Gaps batch F".) Live command output deltas are not shown (the row gets the whole output when the command ends).

## Codex gaps (branch `feat/codex-gaps`, on `integrate/dec-22`, 2026-12-22)
Closes what the R4 section lists as still open for Codex. Tests drive `ochre-fake-codex` end to end (`ochre-engine/tests/codex.rs`); nothing has run against a real Codex.

**Subagents.**
- Codex's second multi-agent protocol (`subAgentActivity` items, what Codex 0.145 and later sends) was ignored before: such a subagent now has its row and its thread, like a `collabAgentToolCall`'s. A subagent's own subagents hang under it (`SubagentEvent::Started.parent`). What Codex reports of a thread before the item that names it is kept until then, and its requests are refused if nothing does by the end of the turn.
- A subagent's approvals and questions show on the thread that owns the session while a turn runs there (T3's `rootCodexTurn`); an approval's input carries `subagent`, its path. With no turn running there the card is on the subagent's own thread, which `family_approvals` shows on the parent. Cards still open when the parent's turn ends move there. T3 leaves a question on the subagent's thread always.
- A subagent goes on after its turn (`close_provider_subagents` skips Codex unless the turn was stopped). Its result then wakes the thread with T3's text (`Subagent completed: ...`), because Codex itself does not. Stop on the thread, busy or idle, and Stop on the subagent's thread both reach Codex (`SessionInput::InterruptSubagent`); one that starts after the Stop is stopped as it starts. It is the same walk that stops delegated tasks (`thread_run::stop_with_tasks`, see "Token use"), so it reaches what a delegated task's Codex left running too, but not a side chat's.
- `ProviderSubagent.native_id` keeps Codex's thread id, so a later session records a subagent's next turn on the same thread. A restart fails the turn it was on: it lived in the Codex process.
- The permission mode is the session's, so it covers the subagents. A mode change ends the session, and with it a subagent still working under the old mode. T3 lets that one finish under the old mode.

**Questions Codex does not wait on** (`agentMessage` with `delivery: "async"` and `questions`). They are requests whose `native_id` starts with `async:` (`Request::by_message`): the turn goes on, `activity` stays running or idle, and the card stays after the turn and a restart. The answer is a message, "question, newline, answer", into the running turn or as the next one, in one commit with the closed card; Dismiss sends nothing. A delegated task's close with its turn. A subagent's show on the parent, which also gets the answer, because a Codex subagent takes no messages.

**MCP sign-ins.** An `mcpServer/startupStatus/updated` that failed for want of a sign-in is an `ItemKind::McpSignIn` row with a Sign in button (`thread_mcp_sign_in`: `mcpServer/oauth/login`, the page opens in the browser, `mcpServer/oauthLogin/completed` updates the row). Codex listens for the browser's answer on the host's computer. T3's dialog to paste the address back, for a browser on another computer, is not ported; nor is "Turn off" on the row, or a sign-in with no running session.

**Importing Codex sessions** (`agent_sessions_codex.rs`, inside the Claude scan and import). Rollouts under `<CODEX_HOME>/sessions`, plain or `.zst` (`ruzstd`), when Codex is turned on; the home is the provider's `CODEX_HOME`, else Ochre's, else `~/.codex`. T3's rules: a subagent's rollout is no session; archived rollouts are read only for the part a rewound one inherits (`history_base`), never offered; the user's name for a session (`session_index.jsonl`) is its title, else the first request without Codex's preamble; a prompt recorded both as typed and as a response item is one message; a rewound session counts once; a chat in Codex's own folder counts for its project (`state_5.sqlite`, read-only). The imported thread keeps the Codex thread id, so the next message resumes it. Different from T3, for Claude as well: a conversation an Ochre thread runs is not offered again. Pi's sessions are still not read. Not ported: T3's `cat` child for reads that macOS privacy prompts block.

**Commands that outlive their turn.** A command still running when its turn completes keeps its row, saying `ItemKind::RUNS_IN_BACKGROUND`, with live output; its end fills the row in and wakes the thread with T3's text. After such a turn Codex is asked which commands are alive (`thread/backgroundTerminals/list`), since it can end a turn without reporting one whose shell exited. Stop, on an idle thread too, ends them (`/terminate`, `SessionInput::StopBackground`). They die with the Codex process; a restart of Ochre says so on the row. An idle thread shows what its agent left running above the composer, with Stop (`background_work_ui.rs`). Different from T3: a subagent's own background commands get no late output or result (its turn is over in Ochre), only the Stop; auto-settle does not know of background commands.

**Background compaction** (Labs, off by default): `features.async_compaction` in the thread's config, from Codex 0.163 with the 85% threshold unless the user set a limit of their own. It reaches Codex when the session next starts; T3 re-resumes an open thread with it. Codex only (T3 has it for Claude, Pi and OpenCode as well).

**Fast-tier prices.** Older Codex logs name no service tier. For those requests Usage takes the tier Ochre asked for (`Turn.selection`, matched by the native turn id and the model). The scan cache is version 4: Codex logs are read once more. Not ported from T3's usage reader: `sample` requests recorded by the app.

**UI.** The goal banner shows tokens, limit and time. Labs has Background compaction. An approval card names the subagent that asks. A notice of Ochre's written into a running turn is an `ItemKind::NoticeMessage`, shown like the news that starts a turn; if the agent never read it, it goes on as a message with its notification, as before. An Ochre older than this branch cannot read a database with the new item kinds.

**Not built, needs a ChatGPT account:** reset credits, pooled accounts, T3's managed sign-in. **Not built otherwise:** `/feedback`, T3's "Always allow in this project" for its own MCP tools, retrying a turn after `serverOverloaded`.

**Protocol shapes taken from T3's types and code, not from a recording:** `delivery: "async"` questions, `mcpServer/oauth/login` and `oauthLogin/completed`, `backgroundTerminals/list|terminate` and a command's completion after its turn, `features.async_compaction`, `serverRequest/resolved` for a withdrawn request, `item/tool/requestUserInput` from a subagent. Recorded in T3's fixtures: `subAgentActivity`, nested ones, and a subagent's command approval.

## Pi and SnapShots (branch `feat/pi-snapshots`, stacked on `feat/codex`, 2026-12-10)

### Pi

Built without a Pi install or account, against `ochre-fake-pi` (a scripted `pi --mode rpc`; its header lists the prompts, and it keeps real
session files and plays the permission hook). Ported from `packages/provider-pi` (`adapter.ts`, `rpc.ts`, `mcpInjection.ts`,
`mcpExtensionSource.ts`, `modelCapabilities.ts`, `status.ts`, `usage.ts`) and `docs/user/providers-pi.md`. Nothing has run against real
Pi output: TESTING-LATER lists what to try.

**Built.** `provider/pi.rs` (translator + session loop, one `pi --mode rpc` per thread, stdin kept open, the process tree killed with
`taskkill /T` on Windows), `provider/pi_wire.rs` (launch-argument rules, session arguments and environment, model and option catalog,
version and Node.js checks, native session branching, one-shot probes, the extension writer), `resources/pi-ochre-extension.ts`.
Each turn sets the model (`set_model`, slugs split through Pi's reported provider/id pairs), the thinking level and the service tier
(the extension's `/ochre-service-tier` command) before `prompt` (`streamingBehavior: "steer"`); text and thinking stream, tools become
Bash / Edit / Write / Read / Grep / Glob / LS rows, `/compact` is `compact`, steer is a second `prompt`, interrupt cancels open
dialogs then `abort` (an eight second watchdog ends the turn as interrupted). A turn ends on `agent_settled` once `get_state` says
Pi is idle (the session file it reports is adopted, as extensions may move it) and its cursor is `get_entries`'s `leafId`.
Permission modes ride on the extension: `OCHRE_PI_RUNTIME_MODE` (Supervised and Plan: asks for everything but Pi's read tools;
Accept edits: also lets edit/write through; Full access: nothing asks; Auto is not offered). A `confirm` titled `Allow <tool>?` is a
tool approval card, any other `confirm` a Yes/No question, `select`/`input`/`editor` are question cards, `notify` a notice. The
extension also bridges Ochre's own MCP server (`OCHRE_MCP_URL` and the thread's bearer token) as `mcp__ochre__*` tools, adds Ochre's
agent instructions to the system prompt, expands `$skill` chips, relabels image types, caps OpenRouter's output tokens and applies the
service tier. If the extension cannot be written, any mode other than Full access refuses to start.
Resume uses `--session <file>`; rollback and fork write a branched copy of the session file (root-to-leaf path of the kept turn's
`leafId`, new header with `parentSession`) and resume that; a missing file fails the turn with "is gone" and resets the session.
Launch arguments are T3's rules (`--provider` needs `--model`, mode and session flags rejected). Status: not installed message with
the npm command, version below 0.84.3, Node.js below 22.19, "Pi has no usable models" as the sign-in state. Models and thinking
levels come from `get_available_models` (xhigh and max only with the model's `thinkingLevelMap`), service tiers as "Service Tier",
"Pi default" first, models with their provider as sub-provider. Welcome installs with `npm install -g --ignore-scripts
@earendil-works/pi-coding-agent` and signs in by typing `pi` (then `/login`). Usage reads Pi's session files (Usage page, Pi in
T3's colour). `OCHRE_PI_BIN` overrides the binary. The CLI and MCP provider choices include `pi`.

**Not ported, and why.** The rpiv `ask_user_question` custom-answer routing and the pi-subagents live display / async-run tracking
(extension-specific, far more code than value); a Pi-native wake (agent work started outside a turn: T3 adopts it as a turn, Ochre's
process only works when asked); dialog timeouts (an extension's own timeout answers itself); the alias/deferred tool exposure of
Pi 0.99's `registerMcpServer` (tools are registered directly); user MCP servers (T3 bridges only its own server too); per-session
`--session-dir` usage scanning (only Pi's own folder is read); the editor dialog's prefill (the card starts empty); the Context window toggle (Ochre always shows its meter); Pi
as a text-generation writer for titles and commit text; several Pi instances (one Pi).

### SnapShots

Windows only. Ported from `apps/desktop/src/snapShot` (shortcut worker, `ActiveWindow.ts`, `WindowsCaptureFeedback`),
`SnapShotSettings.tsx`, `SnapShotSetupDialog.tsx`, `SnapShotAttachmentDetails.tsx`, `chatAttachment.ts` and `attachmentPrompt.ts`.
ADR-021 is amended: `unsafe` is allowed in the new crate `ochre-os` (chosen over more code in `ochre-webview`, which is about
WebView2, so each unsafe crate keeps one job).

**Built.** `ochre-os`: a low-level keyboard hook (`WH_KEYBOARD_LL`, observe only, injected keys ignored) feeding a pure press detector
(`chord`, T3's rules: both keys down, once per press, not after typing), foreground window and owner (`QueryFullProcessImageName`),
`PrintWindow` capture (full content), a bounded UI Automation walk (nodes, depth, time; password values skipped) as T3's
accessibility node (roles snake_case, bounds in image pixels, state), and the white fading flash. `engine/snapshot.rs`: settings
(`snap_shot`: off by default, include app text on, shortcut modifier pair Shift/Meta/Control/Alt, sound Whoosh/Click/off, flash),
T3's `SnapShotSource`, size limits (10,000 nodes, 32,000 characters, cut breadth first and marked truncated), PNG named
`window-<time>.png`, app name without `.exe`, and the sidecar `<file>.snapshot.json` beside the image attachment.
`attachments::expand` appends T3's "Untrusted captured-window data" block (compacted tree, bounds note, budget and truncation notice)
after the attachment lines, so every provider gets T3's wire text. UI: Settings → SnapShots (enable, Manage capture, Include app
text, Capture shortcut, Capture sound with T3's mp3s, Capture flash), the two-step setup dialog on first enable (T3 skips its wizard
on Windows; Ochre shows it once, closing it early turns capture back off), the pair captures the window in use off the UI thread (not
Ochre's own), attaches it to the active draft and brings Ochre forward, a wide tile with app name, title and the accessibility-data
button in the composer and in sent messages, and the dialog with the JSON or text and "Copy snapshot" (image and text).

**Not ported, and why.** macOS and Linux backends (the task is Windows). Key chords as the shortcut (T3's recorder; Ochre offers the
four modifier pairs; chords would need `RegisterHotKey` and a recorder widget). The arrival animation and its setting (a flying
thumbnail is a continuous animation Ochre avoids; the row is left out rather than shown dead). (The app's icon in the strip is in now: batch E.) Windows Graphics Capture (PrintWindow is enough for
windows drawn through DWM; GPU-only surfaces may come out black, see TESTING-LATER). The Linux picker's "Take snapshot" palette entry.

## Codex and Pi after the stack landed on main (2026-12-10)

- Codex prompt suggestions use the Labs setting (`SessionConfig.prompt_suggestions`, set in `ochre.rs` for Claude Code and Codex alike, never for delegated threads or side chats); both adapters emit the one `SessionOutput::PromptSuggestion`. T3 has no suggestion for Pi (only `ClaudeAdapterV2` and `CodexAdapterV2`), so Pi has none.
- Provider update checks cover Codex as T3's `CodexDriver.ts` does: a standalone install (`.../packages/standalone/`) reads OpenAI's release channel (`tag_name` `rust-vX.Y.Z`) and runs `codex update` with `CODEX_HOME`; an npm install asks the registry for `@openai/codex`. `OCHRE_CODEX_LATEST_URL` in the provider environment overrides the source for tests. T3 has no check for Pi, so none is made. Not ported: T3's other package managers.
- Question attachments, the background health timer and the Providers "Update available" row work for Codex and Pi without changes (the answer files are appended to the answer text before any adapter sees it; the health timer walks `ProviderKind::SUPPORTED`).
- Review guides can be written by Codex too (gaps batch F, below).

## Issue trackers (2026-12-10)

Ported from T3 `apps/server/src/issue`, `packages/issue-tracker-{linear,jira}`, `GitHubIssueTracker.ts`, the issues toolkit, `components/issue/*` and `IssueTrackerSettings.tsx`.

**Engine, `ochre-engine/src/issues/`.** `mod.rs` the neutral types and the blocking `Tracker` trait (capabilities, viewer, list, issue, comments, create, comment, update, set_state, candidates); `github.rs` (`gh api graphql` for search, detail with label/assignee/closing-PR paging, issue statuses on github.com with T3's fallback when refused, `gh api` REST for create/comment/PATCH, T3's "did not apply the labels" check); `linear.rs` (GraphQL, raw key in `authorization`, base URL `OCHRE_LINEAR_API_URL` or `linear::set_api_url`); `jira.rs` (REST v3, basic auth, `site_origin` allows http only on loopback for tests, JQL, transitions as states, Service Management internal notes) with `adf.rs` (ADF to and from Markdown through pulldown-cmark); `store.rs` (`<home>/issue-trackers.json` for added accounts and project bindings, credentials in the secret store under T3's secret names); `connections.rs` (probe before storing, accounts, "already connected as another account", bindings, disconnect unbinds); `service.rs` (`Ctx`: bound scopes per project, list across scopes with cursors per scope, viewers, `require_project`/read-only rule, `resolve_url`, `link_target` for the UI); `prefs.rs` (page controls, saved views). Facade `issues_ops.rs`: async wrappers, thread links (`Command::SetThreadIssues`, `Thread.issues`, `IssueLink`), `linked_issue_threads`, connection settings. Settings gain `issues: {list, views}`.

**Tools and CLI.** `ochre-mcp/src/issue_tools.rs`: the eight T3 tools (snake_case arguments and results, T3's descriptions and limits). A thread agent defaults to its project (`PROJECT_DEFAULTS`) and its own thread; writes need a live run; an outside client names `project_id` (and `thread_id` to link). `ochre issue list|read|create|comment|state|link|unlink|linked`. The agent instructions carry T3's "call link_issue" line.

**UI.** `issue_page.rs` (page, filters, saved views, rows), `issue_detail.rs` (detail, composer, thread links, linked rows, sidebar badge), `issue_settings.rs` (Settings, Source control, Issue trackers). Sidebar and palette entries "Issues"; links to issues open in Ochre (a tab of the thread's right panel, or the page) unless Ctrl-clicked; the row layout has T3's "Linked issues" item (default bottom line before the provider) and the details card lists linked issues under the branch block.

**Tests.** `ochre-engine/tests/issues.rs` (fake gh extended with issues; mock HTTP servers for Linear and Jira, never the real services), `ochre-mcp/tests/issue_tools.rs`. Headless checks: `scratchpad` snapshots of the list, detail, settings accounts and a linked issue on a thread.

**Not ported, with reasons.** Reactions on issues and comments (a visible T3 feature; Ochre's PR reactions use REST ids while tracker comment ids differ, deferred). Issue templates (`listTemplates`; no composer in Ochre, agents write their own body). The 30-second shared detail cache (reads are not shared across clients; Ochre has one client, the linked-issue poll is limited to once a minute per issue). Several issue tabs beside the list (one detail at a time on the page; a thread's panel does have tabs). Assignee people search for Jira (the picker shows the first pages). Forgejo and Azure DevOps trackers (not yet; GitLab's is built, see "Other source-control hosts"). The Jira table writer (tables become text lines). T3 Connect and environment parts of the contracts.

## Voice input (branch `feat/voice`, stacked on `feat/pi-snapshots`, 2026-12-10)

Ported from T3's `apps/server/src/speech`, `apps/web/src/speech`, `packages/client-runtime/src/voice-input`, `VoiceSettingsPanel`, `VoiceInputSetup`, `CloudVoiceConfiguration`.

**Built.** New crate `ochre-voice` (no unsafe): WAV (16 kHz mono s16, T3's rounding), T3's FIR resampler and meter, `cpal` capture on its own thread with unplugged-device errors, an energy-gate silence filter (T3's Silero hysteresis: 60 ms onset, 450 ms prefill and tail), filler removal, the dictionary (fuzzy matcher, soundex, aliases, 100 entries, project over personal), cloud STT (OpenAI, xAI, OpenRouter: T3's bodies, no redirects, 2 min, 10 min catalog cache, T3's error reasons and messages), the Whisper `ggml` model store (pinned revision and sha256, `.part` verified before rename, resume by range within a download, cancel, Hugging Face cache reuse, "Use existing" as a pointer file), `whisper-rs` on a worker thread (idle unload, translate, language, prompt from the dictionary, live preview by re-reading the recording every 2 s), the dictation session and its state machine, T3's `resolveTranscriptCommit`, the 300 ms hold rule. `ochre-os` reads key state for Hold mode. Engine: `voice` settings, per-project dictionary override, keys in the secret store (`cloud-speech-<provider>`), `Ochre::clean_transcript` (cleanup through the text generation model or its own). UI: mic button and capsule (24 bars) in the composer, citation comment and diff/file comment drafts; Esc discards, Send while recording finishes then sends; Settings > Voice (Input, Test microphone with playback, Transcription, Models, Test model, Advanced, Dictionary, Cleanup); setup dialog; cloud key dialog; error capsule with T3's labels. `OCHRE_VOICE_FAKE=1` swaps in a scripted microphone and sentence for headless checks.

**Why Whisper, not T3's GGUF catalog.** T3 runs `transcribe-cpp` (Handy's GGUF models). It is not a Rust-buildable dependency and its licence for redistribution is unclear; `whisper-rs` builds here with cmake and libclang. So the catalog is ten pinned `ggerganov/whisper.cpp` files (tiny to large-v3, compact variants), the default is small (compact).

**Not ported, and why.** Silero VAD (an energy gate instead, no second download). Handy's benchmark grades and the Faster / More accurate badges (no data for Whisper; sort has Smallest / Most accurate / Fastest by size and family). GPU: the `gpu` cargo feature enables whisper's Vulkan backend but needs the Vulkan SDK to build, so this build runs on the CPU and Hardware's Auto equals CPU. Apple Speech and connected environments (one machine). A global recording indicator when the draft is off screen (a recording is cancelled when its draft changes; T3 keeps persistent drafts going). PR comment/review forms and issue comments (Ochre has neither page), the preview Annotate overlay (its field lives in the page; no bridge built). The mic test's playback has T3's position slider (the audio jumps when the drag ends). Language names are English only. Cloud error messages are English as T3's server sends them. Native streaming per model (the preview is a re-read, the final text is always a full pass). `ochre-engine` `task_folders` tests fail in this sandbox (cmd.exe cannot find git/ping); unrelated to voice.

## Workflows (branch `feat/workflows`, stacked on `feat/voice`, 2026-12-10)

Ported from T3's `apps/server/src/workflows`, `skills/t3-workflows`, `docs/user/workflows.md`, `apps/server/src/cli/workflow.ts`, `apps/server/src/mcp/toolkits/workflow`, `apps/web/src/components/workflows`, migrations 110 and 113-119.

**Built.** New crate `ochre-workflows` (no unsafe, no dependency on the app): `ts` strips types with oxc; `js` boots a QuickJS per drive with the real Effect 4.1.6 bundle (`js/effect.js`, MIT, `effect.LICENSE`, rebuild notes in `effect.NOTICE`), polyfills (`TextEncoder`, timers the host drives) and `js/t3.js`, the `T3` API (strict option checks with T3's messages); `db` is the SQLite journal (runs, steps, store, signals, trigger cursors, hook secrets, pool holds); `engine` is the engine (replay driver, run states, `resumeAfter` 5/20/80 minutes, held runs for agents that gave up, questions and answers with `requireReason`, withdraw, signals by run or channel with a 7 day buffer and `signalAll`, `invoke` child runs and cancel cascade, pools by T3's admission rule, whole-workflow `concurrency`, `onEnd` with 3 tries (5 after a cancel at 5 min / 20 min / 80 min / 5 h), skipped-run pruning, versions and retired runs, last-good reload with duplicate and unfinished-version checks, `every` / `daily` (10 minute grace) / webhook (delivery-header dedupe, `key`, 1 MiB, 60 per minute) / issue and pull request polling every minute after a baseline). The engine is driven by `tick`, from the app every 2 s. `ochre-engine` `workflows.rs` is the `Platform`: agent steps launch a thread (`Thread.workflow` link, hidden from the sidebar and `thread_list`) and read its last reply, GitHub through `gh`, settings `workflows_enabled` (off) and `workflow_skipped_runs_kept` (500), the folder `OCHRE_WORKFLOWS` / `T3CODE_WORKFLOWS` / `<home>/workflows`, hooks at `/api/hooks/<workflow>.<hook>/<secret>` beside scheduled tasks'. `ochre workflow start|list|show|resume|cancel|questions|signal|withdraw|hooks|store`, the `workflow` MCP tool (outside clients; hidden from threads), `skills/ochre-workflows/SKILL.md`. UI: Workflows page (palette "Open workflows", Needs you / Running / All, run list, feed with steps, question cards, Resume, Cancel run, Open as a full thread), Definitions editor with validation, Settings > Labs rows, a header chip on a workflow agent's thread.

**Differences from T3, and why.**
- Scripts cannot import Node built-ins (`node:fs`, `node:crypto`): QuickJS has none (far more work than value). Relative `.ts` helpers in the workflows folder work.
- A signal's value is checked against the wait's Schema when the run reads it, not when it is sent (the schema lives in the script, not in the database). A misfit pauses the run at that wait.
- `store.transaction` undoes its own writes when the effect fails and, while it runs, other runs' store calls wait for it (a lock held by the run, 30 s at most), which is the isolation T3 gets from a SQL transaction; a signal without an `id` takes T3's default from the step, where it goes and how many it sent there before, so a retried step does not send twice (both run-addressed and channel signals).
- `agent`'s `environment` (linked environments) is refused: Ochre has one machine.
- Agents hand back `returns` data through main's `submit_output` (T3's `t3_submit_output`): the step's turn is sent with `send_for_output`, so it carries the schema and the instructions, and `Platform::agent_status` reads the accepted value off the turn. A correction after a turn that ended with none accepted carries the same schema.
- Issue calls go through the tracker layer (`issues.list/read/comment/setState/create`). Pull request calls and triggers (`pullRequests.list/read/comment/act/standing`) work on GitHub, GitHub Enterprise and GitLab: GitHub keeps its REST calls, other hosts go through the `Forge` trait and refuse an action the host's capabilities lack (`approve-workflows` on GitLab); a merge request reads in GitHub's REST shape (`html_url`, `head.sha`, `merged_at`).
- `t3_workflow_stop` is not ported: it stops Claude Code's own Workflow tool in a thread (another feature), not these scripts. `WorkflowOpeningBlock` is that feature too; the thread header chip here links an agent thread back to its run instead.
- The page has no environment picker, no thread side pane (a step opens its thread in the chat), no per-environment filters, and does not show T3's "Beside the run" panes or the references list; the editor now colours TypeScript as the file viewer does (batch E), and saving blocks the window for the length of one script load.
- The page refreshes on engine changes; the "Needs you" filter lists runs with an open question or paused, not individual questions.
- Hooks are blocked by the managed policy's `webhookTasks` limit (403 `blocked_by_policy`, as T3).
- A `resumeAfter` shorter than 15 s rests 15 s (T3's sweep interval).
- Test environment: in this sandbox `cargo test` hands tests a `PATH` over 8,191 characters, and `cmd.exe` then loses its `PATH`, so the four `task_folders` layout tests and one `multi_repo` test fail with "git/ping is not recognized" (unrelated to workflows; everything else passes).

## Dictation in the pull request and issue composers (2026-12-10)

The microphone and recording pill sit in the pull request comment box, the review summary box and the issue comment box (T3's `PullRequestCommentForm`, `PullRequestReviewForm`, `IssueCommentComposer`), as `voice_ui::Target::{PrComment, PrReview, IssueComment}`; `composer.dictation` follows the focused box. The PR diff's line comment draft (T3's `PullRequestReviewAnnotation`) has the same mic (`Target::PrLine`); `dev/ui-scripts/pr-line-voice.json` drives it against the fake gh (`OCHRE_VOICE_FAKE=1`, voice destination Local, a PR #1 in `o/r`; x/y taps are tuned to `--size 1400x900`). The row wraps as T3's `flex flex-wrap` does (hint first, then the capsule and buttons), so a narrow draft or review box no longer overlaps the capsule with the hint.

## Remote control (Phase 7, branch `feat/remote`, stacked on `feat/workflows`, 2026-12-10)

Done: the wasm spike (ADR-031), 7.1's first cut, 7.2, 7.5 and 7.3's foundations (S1-S7 below). 7.3 S8-S11, S13 and S14 (diagnostics, themes and keybindings, the Settings closure, settings/policy/host info/secrets, usage, scheduled tasks and workflows), and S12 in part (model lists, provider status and updates, sign-in). S15 (workspace roots, files, assets), S16, S17, S18 (pull request page), S19 (issues). Not started: S20 onwards, 7.4.

### Design
- **Crates.** `ochre-wire` is serde only (builds for wasm32; the spike crate depends on it) and holds the
  envelopes, the scope table, the DTOs and a `Replica`. `ochre-host` is axum: `router(ochre, token)` returns the routes, and
  `ochre-mcp::serve_on_with` merges them into the owner's one listener, so `owner::become_owner` serves MCP,
  hooks and `/rpc` on the same loopback port, over the one `Ochre`. Dependencies run wire <- engine <- host <- ochre
  (the engine re-exports `ThreadSummary`, `ThreadView`, `workspace::{Entry, EntryKind, ReadFile}` and
  `ochre_git::{FileDiff, FileStatus}` from wire, so no caller changed).
- **Connecting.** `POST /api/ws-ticket` with `Authorization: Bearer <endpoint.json token>` returns
  `{ticket, expires_in: 30}`; `GET /rpc?ticket=...` upgrades. A ticket works once (T3's 30 s ticket; the
  credential never goes in a WebSocket URL). Today the bearer is the owner's MCP token and a ticket carries
  every scope; 7.2 swaps in paired sessions with their own scopes and the ticket carries those.
- **Wire format.** One JSON text frame per message, `{"type": "...", ...}` tags in kebab-case. Server to client: `hello`
  (protocol, `host_id` = changes per owner start, `home_id` = kept in `<home>/home-id`, features), `snapshot`, `events`,
  `thread-events`, `thread-snapshot`, `synchronized`, `thread-summaries`, `response`, `push`. Client to server:
  `subscribe {since}`, `subscribe-thread {thread_id, since}`, `unsubscribe-thread`, `request {id, method, params}`. Pushes:
  `text-delta`, `terminal` (a screen as runs of equally styled text), `reread {topic}` for the engine's data-less `Update` pings.
- **State sync.** The log's seq (the `events` table's autoincrement id, kept across trimming of the 20,000-event window)
  is the cursor. `Store::events_since(seq, limit)` answers `None` when the next event was trimmed or the cursor is ahead of the
  log; `Ochre::events_since` wraps it as `EventsSince::{Events, Gone}`. `Update::Committed` is only a wake-up: a session
  reads the log after its own cursor, so a slow client costs no memory (its cursor falls behind, and past the window it
  gets a fresh snapshot) and a lagged `broadcast` receiver loses nothing but non-persisted pushes.
  `shell_at_head` and `thread_at_head` read the head and the state under the store lock, so a snapshot is exactly "state at seq N".
- **Partial shell, per-thread subscribe (T3's shape).** A phone should not pull every item of every thread to show a list. `snapshot`
  is `ShellState {projects, threads: Vec<ThreadSummary>}` with no items. The event stream carries project and thread events; a
  turn, item or request event reaches a client only if it subscribed to that thread (`subscribe-thread` -> `thread-snapshot`, or
  `thread-events` from its own `since`), and every thread an event touched gets its fresh `ThreadSummary` in `thread-summaries`
  (activity, pending counts, plan-ready: derived server-side because the client has no turns of threads it did not open).
  A session keeps for each subscribed thread the seq its history is current to and skips that thread's older events. The
  documented cost: a client replica is the engine's `State` for the threads it opened and summaries for the rest.
- **Requests.** `Session::request` looks the method up in `ochre_wire::METHODS` (method -> `Scope`: read, operate, files,
  admin) and refuses `unknown-method` or `forbidden` before the handler runs; handlers run in spawned tasks so a slow one
  blocks no stream. Methods: ping, list_threads, read_thread, pending_requests, thread_diff, dispatch (any core `Command`),
  send, respond_request, terminal_open/read/write/resize, file_list, file_read (confined to the thread's workspace by the
  same `inside` check the UI uses). A test keeps `METHODS` and the dispatcher's list identical.
- **Terminals.** `terminal_open` and `terminal_read` attach the terminal to the socket; `Update::Terminal` marks it dirty and a
  50 ms tick sends one `push terminal` frame, so a busy shell is at most 20 frames a second.
- **Tests.** `ochre-wire`: round trips for every message, tags, the response shape, scope table, replica. `ochre-host`: first sync,
  resume, gap (trimmed log), a connected client falling behind the log, per-thread filtering and resume, pushes, requests and
  scopes, files, terminals, and a real socket (ticket needed, spent once, live events). `ochre-engine` store: `events_since`.
  `ochre serve` was smoke-tested on a throwaway home: ticket 401 without the token, minted with it, MCP unchanged.

### 7.3 `ochre-ui` talks to the engine through a `Client` (done 2026-12-17: S1-S36; ADR-033)
**Summary (2026-12-17).** `ochre-ui` has no `ochre-engine`, `ochre-host` or `ochre-git` dependency outside tests (`cargo tree -p ochre-ui -e normal` shows none; the ratchet test `the_window_does_not_depend_on_the_engine` keeps it so, and `dev/boundary/ratchet.txt` is 0). The window holds a `Client` and a `Platform` (ADR-033): pages read a replica and the client's slices, call the typed method table over a `Link` (in process, or the `/rpc` WebSocket, `OCHRE_UI_LINK=auto|ws|local`), and reach the machine only through `Platform`. `dev/ui-scripts/run-all.sh --check` (165 trees, 6 SKIP that need seeding of their own) and `parity.sh` (both links, one baseline) guard that the window looks the same; `failover.sh` covers the owner dying. The plan (36 steps, S1-S36; `plan-7_3.md` in the coordinator's scratchpad) was one commit per step; the log below is kept as a reference for what each step moved and why.

**Known gaps after 7.3** (none changes what a local window does):
- *Remote-window gaps, because the window reads this machine where the host's files are meant:* `Platform::attachments_dir` reads (the question-answer check that an attachment still exists, the attachment cards' sizes, opening an attachment link, the test hooks) need an `asset_get`-style stat and an open-from-host action; the commit-link check (`pr_page`, `git cat-file` in the workspace root) runs git on the window's machine; `Path::exists/is_file` probes in the link resolvers (`chat_links::resolve`, `links_ui::link_target`) and `diff_sources` (`in_git_repo`) read the window's disk for host paths; the skill descriptions for the slash menu read the window machine's `~/.claude`; the folder browser ("Add project") lists this machine's folders. T3 does the same through its server; Ochre needs a host listing method before a remote window can add a project. The Open in editor list is fixed (it asks the host: `editors_available`).
- `publish_host` reads `GITLAB_HOST` of the window's own environment (S29a).
- The microphone and dictation engine (`voice_ui`, `voice_page`, `voice_dialogs`, `voice_pill`; `ochre-voice`'s capture and Whisper) is native-only and not behind a trait; the Snap Shot capture and the taskbar badge (rune's window handle) are native too.
- Four client methods and the first thread's history still block with a bound (`preview_follow`, `preview_open`, `browser_history`, `new_thread_model`, ADR-033).
- A lag-then-resync client test (S28); the S1 harness skips `diagnostics-host` and `sharing-access` (pids, timings, secrets).
- `repositories-details@open` and `actions@card` can rarely differ in a full run under load: they wait on the host's async git summary and are SAME when the machine is quiet or on a re-run. `prompt-suggestion@hint` was in this list for extra sidebar rows; that was a home seeded twice, see "Reliability" at the end. `attachments@sent` (and `@lightbox`) used to be in this list; the cause was the turn's changed-files row, which comes after the turn's last snapshot and its diff (the sent turn's row was absent or read "Reading changed files…" in a slow run). It is fixed: `run-all.sh` sets `OCHRE_UI_SETTLE_MARKS=1` for `attachments`, the latest turn's empty row then holds a `diff-settled` child, and `await_keys.py` waits on it. 20 of 20 runs under 12 busy loops were SAME.

**`ochre-ui` for wasm32: where 7.4 starts.** `cargo check -p ochre-wire -p ochre-client --target wasm32-unknown-unknown` passes and is a gate. `cargo check -p ochre-ui --target wasm32-unknown-unknown` fails, as expected until 7.4 splits the crate. The dependency layout is ready for it (`ochre-ui`'s plain `tokio` has no `net`, its `rune` has no native file dialog, and `ochre-page`, `ochre-os`, `ochre-voice`, `rodio` and full tokio are native-only, so no `mio` or `cpal` is pulled), and the first wall is 62 errors, all unresolved imports (name resolution stops the later phases, so errors inside the code that does resolve show only after these are gone): 42 `ochre_voice` in `voice_ui`, `voice_page`, `voice_dialogs` and `voice_pill` (the dictation engine; one decision for 7.4: a `Platform` voice backend that a browser can implement with `getUserMedia`, or leave dictation out of the browser build and gate these four modules and their `AppState` fields); 20 `ochre_page` in `browser_agent`, `browser_auth`, `browser_ui`, `host_runner`, `html_capture`, `html_dialog`, `mcp_app_ui` and `theme` (the web view side of the reverse channel: `PageLink`, `PreviewHost`, `HtmlHost` and the capture proxy need sockets; the traits and data could move to `ochre-wire`, the proxy and drivers stay native, or the browser build serves no web views of its own and leaves the roles unclaimed). `std::fs`, `std::env` and the rest of the platform are already behind `Platform`, and std compiles for wasm32-unknown-unknown (it fails at run time, which `StubPlatform` covers); what no check can show yet is how many calls into `rune` itself are native-only (window handles, `open_window`, file dialogs, clipboard images, `tx.open_url`), which `ochre-web-spike` will tell once the wall above is gone.

The harness (`dev/ui-scripts/README.md`) is isolated: every home and config dir (USERPROFILE, HOME, APPDATA, LOCALAPPDATA, XDG_*) is a scratch one, PATH holds only the fakes and system tools, OpenCode is `ochre-fake-acp`, so nothing reads this machine's agent data, editors or real CLIs (baselines were re-recorded once for that). `schedules.json` and `workflows.json` run against a second seeded home (`dev/ui-scripts/seed/`), one tree per mark (`name@mark`):
- **S1** `dev/ui-scripts/run-all.sh --record|--check` (equivalence run, baseline git-ignored) and `cargo test -p ochre-ui --test boundary_ratchet`
  (`dev/boundary/ratchet.txt`: per file, facade calls and `ochre_engine::` paths; may only fall; `OCHRE_RATCHET_UPDATE=1` rewrites it).
- **S2** `ochre_wire::method_table!` (`ochre-wire/src/methods.rs`): add a wire method by adding a row and a handler function of the same name in
  `ochre-host/src/methods.rs` `handlers`; scope table, typed `method::Xxx` structs and the dispatcher come from it.
- **S3** `ochre-client`: `Link` (a pair of channels), `Client::call::<method::Xxx>`, `ClientError`, `hello()`.
- **S4** `ochre_host::local::link(ochre, scopes, &handle)`: the in-process link (same `Session`).
- **S5** pushes `OutputDelta`, `PromptSuggestion`, `PromptLink`/`Reach` (owner only), `Topic`; `Reread::Settings` (engine `Update::Settings`);
  `Response.seq`; `bootstrap` (empty `Slices`); `topic_subscribe/unsubscribe` over `ochre_engine::feeds::Feeds`.
- **S6** the client keeps a `Replica` (`list_projects/list_threads/summary/thread/pending_requests`), `watch(thread) -> ThreadWatch`, `listen() -> ClientUpdate`,
  `synced()`. Read-your-writes: the host waits (2 s at most) until the socket's stream has sent every event up to the answer's seq before it sends the answer.
- **S7** `AppState.client` / `AppState.platform` (`ochre-ui/src/platform.rs`: `Platform { data_dir, host_is_local }`, `NativePlatform`); nothing reads them yet.
- **S8** diagnostics and system (520270e): `process_monitor`, `host_resources`, `port_scanner`, `reclaim`, `cleanup`, `trace_diagnostics` DTOs and `host_pressure` moved to `ochre-wire` (engine re-exports);
  watched samplers are topics (`ochre-engine/src/feed_sources.rs` registers them with `Feeds::register_source`; the host pumps `Push::Topic` per socket,
  `ochre-host` `Watch`); the client has `watch_topic` / `topic_as` / `topic_arrivals`, `slices()` (read by `bootstrap` at connect, again on `Reread` of a slice topic),
  `call_blocking` and `refresh_blocking` (helper thread + `block_on`, scaffolding counted by the ratchet as a call; `local_window` bootstraps before the first frame).
- **S9** themes and keybindings (38f6fff): `ochre_wire::themes` (data, parsing, palette, vscode; Open VSX network code stays in the engine) and `ochre_wire::keybindings`
  (rules, parsing, matching; the file IO stays in the engine). Slices `keybindings` and `custom_themes`; `Client::{keybindings, custom_themes, theme, set_keybindings}`;
  UI edits go through `AppState::{install_theme, update_theme, remove_themes, use_theme, upsert_keybinding, remove_keybinding}` (`ochre-ui/src/client_calls.rs`, blocking).
  The engine polls `keybindings.json` every second so other clients hear of an edit.
- **S10** the Settings closure, in 18 compile-only commits: voice leaf types (`ochre_wire::voice`, `ochre-voice` re-exports them), `BranchNamingMode`/`KeepWhen` (`wire::git`), text generators, secret providers, Snap Shot settings,
  notification mode, `background` (whole file), MCP server shapes (`wire::tools`), `usage::{Provider, ModelFilter, PriceOverride}`, issue types + list prefs (`wire::issues`), forge kinds and capabilities (`wire::forge`),
  `pr_page` (whole file) and pull request URL parsing (`wire::pr_watch`), `browser_profile`, `preview` (rules and shapes; `PreviewRegistry`, favicon fetch and history file I/O stay in the engine), the managed policy
  (`wire::policy`; loaders are free functions in `ochre_engine::policy`), and `Settings` itself (`wire::settings`; load/save and `provider_env_secret` stay in the engine). `ochre-engine/tests/golden/settings-default.json` pins the
  default `settings.json`. Wire gained `sha2`, `chrono` (std only), `url`, `thiserror`; wasm32 checks of `ochre-wire`/`ochre-client` stay clean. `scratchpad/tools/swap_imports.py` rewrites `ochre_engine::M::X` to `ochre_wire::M::X`
  for everything wire now exports (rerun it after each move).
- **S11** `Slices` carries `settings` (only for sessions with the `admin` scope: they hold webhook tokens), `settings_revision`, `policy` (`PolicyState`: the client rebuilds `ManagedPolicy` from the document), `host` (`HostInfo`: home, MCP port) and `usage_limits`.
  Methods `settings_update` (a stale `revision` is refused with `conflict`), `secret_has/set/remove/copy`, `endpoint_info` (admin only: it holds the MCP token). Client: `settings()`, `settings_revision()`, `policy()`, `host_info()`, `update_settings_blocking`.
  The UI uses `AppState::read_settings()` (refreshes the slices first) where it used `ochre.settings()`. Client-private files (composer memory, terminal layouts, voice folder, remembered repositories, welcome selection, web view data) use `platform.data_dir()`.
  Not moved: `voice_ui` still reads cloud keys with `ochre.secrets()` (S20 makes transcription host-side) and the "Could not read settings" toast still reads `ochre.settings_recovered()`.
- **S13** usage: `Summary`, `Window`, `View`, rows, limits and pricing shapes moved to `wire::usage` (+ `usage::limits`, `usage::pricing`); a window and a view take a `Zone` (the computer's time zone, `LocalZone` in the engine and in `ochre-ui/src/usage.rs`).
  Methods `usage_summary`, `usage_limits_refresh`, `usage_access_requests`, `usage_access_answer`; the limits are the `usage_limits` slice. `dev/ui-scripts/usage-page.json` was added after the migration (its baseline records the migrated page, checked by snapshot; `run-all.sh` runs it with an empty `HOME`).
- **S14** scheduled tasks and workflows: `ochre_wire::{scheduled, workflows}` (task, schedule, webhook rules, `TaskInput` with set-to-nothing fields, `Delivery`; run, question, step, run view, definition file, `RunFilter`; `WebhookConfig::validate` returns a message and the engine wraps it). `Slices.scheduled_tasks` (webhook tokens only for sessions with `admin`; `Reread::ScheduledTasks`, now also sent on every logged delivery). Methods `scheduled_task_{upsert,enable,delete,run}`, `scheduled_webhook_{rotate,deliveries,has_secret}`, `workflows_view` (runs, questions and the open run in one read), `workflow_definitions/_definition_save/_definition_delete`, `workflow_{resume,cancel,signal,withdraw}`. The UI keeps a delivery list (`schedule_delivery_log`, read on open and on `Update::ScheduledTasks`) because the dialog used to read it every frame. A command error keeps its kind in front in the UI (`client_calls::engine_text`), as the engine's `Display` did. Helpers `AppState::{call_text, call_engine}` (blocking, counted once in `client_calls.rs`) keep the ratchet falling.
- **S12 (part)** models: `ochre_wire::models::{ModelInfo, ModelOption, Choice, ModelName, display_name, ModelList, LoadModels}`; `Slices.models` is one `ModelList` per provider and added ACP agent (picker list, unfiltered list, names, `known`), read WITHOUT starting any probe (`Ochre::model_lists`); a client read of a list whose catalog is unknown calls `models_load` once until the slices are read again (`Client::models_for/models_unfiltered/model_names_for`); `Reread::Catalog` is a slice topic. Providers: `wire::providers::{ProviderStatus, ProviderUpdate, ...}` and methods `provider_status`, `provider_update_check`, `provider_update_run` (the UI spawns `client.call`). Sign-in: `wire::auth::{AuthKind, AuthMethod, Phase, Interaction, AuthState, Target}` and methods `auth_state/_discover/_start/_cancel/_answer_link/_sign_out/_submit_code`; `refresh_auth` still runs on the engine's `Update::AcpAuth`.
- **S12 (rest)** ACP agents, Antigravity, tools, MCP servers, text generators: `ochre_wire::{acp_registry (search/add/status shapes), acp_sessions, antigravity, models::is_ultrathink_prompt, tools::{ToolsList, ToolsListed, SaveServer}, text_generators::{ListModels, SaveGenerator}}`. Methods `acp_agents_status`, `acp_registry_search/_add`, `acp_local_add`, `acp_agent_remove`, `acp_sessions`, `acp_session_import/_delete`, `antigravity_install/_release_check/_install_run/_install_cancel/_remove/_api_key/_api_key_set`, `tools_list`, `mcp_server_save`, `text_generator_models/_save/_remove`. `text_generator_models` takes the saved generator's id and uses its key on the host, so the key never leaves it. `ListedServer.transport` is not serialized (agents read the list over MCP), so `tools_list` answers `ToolsListed` (list + transports) and the UI puts them back. Render paths cannot call the host per frame: `AppState::tools_list` and `workspace_root_of` read through `ToolsCache`/`RootsCache` (`client_calls.rs`), cleared on `Update::{Settings, Catalog, Committed}` (roots only on project/thread events). Not done: `auth_terminal` (S24).
- **S15 (files part)** `ochre_wire::workspace`: `Root {thread, project}` (resolved on the host; a thread means its worktree), `Search`, `ContentSearch`, `Tree`, params. Methods (scope `files`; writes `operate`) `workspace_root`, `workspace_search`, `workspace_tree`, `workspace_read`, `workspace_content_search`, `workspace_write`, `workspace_create`; a missing file answers code `missing` (message = path). The UI no longer calls `search_files`, `refresh_files`, `workspace_entries`, `workspace::{read_file, write_file, create_file, search_contents, ignored_entries}`; `workspace_root()` still returns a local `PathBuf` (the host's display path) for the callers that join it (git, open-in, links, thumbnails, `FileLoad::Image`). Host test `workspace_methods_resolve_the_root_on_the_host_and_stay_inside_it` covers `..`, absolute paths, unknown roots and scopes.
- **S15 (rest)** `ochre_wire::workspace::{AssetRef, Asset}` and method `asset_get` (scope `files`; base64 `data` + `name`, at most 32 MiB). `AssetRef` is `Attachment {file}` (a plain name in the attachments folder; separators, a leading dot and empty names are refused), `Favicon {project, chosen}` (the host resolves its own record; `chosen` only keys the client cache) or `Workspace {root, path}` (confined like `workspace_read`). `Root` gained `repo` (with `thread`: a folder `thread_repositories` lists, else `not-found`; S17 keys git by it) and `Root::{thread, project}` constructors; `FilePathParams` is now `{Root flattened, path}` and `Root.thread` accepts the old `thread_id` key. `Thumbnails::get(client, asset, edge)` reads through `asset_get` (a thread of its own, `call_blocking`) and `AppState::thumb` wraps it; `FileLoad::Image` holds an `AssetRef`. Not through `asset_get` yet: browser tab icons (`Thumbnails::get_file` on a host path, S22), and the SnapShot sidecar reads (`snapshot::read_source` on `attachments_dir()`, S20). The Files tree has no host watcher: T3 has none either (it refetches on `deriveWorkspaceMutationId`, which `workspace_sync.rs` already follows), so there is no `Reread::Workspace`; `workspace_tree` is read on demand.
- **Harness.** `OCHRE_NO_CLI_PATH_ROW=1` (debug builds) hides the About page's "Add to PATH" row, so `managed-policy` is SAME on any machine. `run-all.sh` has a third home (`home3`: project with `icon.png` and `logo.svg`, a thread, and a plan waiting on a second thread) for `favicon-picker`, `image-file` and `save-plan` (one tree per mark), plus `project-search` on the main home; `OCHRE_ONLY=<regex>` runs just the matching scripts. Baselines of scripts that share the main home depend on the scripts before them (earlier ones rename the thread and start a terminal), so record a new one from a full run, not from `OCHRE_ONLY`.
- **S16 (part 1)** project lifecycle: `ochre_wire::projects` (`CreateParams` with `create_folder` so the host makes the folder and answers `create-folder` on failure, `NewParams`, `CloneParams`, `Created`, `UpdateParams`, `ProjectParams`, `Found`, `ImportSummary`, moved from the engine). Methods (scope `operate`) `project_create/_new/_clone/_update/_delete`, `t3_database_found` (read), `t3_import` (admin). The UI's `spawn_project`, `patch_project`, `remove_project`, the T3 import and the Welcome "T3 found" check use them; errors keep their kind through `client_calls::engine_text`. No headless script covers add-project, clone or remove (`add-project.json` needs an empty home and is skipped by the harness); host test `project_methods_create_rename_and_remove_on_the_host` covers create, rename, remove and scopes.
- **S16 (rest)** project file, scripts, folders, worktree setup, scratch, history import. Wire modules named like their engine modules (the engine re-exports them): `project_file` (`ProjectFile`, `FileScript`, `WorktreeLayout`; parsing stays in the engine), `workspace_folders` (`FolderState`, `ProjectFolder`), `task_folders` (`LayoutKind`, `relative`, `DEFAULT_REPOSITORIES_MAX`), `multi_repo` (`LayoutCommandView`, `ThreadFolder(s)` + the params), `worktree_setup` (all of it), `prompt_link::Repository`, `editors::{Position, OpenRequest}`, `agent_sessions`, `scratch::ScratchState`. Methods: `project_file`, `project_scripts_set`, `project_script_run`, `project_folders[_suggested|_track|_untrack]`, `worktree_repository_choices`, `thread_folders`, `thread_repositories`, `layout_commands`, `layout_approve` (admin: agents never approve), `task_folder_add_repository`, `project_repository`, `project_for_repository`, `worktree_setup`, `worktree_setup_cancel`, `worktree_remove`, `editor_open` (admin: it starts a program on the host), `scratch_state/_ensure`, `project_from_thread`, `agent_sessions_scan/_import` (admin: they read the host's agent history). The setup card is polled: `worktree_setup_tick` asks the host only for a new subject or every 250 ms while a setup runs or a launch is under way, and the answer comes back as `Incoming::SetupRead`. Render-path reads go through `RepositoryCache` (`AppState::thread_repositories` 2 s, `project_repository` until the project changes). Host tests `project_file_scripts_folders_and_layout_commands_are_wire_methods` and `scratch_worktree_editor_and_history_methods_answer_on_the_host`. Harness: a fourth home (project `shop` of two Git folders, `t3.json`, a worktree thread) feeds `repositories-*` and `actions`; they and `branch-toolbar` run per mark (58 trees). Worktree names are masked (`ochre-WORKTREE`).
- **S17** git and source control, keyed by `Root`. DTOs moved to wire (the engine and `ochre-git` re-export them): `source_control::{VcsStatus, BranchChanges, StackedAction, Phase, ActionProgress, StackedRequest, ActionResult, Cta, ActionError}` + params, `git::{ChangedFile, LocalStatus, PullOutcome, GitRef, RefSelection, ReviewSource, ReviewDiff, ReviewCommit(s)}` + params, `github::{PullRequest, CheckStatus, PrDetail, NewRepository}`, `pr_watch::{TargetInput, WatchOutcome}` + params (`Target` gained `Deserialize`), `scm_hosts::{Account, Provider, HostStatus}`, and the four source-host secret names (`forge::SECRET_*`). Methods: `vcs_status` (read; a host setting may pull a clean branch that is behind), `vcs_init`, `vcs_pull`, `vcs_publish`, `publish_login`, `publish_namespaces`, `pr_detail`, `git_refs`, `git_ref_switch`, `thread_diff_in`, `thread_diff_all`, `review_diff_in`, `review_commits_in`, `git_action_run`, `pull_request_resolve/_link/_unlink/_watch/_watches_end`, `thread_linked_to_pull_request`, and (admin: they read or change the machine's logins) `scm_hosts`, `scm_use_account`, `scm_save_token`. The UI turns a host folder into a `Root` with `AppState::root_for_folder` (the thread's own folder, else one of its repositories as `Root{thread, repo}`, else a project's). Source-host tokens use the generic `secret_*` methods. **Progress streaming:** `Push::Progress {request, data}` names the request it belongs to (`Ctx.request` is set per request by `Session`), the client keeps one listener per request (`Client::call_with_progress`) and removes it with the answer; `git_action_run` sends each `ActionProgress` before the answer. A failed action answers code `git-action` with `WireError.data` = the `ActionError` (`WireError` gained `data`). A client that drops the request does NOT cancel the action: it runs to its end on the host (cancelling half a push is worse), so the plan's "abandoned request cancels the action" test is not written. Host tests `git_status_publishing_and_pull_request_links_are_keyed_by_root`, `branches_diffs_and_stacked_actions_run_on_the_host_and_report_steps_first`; client test `the_steps_of_a_request_reach_its_listener_before_the_answer`. Not covered by a headless script (no fake forge seeding): `forge-forgejo`, `forge-azure`, `pr-line-voice`.
- **S18** the pull request page. DTOs moved to wire (the engine re-exports them): `github::{WatchCheck, Remark}`, `github_pr::{ThreadComment, ReviewThread, Stack, StackLayer}`, new modules `github_page::{Detail, Activity, CommitRow, Permissions, MergeMethods, group_checks}`, `pr_page_ops::{PageRef, PageProject, PageListInput, PageList, PageAction, QuickAction, CheckoutMode, Checkout, PageDiff, PAGE_SIZE, local_branch_name, check_counts}` plus one params struct per method, `pull_requests::ReviewLine`, `triage::{TriageClient, Triaged}`, and `review_guide` and `pr_handoff` wholesale (the engine files are `pub use ochre_wire::...::*`). `pr_page` types gained serde. `PageRef::url()` stays in the engine as the trait `pr_page_ops::PageRefUrl` (it needs `kind_of_host`, which reads a feature flag from the environment). Methods: `pr_page_projects`, `pr_page_list`, `pr_page_detail`, `pr_page_activity`, `pr_page_diff` (`DiffFromParams`, one method for the first page and "load more"), `pr_page_files_viewed`, `pr_page_set_viewed`, `pr_page_act`, `pr_page_quick`, `pr_page_merge`, `pr_page_rebase_stack`, `pr_page_comment`, `pr_page_resolve_thread`, `pr_page_review`, `pr_page_edit`, `pr_page_set_labels`, `pr_page_author_search`, `pr_page_reactions`, `pr_page_react`, `pr_page_repo_labels`, `pr_page_reviewer_candidates`, `pr_page_set_reviewers`, `pr_page_set_maintainer_edits`, `pr_page_checkout`, `guide_get`, `guide_generate`, `triage_prepare`. Reads are scope `read`; everything that acts (including checkout, guide runs and triage, which write on the host) is `operate`. Every forge error answers code `forge` with the forge's message; triage answers `triage`. `pr_detail` was already a method (S17). The UI reaches them through `ochre-ui/src/pr_api.rs` (`AppState::pr_api()`, one async method per call, errors as the host's message); `pr_page_projects` is read blocking once for link opening (`call_text`). Host test `pull_request_page_methods_read_and_act_on_the_host` runs against `ochre-fake-gh` (found next to the workspace's binaries, so it needs the workspace built: `cargo test --workspace`, not `-p ochre-host` on a clean target). Harness: a fifth home (`home5`: project with origin `github.com/o/r`, the fake gh's state file `seed/pr-gh.json` copied fresh before each run via `OCHRE_FAKE_GH_STATE`, a stored review guide `seed/pr-guide.json` for #1) feeds `pr-page.json` (list, summary, timeline, files, review composer) and `pr-page-edit.json` (hover, filters menu, author sub menu, stack, stack menu, reviewer and label pickers, title edit): 13 new trees, 71 in all, baselines recorded from a full run before the migration and SAME after. Not covered by a headless script: `forge-forgejo`, `forge-azure`, `pr-line-voice` (need fake forgejo/az seeding and the voice fake), the author search box (the filters sub menu does not expose `pr-author-search` headlessly; the engine test and the host test cover the call), the Guide tab (no `pr-page` mark reaches it: it needs `review_guides_enabled`).
- **S19** issues. DTOs moved to wire (the engine re-exports them): `issues::service::{IssueError, Unavailable, Ref, ScopeRef, ListInput, ListResult, ListEntry, TrackerSummary, ProjectError, Resolved, LinkedThread}` plus one params struct per method, `issues::connections::{Connection, ConnectionList, Descriptor, CredentialField, ConnectInput, ConnectError, Binding, Scope}`, `issues::Update`. `Descriptor` and `CredentialField` now hold `String`s (they were `&'static str`, which cannot be read back). `IssueError.reason` is still a `&'static str` in memory; it travels through `IssueErrorRepr` (serialize into it, deserialize from it, the three known words mapped back). Methods: `issues_list`, `issue_detail`, `issue_comments`, `issue_comment`, `issue_update`, `issue_react`, `issue_set_state`, `issue_candidates`, `issue_link_target`, `link_thread_issue`, `unlink_thread_issue`, `thread_issues`, `linked_issue_threads` (reads are `read`, actions `operate`), and `issue_trackers`, `issue_tracker_connect`, `issue_tracker_bind` (`admin`: they probe and store credentials). An issue failure answers code `issue`, message = the error's `Display`, and `WireError.data` = the `IssueError` (the UI rebuilds it: `issue_api.rs`); tracker connect/bind failures answer `tracker` with the message. The UI reaches them through `ochre-ui/src/issue_api.rs` (`AppState::issue_api()`, `issue_link_target`, `linked_issue_threads`, `thread_issue_links`); `thread_issue_links` reads the open thread's own copy (`state.thread`) and only asks the host for another thread, because the render path asks every frame. Not wired (nothing in the UI calls them): `issue_create`, `issue_project_scope`, `issue_resolve_url`, `issue_link_metadata` (agents use them over MCP). Still facade: `ochre.list_projects()` on the issues page and `ochre.list_threads` in the link picker (S28), `read_thread` after a link (S28). Host test `issue_methods_read_and_act_on_the_host`. Harness: `issues.json` on the fifth home with `seed/issue-gh.json` (3 issues: one with a comment and a label, one closed, one that mentions the viewer): 6 trees (`list`, `detail`, `people`, `labels`, `state`, `react`).
- **S20** voice, Snap Shot and notifications to `Platform`. `Platform` gained `power()` (`ochre_os::host_power`, moved from the engine), `notify_sound(Cue)`, `toast(SystemToast, Activation)` (sound player and Windows toast live in `ochre-ui/src/native/notify.rs`), `capture_foreground(include_accessibility, flash)`, `focus_own_window()` and `voice_fake()` (the `OCHRE_VOICE_FAKE*` env flags). Snap Shot DTOs moved to `ochre_wire::snapshot` (`Source`, `Accessibility`, `ImageSize`, `Rect`, `AccessibilityNode/State`, `Captured`, `Skipped`, `sidecar_name`, `parse_source`; `ochre-os` re-exports the node types and now depends on `ochre-wire`). Methods: `attachment_put` (operate; an optional `snap_shot` source writes the sidecar; replaces `save_snap_shot` in the UI), the sidecar is read with `asset_get` (`<file>.snapshot.json`), `voice_cloud_ready`, `voice_transcribe` (operate; the host holds the key, ADR-033: `ochre_engine::voice_host`, errors are code `voice` with `VoiceFailure` data) and `clean_transcript` (operate; error code `voice-cleanup`). The UI's cloud destination is `voice_ui::HostCloud` (a `Backend` that calls the host; the dictation thread blocks on it). Local Whisper, capture, the key watch and the microphone test playback stay client-side (S35). Harness: `pr-line-voice.json` and `pr-line-voice-clean.json` (voice fake, destination Local; the second turns cleanup on) run on the fifth home, `done` mark only (a mark during recording shows the level meter, which varies). Host tests `attachments_are_put_with_a_snap_shot_sidecar_and_read_back_as_assets`, `cloud_transcription_needs_a_key_the_host_holds_and_never_reveals_it`; UI tests `cloud_dictation_asks_the_host_...`, `a_capture_is_stored_by_the_host_...`. `platform.rs` adds one engine path (`snapshot::capture_foreground`), transitional until the capture code leaves the engine (S35). Not moved: the microphone test's `rodio` playback (`voice_page::play`), `ochre_os::keys` and `watch_modifier_pair` (S35), `badge` (rune window).
- **S21** access and network. `Scope::Owner` (never in `Scope::ALL`, so no link carries it and `Scope::parse("owner")` is `None`; `Scopes::owner()` holds it, `Scopes::without_owner()` strips it and the host applies that to every paired session; `Access::create_grant` refuses it). Reach DTOs moved to `ochre_wire::reach` (the engine re-exports: `ReachSettings`, `ReachStatus`, `Tunnel`, `TailscaleState`, `TunnelState`, `NetworkProblem`, `Listening`, `Route`, `RouteKind`, `Patch`, `View`, `AddrKind`, `Candidate`, `route_prefix`, `DEFAULT_TAILSCALE_PORT`); `pairing_url` is `ochre_wire::pairing_url`. Methods of scope `owner`: `network_view` (a `View`), `network_addresses`, `network_apply(Patch)`; the five `access_*` methods (admin) were already there. The Sharing & access page reads `AccessData {list, net}` from the host once a second while it is open (`AppState::access_tick`, and at once after a change or a `ClientUpdate::Reach`); `network_ui`/`access_ui` no longer touch `ochre.access()`/`ochre.reach()`. Test `the_owner_scope_is_held_by_the_owner_alone_and_cannot_be_handed_out` (a session with every other scope gets `forbidden` on `network_*`; the owner cannot mint a link with `owner`). Harness: `sharing-access` and `network-access` stay out of `run-all.sh` (random pairing secrets/QR, real listeners); their `page`, `dialog` and `confirm` marks were compared by hand before and after (identical trees). A window that is not the owner connects with the owner token only from loopback (S31), so the Sharing page works only for it.
- **S22** browser and preview data go through the Client (tabs, history, favicons, HTML and MCP app pictures, pages, recordings, screenshots); `html-rows` and `mcp-app` scripts were added first. Left on the facade (ratchet): the MCP app driver (`mcp_app_ui::AppRun` holds an `Ochre` and runs in the window; it needs a host-side driver with a reverse `Interaction`), `AppEvent::SendMessage` (thread send, with the other sends), and `browser_annotate`'s `save_attachment` (a `call_blocking` of `attachment_put` would not lower the count).
- **S23** reverse channel. `ochre_wire::host_jobs` (`Role`, `Call`, `JobResult`, `LinkEvent`, `Shown`, `ProxyNote`; `Push::HostJob`), methods `host_claim`, `host_release`, `host_result`, `host_event`, `host_shown`, `host_proxy_note` (scope admin, not held for the shell stream), and `Hello.features` has `browser-host`. Host: `ochre-host/relay.rs` (`Claims` per socket, `Relay` job queue, `RemotePreviewHost`, `RemoteHtmlHost`, `RemoteLink` as the CDP relay; last claim wins; a closing socket fails its pending jobs with "Ochre's window is closed." and frees its roles only if no newer window took them). Client: `Client::{host_claim, host_release, host_answer, host_event, host_shown, host_proxy_note}` (answers and events leave in one ordered queue) and `ClientUpdate::HostJob`. UI: `host_runner.rs` claims both roles at setup and runs every job against `WindowHost`/`WindowHtmlHost`. Two host tests with a fake claimant (open, attach, navigate, close; disconnect; a second claim replaces the first; admin scope; only the claimant answers). Not done: re-claim after a reconnect (no reconnect before S31) and the `mcp-script` agent-browser before/after run (the html-rows and mcp-app trees are SAME through the reverse channel). The harness now replaces dates with DATE and tolerates digits in worktree names (baselines updated; a full `run-all.sh` takes over 12 minutes, so give it a long timeout).
- **S24** terminals (and the login and setup terminals) go through the Client. No `TerminalView` trait and no `cells` in the frame: a `TerminalFrame` is already cell-exact (runs hold one character per cell, a wide character is followed by its blank spacer), so the window rebuilds the same `Screen` the engine's emulator has. `ochre_wire::{Screen, ScreenRow, ScreenCell, Rgb, Cursor, CellPoint, row_hash}` are the client's copy (the engine's `ochre_terminal::Screen` stays the emulator's snapshot); `ochre_wire::terminal_keys::{Key, Modifiers, encode_key}` moved out of `ochre-terminal` (it re-exports them). Frames carry `history`, `app_cursor` and, after the first, only the rows that changed (`changed: Some(rows)`): the host session keeps a fingerprint per row and per client (`ochre-host/src/terminal.rs` `Sent`, `delta`), a client that cannot apply a delta asks again with `terminal_attach`. A terminal's first change after a quiet 50 ms goes out at once (a typed key echoes without delay); a busy shell is one frame per 50 ms. Terminals are addressed `(thread, terminal)`; Welcome's setup shells live under `SETUP_THREAD_ID` and a provider's login terminal under `AUTH_THREAD_ID` as `auth:<target key>` (`Target::from_key`; the session also pushes it on `Update::AcpAuth`). Methods: `terminal_open` (answers `Empty`; the screen arrives as a push), `terminal_attach`, `terminal_close`, `terminal_ids` (also makes the socket follow every terminal of the thread that starts later, which is how the window adopts terminals an action or an agent opened), `terminal_scroll`, `terminal_scroll_bottom`, `terminal_selection_text` (scrollback lives on the host), `run_chat_command`; `terminal_read` is a plain read and `terminal_write/resize/scroll*` run on one ordered lane per session and are not held for the shell stream. Client: `Client::{terminal, terminal_open, terminal_attach, terminal_close, terminal_forget, terminal_ids, terminal_input(Write|Resize|Scroll|ScrollToBottom) (sent in call order), terminal_selection_text, run_chat_command}`, `ClientUpdate::{Terminal{thread_id, terminal_id}, TerminalFailed}`. UI: `AppState::{pane_address, pane_state, pane_input}`; the window no longer reads the engine's `Update::Terminal`. A scroll position is the terminal's (host-wide), so two windows on one terminal share it. Harness: `OCHRE_TERMINAL_SHELL` is `ochre-fake-shell` in `run-all.sh` (fixed banner and prompt; `big`, `wide`, `exit`), `ochre-fake-claude auth login` prints a fixed screen, and a debug build with `OCHRE_UI_TERMINAL_DUMP=<file>` writes every screen it draws cell for cell (`baseline/<tag>.terms.json`, compared next to the tree), plus the last copied or added selection. New scripts `terminal-io`, `auth-terminal`, `welcome-terminal` (one tree and dump per mark, each mark on a fresh copy of the main home); `terminals` and `terminal-menu` run per mark too.
`AppEvent::SendMessage` now calls `send` through the Client.
- **S25** thread and composer commands go through the Client. Harness first: a seventh home and the scripts `approval`, `revert`, `fork`, `side-chat` (see the scripts README); the full baseline was re-recorded (126 trees) and checked after the migration, all SAME, the same 13 scripts skipped (hard-coded ids: `queue`, `shelves`, `sidebar-drag`, `plan-ready`, `prompt-suggestion`, `question-attachments`, `attachments` need their own seeding, still open). DTOs moved to `ochre_wire::threads` (the engine re-exports): `NewWorktree`, `LaunchThread`, `ShelfAction`, `RewindReport`, `AnswerFile`, `SecretAnswer`, `PromptSuggestion`, `Catalog`, plus one params struct per method. 36 methods (scope operate unless noted): `thread_{delete,delete_if_unused,rename,archive,mark_unread,visit,shelve,set_shelf,fork,side_chat,launch,set_settings,tool_overrides,auto_resume,switch_provider,disconnect,regenerate_title,rollback,merge_back,send_to,send_fresh,steer,interrupt,idle_compaction}`, `task_cancel`, `request_answer`, `queued_{cancel,send_now}`, `queue_resume`, `plan_implement`, `secret_answer`; reads `thread_restore_isolated`, `thread_sole_worktree`, `catalog_load`, `prompt_suggestion`; `prompt_links_take` is owner scope (the push goes to the owner's window only). `thread_launch` clears `delegated_from` and `requested_by` (only the host's own agent tools set them). `ochre_client::Client` has typed calls named like the facade (`client.rename_thread(..)`, `send_message`, `launch_thread`, `read_thread` for an unwatched thread). Sync reads became: the catalog is a slice (`Slices.catalog`, `Client::catalog()` asks `catalog_load` once for the probe), the predicted prompt is fetched into `AppState.suggestions` (on `Update::PromptSuggestion` and when the selected thread changes), `restore_isolated` is asked when the rollback dialog opens, `sole_worktree` when a delete is confirmed (`Incoming::SoleWorktree` decides whether to ask about the folder), prompt links arrive as `Incoming::PromptLinks`. `save_attachment` calls the existing `attachment_put` through `client_calls::save_attachment` (also in `browser_annotate`). Ratchet 144 -> 81 facade calls. Not done: the MCP app driver `AppRun`, `workspace_root()` as a local path, `publish_host`, `attachments_dir` (4 sites), `has_live_session`, `new_thread_model`, `scheduled_task(s)`, `workflows`, `custom_themes`, `settings_recovered`, `config` and the reads below. The seven scripts S25 left open are covered since b4bf511 (below). `workspace_root()` still returns a local `PathBuf` for display and for `FileLoad::Image`; `ochre_engine::source_control::publish_host` is still called from the UI.
- **S25 coverage** (b4bf511): an eighth home (a target thread, two pinned, one snoozed, one settled, a ready plan) for `queue` (runs with `follow_up: queue`), `shelves`, `sidebar-drag`, `plan-ready`, `prompt-suggestion` (`prompt_suggestions: true`), `question-attachments` and `attachments` (files from `FILES_DIR`; the lightbox is tapped by position). 12 trees recorded at 0248fb2 (before the S25 migration) and checked at main: all SAME, so S25 changed nothing these scripts show.
- **S26** `ThreadSummary` carries what the window read from the state: `notice` (the notifier's `Observation`, `Need` and `quiet`; left off the wire when empty), `timing {start, end}` (`end: None` is live), `last_failed`, `has_completed_turn`, `has_user_message` (side chats only: it is the one place asked, and scanning items for every thread would be costly), `child_status` (delegated tasks and provider subagents only). One pass over a thread's turns computes all of them; empty values are skipped on the wire. The pure notifier gate (`Gate`, `Observation`, `Options`, `Need`, `Notice`, `Seen`, `notification_tag`, with its tests) moved to `ochre_wire::thread_notify`; `ThreadSummary::seen(now)` rebuilds `Seen` on the client (the snooze check depends on the clock, so it is not in the summary); the engine keeps `see`, and an engine test proves `see(state) == summary.seen()`. UI sites now read summaries through `AppState::summary_of`: notifier, `child_timing`, `child_failed`, merge-ability, side-chat `spoke`, `provider_child`, `subagent_status`, linked-thread title, project thread count, tools dialog (`busy`, overrides), thread chip click. Also `scheduled_tasks` (Settings) and `custom_themes` (start) through the Client. Ratchet falls again.
- **S27 coverage** (9833ea1): a ninth home (a thread that delegated a task, one that ran a provider subagent, a supervised thread) and the scripts `task-rows`, `subagent-rows`, `family-approval` (a child's approval card shown in the parent), `thread-menu` (header menu, Tools dialog, a skill switch) and `diff-turns` (sidebar change count, panel, Latest turn). `thread-menu` and `diff-turns` run before `approval` in run-all because approval writes into the shared `repo-ck` and changes the Uncommitted counts.
- **S27** the last `ochre.read` sites are gone from `ochre-ui` (`grep -rn "ochre.read\|\.read(|" crates/ochre-ui/src` finds none). Three more summary fields: `fork_turn` (the last ended turn), `diff_turn {id, signature}` (the newest ended turn with checkpoints; `turn_signature` moved to `ochre_wire`) and `last_reply` (the first 600 characters of a delegated task's or provider subagent's last assistant text; children only). Titles, projects, tool overrides, the working folder (`AppState::thread_cwd`), mark-unread (`has_completed_turn`) and the provider subagent bar (`timing` + `child_status`, so a subagent's elapsed time counts from its first turn, not its last) read summaries. Two new wire methods, both `read`: `thread_search` (`Match`, `Source` and the limits moved to `ochre_wire::thread_search`; the scan runs in `spawn_blocking` on the host) and `thread_family_requests` (the tool approvals under a thread, with the asking thread's title; `Ochre::family_approvals`). The family approvals are not a push: `AppState::sync_family` runs at the end of `refresh()` and asks while any descendant's summary has `pending_requests > pending_questions`, tagging the question so a late answer is dropped, and forgets the answer when none waits. Engine test `a_summary_names_the_turns_and_words_the_window_asked_the_state_for` compares each new field with the closure the window used to run.
- **S28, first part**: `new_thread_model` is a `read` wire method (`Client::new_thread_model`, blocking, asked when a draft opens or the window starts; it falls back to the settings' defaults if the host does not answer) and the "Could not read settings" toast reads `HostInfo.settings_recovered`. Host test `the_host_says_where_an_unreadable_settings_file_went_and_what_a_new_thread_starts_with`.
- **S28 coverage** (edda472): harness scripts `thread-switch`, `stream-turn`, `new-thread`, `project-add`, `project-remove` on the eighth home (14 trees); `ochre-fake-claude` gained `stream:<chunks>[:<ms>]` and `bulk:<n>`.
- **S28** the window reads projects, thread lists, the open thread and side chats from the client's replica and hears the host through `Client::listen` (`ochre-ui/src/thread_source.rs`; `AppState::{read_projects, read_threads, read_summaries, read_view, thread_exists, watch_thread, sync_thread_watch}`). The open thread is `AppState.thread_watch`, a `ThreadWatch` that follows `selected` (handed over in `refresh()` and `show_thread`); each side chat tab holds its own in its `Pane`. Opening waits at most 2 s for the snapshot (`Client::thread_ready`, `thread_ready_blocking`; `synced_blocking` for the first frame). `ClientUpdate` becomes the old `Update` through `app::incoming`; `ClientUpdate::Summaries` is a new `Incoming::Summaries` that drives the notifier (`notify_summaries`) because unwatched threads send no turn events. `has_live_session` is the wire method `thread_has_live_session`, cached per open thread (`refresh_live_session`; the key is running state, pending approvals and children; disconnect and restart flip it at once). `OCHRE_THREAD_SOURCE=engine` was the debug switch back to the engine read path (deleted in S29d). Host tests: bytes one more message costs do not grow with the thread (2117 B after 2 messages, 2166 B after 300), thread watch over the local link (ready once, forgotten on drop), an event between subscription and snapshot is neither lost nor doubled; `AppState` test: the watch follows the selection and ends with it; an ignored host test prints replica latency (`cargo test -p ochre-host --lib -- --ignored --nocapture commit_to_replica`). Ratchet: 62 -> 51 calls, 128 paths. Gates: fmt, clippy -D warnings, workspace tests (2031), NUL, wasm32, `run-all.sh --check` 165 SAME / 6 SKIP (the same six). Headless frame time of `stream-turn@bulk` (721 frames, rune's cpu stats): mean 9.72-9.87 ms on the replica path against 9.76-9.91 ms with `OCHRE_THREAD_SOURCE=engine`, p95 15.8-17.0 ms against 16.7-18.2 ms.
- **S29a** the facade leftovers: `Platform::attachments_dir` (the folder beside the data folder; the four file reads are local-only by nature), `scheduled_task` and `custom_themes` read the client's slices, the prompt link's clone is the `project_clone` method (the host makes the parent folder), `publish_host` moved to `ochre_wire::source_control` (it reads `GITLAB_HOST` of the window's own environment; a remote window may show another host than the one that publishes: known), and the workflow thread chip's run title is asked once per run (`load_workflow_chip_title`, `workflows_view` with `selected`) and cached in `WorkflowsPage`. Ratchet 51 -> 47 calls, 127 paths. Non-test `Ochre` uses left in `ochre-ui`: `AppState::new` and the Engine branches of `thread_source` (the debug switch), `local_window`/`NativePlatform` (`config().home`, `capture_foreground`), `AppRun` (the MCP app driver).
- **S29b** the window's engine imports leave. Moved to `ochre-wire` (the engine re-exports each): `Update` (new `update.rs`), `RESUME_PROMPT`, `providers::{Capabilities, capabilities, binary_name, provider_env_secret, USAGE_LIMIT_MESSAGE, PI_INSTALL_COMMAND}`, `attachments::{SCHEME, Reference, references, image_type}`, the whole of `prompt_link` (parsing, `link_for`, `LinkedPrompt`), `tools::{SEND_TO_USER, sent_message}`, `thread_notify::iso`, `secret_providers::{ONE_PASSWORD, feature_enabled, valid_id, valid_account, encode}`, `forge::feature_flag`, `editors::FILE_MANAGER`, `triage::VERSION`, `workspace::ICON_EXTENSIONS`, `git::{sanitize_new_ref_name, repo_name_from_url}`. Moved to `ochre-ui` (nothing else used them): `assistant_streaming`, `terminal_links`. Moved to `ochre-os` (std-only, native, shared by the engine and the window; the engine re-exports): `editors` (detect and launch) and `snapshot` (capture, sidecar, prompt block). New crate `ochre-page` (no engine dependency): `link::{PageLink, PreviewHost, CdpEvent, BoxFut}` and `html_render::{HtmlHost, capture (Capturer), bootstrap, protocol, proxy, theme}`, the window's side of the reverse channel; the engine re-exports them at their old paths. Behaviour changes: the PR checkout dialog asks the host for the project's remote (`pr_page_projects`) inside its spawn instead of running `git remote` in the window; a changed secret provider makes the engine (`update_settings`) forget its cached reads, where the window called `forget_reads` itself. Ratchet 47 calls / 127 paths -> 47 / 6 (`Ochre` in `app.rs`, `lib.rs`, `platform.rs`, `browser_ui.rs` test helper, the driver in `mcp_app_ui.rs`). Known gap: the Open in editor list is still detected on the window's machine (`ochre_os::editors`), a remote window should list the host's editors (7.4).
- **S29c** the MCP app driver no longer holds the engine. `ochre_page::mcp_app::{host, driver}` (the protocol state machine and the driver, moved from the engine; the engine re-exports them) serve an app through `driver::AppBackend` (`tool_info`, `call_tool`, `read_resource`, `update_model_context`; every error is the text the app is told). `AppRun.ochre` is `AppRun.backend`. The engine implements the trait for `Ochre` (the timeline's picture, `mcp_app/facade.rs`); the window implements it over the client (`HostBackend` in `mcp_app_ui.rs`). New wire methods, scope `operate`, errors code `mcp-app`: `mcp_app_call_tool`, `mcp_app_read_resource` (both answer `AppAnswer {result}`) and `mcp_app_model_context`; `mcp_app_tool_info` already existed. Tests: host test `an_apps_requests_run_on_the_host_through_the_threads_session` (fake Claude with an app server: info, a call, a refused call, a resource, a note, a refused note, scopes), `HostBackend` test over the local link. The headless harness cannot load a web view (`mcp-app` and `html-rows` end at "Unable to load"), so the live dialog's calls are in TESTING-LATER. The web view capture (`html_capture`, `html_dialog`, `host_runner`) needed nothing more: it had no engine type left after S29b. Ratchet 47 calls / 6 paths -> 47 / 5.
- **S29d** `Ochre` leaves the window. `ochre_ui::run(client, platform, args)` (it took `rt` until S35) takes the window's `ochre_client::Client` and a `Platform` (`ochre_ui::{Platform, NativePlatform}` are public; `Cue` and `VoiceFake` with them); `AppState::new(client, platform)`. `ochre::desktop` builds the owner, the in-process link (`ochre_host::local::link`), the client (first `refresh_blocking` and `synced_blocking`, as `local_window` did) and the `NativePlatform`, then hands them over. `ochre-engine`, `ochre-host` are dev-dependencies of `ochre-ui` (the test helper `AppState::over_engine` builds a window over a real engine), `ochre-git` is gone from it, and the workspace's unused `ochre-git` dependency entry with it: `cargo tree -p ochre-ui -e normal` shows no engine, host or git crate, and the ratchet test `the_window_does_not_depend_on_the_engine` keeps it so. `OCHRE_THREAD_SOURCE`, `ThreadSource`, `AppState.ochre`, `AppState.thread_source` and the engine's own update subscription in `setup` are deleted; `notify_committed` only acts on deletions (the window never heard other threads' events from the host, and `notify_summaries` covers them). Ratchet: `ochre_engine::` paths 0 in every file; 31 `call_blocking` calls remain, the scaffolding S31 deletes (the ratchet now counts code before a `#[cfg(test)]` module, `pub(crate) mod` or `impl`). Gates: fmt, clippy -D warnings, workspace tests, NUL, wasm32, `run-all.sh --check` 165 SAME / 6 SKIP.
- **S30** `ochre-client` feature `ws` (native only; wasm32 builds without it): `ochre_client::ws::{connect, connect_home, Endpoint, Options}`. One supervisor mints a ticket (`POST /api/ws-ticket`, ureq, bearer from `endpoint.json`, re-read at every attempt), opens `/rpc`, checks `Hello` against `PROTOCOL`, pumps the socket into the client's one `Link` and owns every retry (capped jittered backoff that resets only after 5 s up; ping every 10 s, dead after 30 s; refusal and protocol mismatch wait for `Client::reconnect()`). `Link`/`LinkEnd` carry a `ConnectionState` watch (`Connecting`, `Connected`, `Reconnecting{attempt,error}`, `Refused`, `Incompatible`) and a retry `Notify`; `Client::{connection, watch_connection, reconnect}`, `ClientUpdate::Connection` (the window turns a reconnect into `Resync`; the badge is 7.4). A dropped socket fails its in-flight calls in-band with `WireError` code `disconnected` (mapped to `ClientError::Closed`); calls made while down fail at once, calls made during the first attempt wait. On a second `Hello` the client resumes: `subscribe {since: replica.seq}` and `subscribe-thread {since}` for each watch (same data folder only: a changed `home_id` starts over), re-subscribes topics, re-attaches terminals, rereads slices and preview tabs. The reader holds the client weakly: dropping every handle now ends the link. Host fix found by the tests: `replay_thread` no longer resends shell events the shell stream already carried. `OCHRE_UI_LINK=ws` (`ochre::attach`) opens the window on a running owner over the socket; unset/`local`/`auto` is unchanged (the window owns the engine). Tests: `ochre-host/src/ws_tests.rs` (real sockets through a cut/stall proxy; both links for first sync and live thread, ws for drop-and-resume without loss or repeats and without a snapshot, in-flight failure, timeout, home change, wrong token, scope refused, protocol mismatch, late owner). Deviations: `host_id` is a per-process id, so a restart is not detected by it; the durable log and `home_id` decide whether a resume is valid. Uses `ureq`, not `ochre-mcp::client::post` (that crate depends on the engine).
- **S31** the window picks its link at start-up (`ochre::desktop`, ADR-033 amendment): `OCHRE_UI_LINK=auto|ws|local`; an owner that answers (service, `ochre serve`, another window) gets a ws client after `refuse_other_binaries`; otherwise the window owns and uses the in-process link; "the background service owns ..." is gone. The window opens even when the link is down: `connection_ui::band` (bottom-left) shows T3's "Connecting...", "Failed to connect. Reconnecting... Reason: ...", "Connection failed. Reason: ..." and "Client not supported" (the last two with Reconnect = `Client::reconnect`); cached lists stay. `Client::call_blocking` fails at once while the link is down and times out after 5 s. A thread opened by a click no longer blocks: `thread-loading` row ("Loading messages...") until the snapshot arrives (the first thread at start-up still waits up to 2 s before the first frame). New `AppState::call_then` (spawn, closure on the UI thread) replaced 9 UI-thread sites (endpoint, database notice x4, process history, live session, logs folder = `<host home>/logs`, text generator models as async tasks); `Client::call_sync` is `call_blocking` for the 7 sites that run on other threads (voice backends x3, thumbnails x2, capture upload, theme icon; not counted by the ratchet). Ratchet: 31 -> 15 calls. The rest (commits after dcb2cab): `Client::call_blocking` is deleted and the ratchet is 0 for every file (`cargo test -p ochre-ui --test boundary_ratchet`). UI-thread code asks through `AppState::{call_then, engine_then (engine-style errors, optional slice refresh), ask_then (any future), ask_with_tx (the follow-up needs the event handle: `Incoming::WithTx`)}`; chains of calls are one future (themes: `client_calls::theme_calls`, secrets: `SecretOp` + `secrets()`, the theme editor's save is a `ThemeStep` list). Settings: `Client::update_settings` queues writes in the order they were asked for (one worker, each carries the revision the one before left; a refused write reads the host's settings again before it answers) and `Client::flush_settings` resolves after the queue drains; the window's `write_settings`/`save_settings_then`/`reread_settings` use them and `settings_writes` keeps a host push from overwriting a newer local edit (tests that read a setting back from the host `flush_settings` first). Values the render path used to ask for in place: scratch state is in `Slices.scratch` (read at bootstrap), `workspace_root_of` is derived from the window's own lists (the host's answer was exactly that), the tools, repository and project-repository caches answer the old value while they ask again (a miss answers empty and fills), the Usage page keeps the host's access requests in `usage_page.requests` (read at start-up and when the page opens), the Workflows page keeps its runs up to date while workflows are on (so opening it shows data at once; it does not read again on open because data arriving a frame after the palette closes moves keyboard focus), the snapshot strip and attachment sidecars fill in when the host answers. Left blocking on purpose, now `pub(crate) Client::call_bounded` (5 s, fails at once while the link is down): `preview_follow` (start-up), `preview_open` (the agent browser host needs the tab's name to answer), `browser_history` and `new_thread_model` (a draft's model at start-up and when a draft opens); `refresh_blocking` stays for start-up and tests. The first thread at start-up still waits up to 2 s for its history before the first frame (`AppState::new`): tried without it, the headless trees of every script that does not tap a thread first change (no thread, no git strip, no `git-quick`) because the first frame holds the loading row instead; a window that opens on its thread is also what a person expects, and the wait ends the moment the host has sent it. `open_diff` in a folder that is no repository asks the host for its repositories and opens when they arrive; the first PR link click asks for the repositories once. Harness: scripts wait for what the host answers in the background instead of the clock (`seed/await_keys.py` adds a keyed `wait_s` event before the tree is taken, for keys the recorded tree holds: `git-quick`, `repository-branch-0` (keyed once its summary arrived), `diff-head`, `composer-send`, `actions-import-0`); the run dir is `D:/ochre-run` when D: has `ochre-target` (project-add's caret column depends on its length); baselines are LF and no longer hold per-element `cursor` (an edge-of-box hover is rounding), `animating`/`moving` (mid-flight at the mark) or, for the Workflows page, keyboard focus (where it lands depends on when the host answers). Baselines are git-ignored: after pulling this, re-record from a run you checked by hand. A midnight crossing between seeding and running shows "yesterday at" in the clocks of the messages: run again after it.
- **S32** parity matrix. `dev/ui-scripts/parity.sh` runs every script on the in-process link and on the WebSocket link (`OCHRE_PARITY=ws`: an `ochre serve` per tree's home, the window attached to it, `OCHRE_UI_LINK=ws` refuses to start without an owner) against the same baselines. Result at 35336f4: 165 SAME / 6 SKIP on both links, so nothing needed fixing in push-versus-response ordering, asset paths or `Response.seq` waits, and no connection-badge allow-list was needed (a healthy link shows no band); `new-thread@draft` differed once on the ws link in a first full run and was SAME in six single and loaded runs; a second full `parity.sh` (38 min) gave 330 SAME (165 on each link), no DIFF. Host tests on both links (`ochre-host/src/ws_tests.rs`): `both_links_show_a_threads_messages_in_the_same_order`, `..._read_files_inside_a_workspace_and_refuse_outside_it`, `..._open_resize_and_close_a_terminal`, `..._keep_the_same_preview_tabs`.
- **S33** start-up on a large home. `OCHRE_UI_TRACE=1` prints stage times (`start`, `link`, `refreshed`, `synced`, `state-ready`, `first-view`, and every connection state change) with the process's resident bytes, and bytes received by message kind as JSON, on stderr (`ochre_client::trace`; nothing runs when it is unset). `cargo run -p ochre-engine --example synth_home -- <dir> [projects] [threads] [items] [themes]` writes a synthetic home (`<dir>/home`; projects are empty folders under `<dir>/repos`; five items to a turn; a settings file and a theme library), `dev/synth-home/measure.sh <dir> [runs]` runs the headless window on it per link (local: the window owns the home; ws: an `ochre serve` owns it) and prints the trace; delete `<dir>` afterwards (330 MB for the numbers below, on F:). Numbers, debug build, 40 projects / 2,000 threads / 200,000 items / 50 themes, three runs each:
  - Before the fix, the first frame took 30-34 s on both links: building the `Snapshot` (one `ThreadSummary` per thread) scanned every turn once per summary field (`State::turns_of`, `items_of` and `pending_requests` filtered the whole map), 2,000 threads x 40,000 turns x about ten reads, under the engine's state lock. The fix is a per-thread id index inside `State` (`ochre-core`: `by_thread`, kept by `apply`, built by `reindex` after a store load; a count check makes a state whose maps were filled by hand scan as before), so a thread's rows cost its own size. The 29 s `bootstrap` wait and the 10 s `synced` timeout on the ws link were that lock.
  - After: local link (the window opens the engine itself) first view at 3.8-4.3 s, of which the engine opens in 3.2-3.8 s (loading 242,000 rows from `ochre.sqlite`, debug build; not changed). ws link against a running owner: `synced` 360-375 ms, `refreshed` 420-433 ms, first view at 687-722 ms. From the moment each link exists (`link`) the local window needs 543-561 ms to its first view and the ws window 679-713 ms: the ws link costs about 145 ms more (136-152 in six runs), at the 150 ms target in a debug build; it is two JSON documents (the 2.1 MB Snapshot and the 676 KB bootstrap) and a ticket and upgrade round trip. See S34 for what that decided.
  - Bytes (JSON, both links the same): `Snapshot` 2,085,389 (about 1,040 per thread summary), `bootstrap` 676,020 on the first read (50 themes are about 600 KB of it), a thread's history on opening (100 items) 70,189, no per-item traffic until a thread opens.
  - Memory: the ws window's resident set grows 22 MB from start to the end of its first read (the replica of 2,000 summaries and the slices) and is 242-251 MB at its first view (a window on a 100-thread home is 237-246 MB: the UI dominates); the owner holds 383 MB with the 200,000 items loaded and 418 MB after three windows. The local window carries both, 600 MB at its first view.
- **S34** fallback and default. Policy in `ochre::desktop`: `auto` (default) attaches over the WebSocket when an owner already runs and otherwise owns the home and uses the in-process link; `local` always owns; `ws` is "always remote": it attaches to a running owner or, when none runs, becomes the owner in this process (`keep_owner`) and still talks to it over loopback ws, and it never takes a lost owner's place. Takeover: an `auto` window attached to another owner passes `ochre_client::ws::Takeover` to the supervisor (`connect_home_or_own`, `connect_or_own`); once the link has been down `Options::takeover_after` (3 s) and again after each failed attempt the hook runs: it gives up when the background service's launcher runs (it restarts its own owner) or the owner lock is held (owner alive but unreachable), otherwise `become_owner` takes the home and `ochre_host::local::serve_end` runs a session over the client's existing link end. The client sees a second `Hello` and resumes from its replica (same `home_id`; slices, topics, terminals and previews are asked again), so the window carries on with its lists and open thread; the band shows during the outage and is gone after. The window then is the owner (closing it stops the agents). Default decision: not flipped. A self-owned window keeps the in-process link because the ws link costs about 145 ms more at first view from the moment the link exists (S33: the target is 150 ms, a debug build), and a window that owns the engine gains nothing from serializing 2.7 MB to itself; `OCHRE_UI_LINK=ws` is the "always remote" switch. Re-measure in a release build before revisiting. Tests: `ochre-host` `a_window_whose_owner_is_gone_takes_the_home_over_and_carries_on` (a hook that finds the lock held twice, then serves; the replica survives and follows later events), and `dev/ui-scripts/failover.sh` (real processes on a scratch home: A auto takes over, B ws reconnects to a restarted `ochre serve`, C ws with the owner gone shows the band in its tree; none may panic; the script kills only the PID in the scratch home's `endpoint.json` after checking its exe path; about 2 minutes). Gates: fmt, clippy -D warnings, workspace tests (2049), NUL, i18n, wasm32, ratchet 0; `parity.sh` 329 SAME of 330 (`attachments@sent` differed once on the in-process link under a full run; SAME alone on both links and in a second full run-all, 165 SAME / 6 SKIP). `OCHRE_UI_TRACE` also prints `connection <state>` and `band shown/hidden`. Also: the CLI's `ochre serve` launcher (`owner::connect`) sets `LOCALAPPDATA` to the temp dir for its PowerShell child when the caller's is unset or relative (a relative one makes PowerShell write a `Microsoft\Windows\...` cache folder into the working directory; this is the likely source of the stray folder at the repo root, not reproduced in a test run).
- **S35** the Platform trait finalized (four code commits: the Platform pieces and the editor list, web views, files and environment, the browser build's dependency layout). `Platform` (`ochre-ui/src/platform.rs`) now also holds `spawn`/`spawn_blocking` (AppState has no tokio `Handle` any more; `ochre_ui::run(client, platform, args)` and `NativePlatform::new(data_dir, handle)`), `virtual_key`/`key_down`/`watch_modifier_pair` (Ctrl+Q hold, dictation hold-to-talk and the Snap Shot hook), `path_offer`/`add_to_path`, `audio_output` (the speakers: the notification sounds stay in `native/notify.rs`, the microphone test plays through `AudioOutput`/`AudioPlay`), `view_factory` (the WebView2 factory and its parent window; the headless fake with it), `env`, `home_dir` and the file calls (`read`, `write`, `write_atomic`, `append`, `copy`, `remove_file`, `create_dir_all`, `list_dir`, `file_len`, `is_file`/`is_dir`/`exists`). `NativePlatform` and everything native moved under `ochre-ui/src/native/` (not built for wasm32: `lib.rs` declares it with `cfg(not(target_arch = "wasm32"))`); `ochre-os`, `ochre-voice` and `rodio` are `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`; `ochre-webview` stays a plain dependency because its traits and the fake build for wasm32 (only `wry_view` is windows-only). `StubPlatform::new(data_dir, spawner)` answers "nothing here" (for tests and 7.4). Every `std::fs`, `std::env` and `std::process` use outside `native/` and the tests is gone; the exceptions are listed above. Two new wire pieces: `editors_available` (the host's installed editors with their labels; `Open in` now lists the host's, not the window machine's) and `ochre_wire::editors::{Available, EditorInfo}`. `attachments_dir` stays (a remote window cannot read it: listed above, decided not to add an attachment stat or open method now because every use also needs a host-side open action). Gates at each commit: fmt, clippy -D warnings, workspace tests (92 result lines ok), NUL, i18n, wasm32 of ochre-wire and ochre-client, ratchet 0, `run-all.sh --check` (165 SAME / 6 SKIP at the last; `attachments@sent` differed in the first full runs and in `parity.sh`'s in-process half, 329 SAME of 330 as in S34, SAME on the WebSocket link: the known load flake).
- **S36** docs: ADR-033 rewritten as one text with its history, this section, the ROADMAP row, `dev/ui-scripts/README.md` (link matrix, parity, failover, trace, synth home) and TESTING-LATER.
- **S37** engine open on a large home (follow-up to S33). There is no event replay at start-up: the `entities` table holds the projections, which are the durable state (the event log is a 20,000-event window for client resume), so a snapshot-plus-tail scheme would add a second copy of state for nothing. The cost was one serial scan that copied every row body into a `String` and decoded it, then `reindex` with a search per id. `Store::load` now splits the rows by rowid over the cores, each on its own read-only connection decoding straight from sqlite's buffer, and merges the per-worker maps; `State::reindex` sorts the (thread, id) pairs and builds each set in bulk. Plain scan, not `ORDER BY kind, id` (that read through the index and took three times as long). Below 20,000 rows and for in-memory stores it reads on one thread. Same state as before: test `store::parallel_load_equals_replaying_every_event` compares a parallel load and a one-thread load with applying every committed event to an empty `State` (with deletes). `cargo run --release -p ochre-engine --example load_bench -- <home>` times the pieces. Synthetic home of S33 (40 / 2,000 / 200,000), `Store::load` including reindex: debug 3.7-3.8 s -> 0.64-0.68 s; release 0.57-0.86 s -> 0.25-0.27 s. Remaining: about a third is `reindex`; the first open of a home with more than 20,000 events pays a one-time `compact` (0.8 s release).

### 7.4 The browser and phone client (done 2026-12-24 except W16; ADR-034)
**Decisions (2026-12-17).** D1: the phone layout (Block D, W13-W15) is in 7.4. D2: the Preview browser, live HTML/MCP app dialogs and Snap Shot stay out of the browser client (desktop only; timeline rows show their stored PNGs). D5: HTTPS (Tailscale Serve or a tunnel) is the supported route; plain LAN HTTP is opt-in and degraded (`ochre auth insecure on`), so the WebGL2 fallback stays. D6: the offline cache holds the lists and the last 5 threads, cleared on sign-out, revoke and home change. Defaults: D3 the web files are served from a folder next to the exe; D4 decided after W5's size report (Mermaid and math dropped or lazy-loaded if over budget; dictation W16 last); D7 served at `/`, `/pair` stays the entry.

**Block A: `ochre-ui` builds for wasm32.** One commit per step; the wasm32 check of `ochre-wire` and `ochre-client` is a standing gate (from W4 also `cargo check -p ochre-ui --target wasm32-unknown-unknown`).
- **W1** `ochre_core::time` (`Instant`, `SystemTime`, `now_millis`): the `std` types natively, `web-time` on wasm32, where `std`'s clocks panic. `ochre-ui`, `ochre-client` and `ochre-wire` use it (the test `crates/ochre-ui/tests/wasm_clock.rs` scans their sources; `ws.rs`, native only, is exempt), and `chrono` gets `wasmbind` on wasm32 for `Local`.
- **W2** `ochre_core::marker::{MaybeSend, MaybeSync, BoxTask, BoxWork}` (`Send`/`Sync` natively, nothing on wasm32); `Platform`, `Task` and `spawn_blocking` use them. `ochre_client::Spawner` replaces the stored tokio `Handle` (`Client::over(link, &handle)` still works: `From<&Handle>`); a page passes its own over `spawn_local`. `Client::spawn` is public for work that waits for an answer.
- **W3** (the 62 imports gone). `Platform::capabilities()` (`Capabilities::DESKTOP` is the default, `BROWSER` is for the web platform; nothing reads the flags yet, W12/W13 wire the surfaces). The voice modules are `voice_stub.rs` on wasm32 (empty shells with the same names: no dictation, no pill, a blank Voice page). Deviation from the plan: the reverse-channel modules (`browser_agent`, `host_runner`, `html_capture`, `html_dialog`, `mcp_app_ui`, ...) are *not* gated; `ochre-page` builds for wasm32 instead (tokio with `sync, rt, time, macros` there, `proxy.rs` replaced by `proxy_web.rs`, whose `PublicProxy::start` says no), so the UI code is the same on both targets and a browser simply never claims the `Preview`/`Html` roles (no web views, `Capabilities::web_views`). `CdpEvent` moved to `ochre_wire::cdp` (not `ochre-webview`: `ochre-page` would then pull wry into the engine), and `theme`/`theme_with_fonts`/`default_theme` (pure) to `ochre_wire::html_render::theme` with `ochre-page` re-exporting.
- **Second wall, measured after W3: `ochre-ui` has 24 errors for wasm32** (rustc's count; no hidden later phase turned up when they were cleared, see W4). By cause: 12 blocking `Client` methods missing on wasm32 (`call_sync` at 5 sites, `new_thread_model` 2, `preview_open` 2, `preview_follow`, `browser_history` and `thread_ready_blocking` 1 each); 7 `dyn Platform` not `Send`/`Sync` in spawned closures that capture the platform (`app.rs`, `background_ui.rs`, `snap_shot_ui.rs`, an async block in `html_row.rs`); 4 knock-on type errors of the missing methods (23 itemised of the 24 rustc counted).
- **W4** the second wall is cleared: `cargo check -p ochre-ui --target wasm32-unknown-unknown` passes with no warnings and is a standing gate (with the `ochre-wire`/`ochre-client` one). It was 24 errors and nothing hid behind them. How: `AppState::spawn`/`spawn_blocking`/`spawn_message` and `ask_then` take `MaybeSend` (rune's own `update` closures stay `Send`); thumbnails, the HTML-row pictures and theme icons fetch with `client.spawn(async ..)` instead of a thread and `call_sync`; the blocking `Client` methods exist on wasm32 as non-blocking ones (`preview_follow` reads the tabs when the answer lands, `browser_history` fills in later, `new_thread_model` returns the host's last answer or the saved defaults and asks again, `preview_open` says a page opens no tabs); `thread_ready_blocking` is native only (a page shows the "Loading messages..." row); `attach_bytes` saves through `save_attachment_async` (a page has no host paths, so `attach_paths` is empty there), annotation screenshots likewise, and Snap Shot capture is native only. Native paths are unchanged: `run-all.sh --check` 165 SAME (6 SKIP), `parity.sh` 330 SAME, `failover.sh` ok. (One full `run-all` run during W3 showed 27 DIFFs from `browser` on and the next full run, same binary, none; a loaded machine, not the code.)
- **Host methods for the 7.3 remote-window gaps** (`ochre_wire::host_files`, `Client::{folder_list, asset_stat, open_asset_on_host, link_probe, skill_descriptions}`, tests `a_remote_window_lists_folders_...` and `skill_descriptions_come_from_front_matter...`): `folder_list` (scope files; folder names only, absolute or `~` paths, never files), `asset_stat` (files; attachment or workspace file size), `open_asset_on_host` (admin, like `editor_open`; opens in the host's editor), `link_probe` (files; kind of each path and whether commits exist in a repository, sha checked as hex), `skill_descriptions` (read). Wired in the UI for a window whose platform says `host_is_local() == false`: the slash menu's skill descriptions and opening an attachment link. The rest was wired in W10 (`host_fs.rs`).
**Block B: shell, transport, serving, first end-to-end.**
- **W5** `crates/ochre-web` (cdylib; everything inside `cfg(wasm32)` except `query_flag`) starts `ochre_ui::run_in_page(client, platform)` on the page's canvas. The platform is a `StubPlatform` with `.with_capabilities(Capabilities::BROWSER)` and `.with_env(..)` (`?debug`, `?lang=`); `navigator.languages` goes to `ochre_i18n::locale::set_system_locales` (sys-locale finds nothing on wasm32). Until W7 the link stays `Connecting`. `ochre_ui::run` and `run_in_page` share one private `app()` builder. rune gets its `webgl` feature in this crate (D5: WebGL2 for browsers without WebGPU). `dev/web-build.sh [--out DIR] [--dev] [--opt]` builds into the workspace target dir (`<target>/ochre-web` by default), runs `wasm-bindgen --target web`, names the wasm by content hash (`app_bg.<12 hex>.wasm`, patched into `app.js`), copies rune's three full Inter faces, `dev/web/index.html` and precompresses `.gz` siblings. A release-profile bug the build found: `browser_ui.rs` assigned a field that only exists with `debug_assertions` or `test`.
  **Size report (release, opt-level s, thin LTO, no wasm-opt installed):** `app_bg.wasm` 31,253,365 B raw, **10,558,540 B gzip** (budget 12 MB: met, with 1.4 MB to spare; the folder with fonts and glue is 11.09 MB gzip). Sections: code 23.5 MB, data 7.6 MB. What costs what, measured on the spike crate (rune + kit Markdown, same flags): base 10.65 MB raw / 3.89 MB gzip; Mermaid adds 0.65 MB raw / 0.23 MB gzip; math adds 0.72 MB raw / 0.60 MB gzip; both together 1.37 MB raw / 0.83 MB gzip, so the two optional features are about 8 percent of the gzip total. The rest is `ochre-ui` and its dependencies (about 20 MB raw, 6.6 MB gzip over the spike: the 128 k lines, `resvg`, `image`, icu data of `ochre-i18n`). Fonts: Inter Latin/Greek/Cyrillic is embedded; the three full faces are separate files (0.44 MB gzip each, fetched after the first frame); no CJK face (emoji and CJK show as boxes until D4's font decision). No cut is needed; `wasm-opt -Oz` (not installed here) is the next lever, and Brotli on the precompressed files (the host serves `.br` if present).
- **W6** `ochre_client::supervisor` (all targets): the reconnect supervisor that was `ws.rs`, generic over `Transport` (`ticket` then `connect`), `Socket` (`recv`/`send`/`ping`/`close`, `recv` cancel-safe) and `Clock` (`now`, `sleep`, `jitter`), with `Options`, `Failure`, `Frame`, `Serve`/`Takeover` moved with it. `ws.rs` (feature `ws`, native) is now only `tokio-tungstenite` + `ureq` + tokio's clock behind those traits and the `connect*` functions, API unchanged (all 14 `ws_tests` pass as they were). `tracing` is a plain dependency of `ochre-client`. New: a nudge. `Client::reconnect()` while connected asks the socket "are you there?" (ping) and, if nothing is heard within `Options::probe_within` (3 s), replaces the socket without waiting for `dead_after`; a socket that slept through a dead connection gives no close event (T3's resume races a slow probe the same way). 9 supervisor tests over a scripted fake transport on tokio's paused clock: hello and first message, growing delay, backoff reset only after `stable_after`, dead socket replaced after `dead_after`, probe replaces a silent socket, an answered probe keeps it, refusal waits for `reconnect()`, another protocol is not used, in-flight calls fail as `disconnected`.
- **W7** `ochre-web::transport` (`Web`: `fetch` for `POST /api/ws-ticket` with the HttpOnly cookie, 401/403 means `Refused`; `Browser`: a `WebSocket` whose callbacks feed one channel; `Timers`: `setTimeout` and `performance.now`). Liveness: a browser cannot send ping frames, so `Socket::ping` sends the wire method `ping` with an id from 2^62 up and `recv` swallows the answer. `start()` makes `Link::pair_at(Connecting)`, a `Client::over` with a `spawn_local` spawner, spawns `supervise(...)` and registers `pageshow`, `online` and `visibilitychange` (to visible) listeners that call `client.reconnect()`, which probes the socket (W6). Pure parts (`query_flag`, `Origin::socket_url`, `ticket_from`) have native tests. Not done: `window.offline` does not set the state to "You are offline" by itself (W12 owns the offline UI; until then the probe or the socket error does it).
- **W8** `ochre-host/src/web.rs`: `GET /` and `/index.html` (the loader, with a CSP that forbids inline script and allows `wasm-unsafe-eval`, plus nosniff and `Referrer-Policy: no-referrer`) and `GET /app/{*path}` (`app.js`, the hashed wasm, `snippets/`, fonts): path segments are checked one by one (no `..`, `\`, `:`, trailing dot or space, empty segment) and the resolved path must stay inside the folder; GET and HEAD only; `Content-Type` by extension (`application/wasm` for wasm); `.br`/`.gz` siblings by `Accept-Encoding` with `Vary`; weak `ETag` (size and mtime) and 304; `immutable` only for `app_bg.<12 hex>.wasm`, `no-cache` for the rest. The folder: `ochre serve --web-dir`, `OCHRE_WEB_DIR`, `<exe dir>/web`, `<home>/web` (`web::locate`; `owner::WEB_DIR` carries the flag); without one `GET /` says this build has no browser client. `ochre_host::router_with_web` (`router` unchanged). `Origin` check (`web::same_origin` layer): on `/rpc` and every non-GET request a browser-sent `Origin` must equal `Host` (or `X-Forwarded-Host`), else 403; requests without `Origin` pass. `/.well-known/ochre/environment` gains `allow_insecure`; `loader.js` refuses plain HTTP from a non-loopback host unless it is true (D5), and says how to pair when `/api/auth/session` is 401. `/pair` redirects to `/` after a successful pairing when the client is served. 8 tests in `web_tests.rs` over raw sockets (traversal list, MIME, encoding negotiation, HEAD and 304, public `/` beside denied `/api`, Origin refusals and the proxy case, no-folder page).
- **W9** `dev/web/smoke.sh` and `smoke.mjs` (README beside them): 14 checks pass on the debug wasm and on the release wasm (screenshots in the report). Browser bugs the run and reading found: (1) rune's web target refuses an app that sets `on_window` ("web does not support windowless apps or native window hooks"): `app()` sets it on native only; (2) the first-run welcome opened on the page's empty replica and tried to write the host's settings (a paired session has no admin): a window whose platform has no local files skips `first_run_gate`; (3) `HostRunner::start` claimed the Preview and Html roles for a window with no web views, which would have taken them from the desktop window: gated on `Capabilities::web_views`; (4) `tokio::spawn` in "Regenerate titles" and `tokio::time::sleep` in five UI jobs (copy tick, debounced file save, triage and capture toasts, diagnostics) need a runtime and a clock a page does not have: titles run one after the other on wasm32 and `ochre_ui::sleep` is tokio on native and `setTimeout` in a page (the copy-button check mark is in the smoke run); (5) `/pair` asked for `/favicon.ico` (a 404 in the console): data icon. Seen and left for later steps: the right-hand "Local checkout / Open in Explorer" panel shows host-only actions in a browser (`Capabilities` flags are read by nothing yet, W14), the phone-size layout is the desktop one squeezed (W13-W15), the Add project folder browser and other host-path reads of the 7.3 gap list are still unwired (W10/W14), emoji and CJK have no face (D4).
**Block C: browser features and offline (2026-12-22, branch `feat/web-block-c`).** A desktop browser is now usable daily. `Platform::browser()` is `Some` only in a page (`ochre_ui::Browser`, `page_platform.rs`; `ochre-web/src/browser.rs` implements it); everything below hangs off it, so the desktop window, on either link, keeps its behaviour.
- **W10 files, links, sounds.** `ochre-ui/src/page.rs` (wasm32 only): the picker (`Tx::pick_files`), pasted files (`ClipboardContent::web_files`) and drops **anywhere on the page** (listeners of our own, because rune hands a page only drops made while a text field has the keyboard) become `PageFile`s, uploaded with `POST /api/attachments?name=` (`ochre-host/src/files.rs`; scope operate, 50 MB, body streamed by the browser). Attachments do not go over the socket: `/rpc` closes on a message over 8 MiB, and a slow upload would look like a dead socket. A file whose name says nothing is named by its bytes (`attachments::sniff_image`). `GET /api/attachments/{file}` (scope files) is fetched by the page, which then shows an image in a new tab and saves anything else; the answer itself is sandboxed and `no-store`. Pictures from `asset_get` are decoded by the browser (`createImageBitmap`). Plan and theme downloads, "Save file" and theme import work in a page. Sounds are the desktop's files (`/app/cues/`), notifications use the browser's `Notification` (asked for when the person sends or picks a mode with notifications; needs HTTPS or localhost), and the unread count is in the tab's title.
  Host reads (W4's methods): `host_fs.rs` (`HostFs`) answers from this machine's disk beside a local host, and otherwise from a cache filled by batched `link_probe`, `folder_list` and `asset_stat`: the Add project browser, "Add folder", file links, terminal path links, attachment sizes and the answer check, "is this a git folder". A commit link asks `link_probe` and then opens. Host paths in a page use `/` (`host_path`): a page's `Path` knows no drives.
  A page now also takes the host's settings, themes and key rules when they arrive (`ClientUpdate::Slices`); before, it ran on defaults.
- **W11 the offline copy.** Format: `ochre_client::cache` (the host's own `Snapshot` and `ThreadSnapshot` as JSON; lists plus the last 5 opened threads, 8 MB each at most). Every record carries `format.protocol.build`; another build's copy is dropped, never decoded leniently, because a field an older decoder lost (thread groups) is not sent again by a resume. Settings are cut to what decides the looks (`ochre_wire::looks`, an allow list), since they hold tokens. A thread restored from the copy resumes from its own seq (`Restored::behind`), not the lists'. Store: `dev/web/store.js` (IndexedDB `ochre`), written 3 s after a change, at most about 1/40 of the time, and when the page is hidden. The page's private files (drafts, layouts) live beside it (`MemoryFiles`). `dev/web/sw.js` keeps the static files of one build so a reload works without the host (secure contexts only); it never touches `/api`, `/rpc` or `/pair`.
  **Whose copy it is.** `localStorage["ochre-cache"]` names the home and the session; nothing is read or written unless record, mark and page agree. Removing the mark is synchronous and ends the copy in every tab at once; the records are then deleted. It goes when: the loader's `GET /api/auth/session` or a ticket is refused (revoked, expired, also while the page was closed), the person signs out (Settings > Sharing & access > This browser, `POST /api/auth/sign-out`), the host answers with another home or session, `/pair` runs (before and after the exchange), or the mark is 30 days old (the session's idle limit). While the host is away the last accepted session may see its own copy; a revoke cannot reach a browser that cannot reach the host. A refused live page also empties its replica and shows only "This browser was signed out".
- **W12 offline and reconnect.** `outage.rs`. **Sending:** T3 waits 15 s for the next session and refuses a send while it knows the machine is away; here a send waits when the link has been down for less than 15 s, for at most 15 s, then leaves once; later than that the text stays in the composer with "Not connected: message not sent". A message cut off on its way is asked again under its request key (ADR-033). When the owner restarted and has no memory of the key, the page asks the thread whether the message is there: it is never sent twice, and comes back to the composer if it is not. A page closed while a message waits finds it in its draft. New threads wait the same way; several models, `/side` and a message that also answers an approval do not wait. The band says since when the content is old, with Retry now, or Reload after an update; it stays away for breaks under 0.6 s.
  **Settle, snooze and pin are refused offline, not queued.** Request keys do not make T3's queue cheap: it needs a stored outbox that outlives the page and the 5 minutes a key lives, an overlay so the row moves at once, and rules for a thread that changed meanwhile. Approvals and answers are refused too. Other changes still fail with the call's own error.
- **Known gaps (Block C).** The loader's texts are English only (they run before the catalogs). Two tabs of one session share the drafts file, the last writer wins. A drop always goes to the main composer, not a side chat.
- **Size (release):** `app_bg.wasm` 34,074,946 B raw, **11,429,968 B gzip** (budget 12 MB; 10.56 MB at W5, and everything merged since then counts too). The folder with fonts and sounds is 11.97 MB gzip. About 0.6 MB is left for Block D: `wasm-opt -Oz` and Brotli are the next levers.
**Block D: the phone layout (2026-12-22, branch `feat/phone-layout`).** Below 720 points a window shows one screen at a time, in a page and in a desktop window alike; from 720 on nothing changed.
- **W13 the layout and the stack** (`layout.rs`). The width is measured once per frame (`measure`); views ask `compact()`, `touch()`, or the helpers without state (`narrow`, `tap`, `touch_or`, `fit`, `flow`, `hang`), never the width. **There is no stored route:** `screens()` reads the stack (list, chat, panel, file, terminal, page, detail, dialog) off what is open, so every existing way into a thread or page works narrow without knowing about it, and `go_up` closes the top. Do not add a second record of "where we are".
  A page writes that stack to the browser's history (`History::sync`, `page.rs`), one entry per screen, so Back, a phone's back gesture and the app's own Back are the same thing; a dialog is an entry too and closes as Escape closes it. `history.go` answers later: nothing is written until it has. Addresses: `#/thread/<id>`, `#/settings`, `#/pulls`, `#/usage`, `#/issues`, `#/workflows`.
  On a wide page Back closes a page such as Settings and nothing else.
- **W14 the compact shell** (`compact.rs`): the thread list with T3's tab bar and a "New thread" button under the thumb, a thread bar (title opens the menu; details; panels), details as a bottom sheet, panels, terminal and pages full screen, one terminal at a time, stacked diffs whatever the setting (`diff_mode`), the changed files' tree in place of the diff, settings as a list then a section, approvals with their answers along the card's foot. `theme::for_touch` gives fingers bigger text and kit controls; `tap(28.0)` is 28 with a mouse and 44 under a finger.
  The soft keyboard: browsers keep the page's size and shrink the visible part, so `page.rs` watches `visualViewport` and the root is padded by what is covered. The offline notice is a strip under the bar (`connection_ui::strip`), not a band over the text.
  A page no longer offers "Open in <editor>" or the network settings: both act on the host.
- **W15 touch and installing.** `terminal_keys.rs`: a canvas brings up no soft keyboard for a terminal, so a touch screen gets a line to type on (sent with Enter) under T3's keys row; Ctrl or Alt goes with the next key; Ctrl+C has a key of its own. Swipe left on a thread: Snooze and Settle (Wake, Un-settle on the shelves), a swipe over 60% of the row runs the first, with an Undo notice. Nothing that cannot be undone is on a swipe. It uses rune's `on_edge_drag` with a zone as wide as the row: only a first move to the left is a swipe, so the list still scrolls.
  Under a finger rows and tabs do not drag (they would swallow the scroll): their menus, on a long press, do the same.
  `manifest.webmanifest`, icons (from `packaging/make_icon.py`'s art) and a loader that reloads once when the build it asks for is gone.
- **Different from T3's mobile app, on purpose:** 600-720 points is compact too (T3 floats its sidebar over the page there); panels, git and files are reached through one button instead of header menus; the terminal takes lines, not single keys; no swipe settings, no drag to reorder, no app extensions (widgets, share sheet, live activities), no dictation in a page (W16); no floating browser player beside the chat (its tab is one step away); a wide touch screen (a tablet) keeps the desktop's small targets.
- **Testing it.** `OCHRE_UI_PHONE="touch insets=47,0,34,0 keyboard=336"` makes a headless window a phone. `dev/ui-scripts/run-narrow.sh` has the trees at 390x844, 844x390, 360x640 (German, dark) and 600x900 (a mouse), with baselines of its own (`baseline-narrow`, not committed). `dev/web/phone.mjs` is the smoke's phone: real touch events, Back, swipes, the keyboard (told to the page, Chromium has none), an approval, Stop, the terminal, the manifest.
- **Size (release):** `app_bg.wasm` 34,703,269 B raw, **11,650,554 B gzip** (budget 12 MB; the merged build without the phone layout is 11,597,785 B, so the layout is 0.05 MB). The folder with fonts, sounds and icons is 12.19 MB gzip.
- **Harness trees this changes:** none of the wide ones in what they show. `diff-turns@panel` and `diff-turns@scopes` hold the key of a scroller without a name, which rune makes from its line in `diff_view.rs`. A script that cannot run is only a `SKIP` in `run-all.sh`; in `run-narrow.sh` it fails the run.
- **Not built: W16** (dictation in a page, optional).

**A browser looks like its desktop (2026-12-25, branch `feat/browser-looks`).** `ochre_wire::looks` names, one by one, the settings that decide look and behaviour; a setting that is not named there never leaves the host for a client without admin rights. Such a client gets them as `Slices.looks` at connect and again on every settings change, and any session that may read gets them (with the picked themes) in the answer of `GET /api/auth/session`, so the first frame of a first visit is right. The desktop's values are the browser's defaults. An admin browser changes the shared settings, as before. A browser without admin rights keeps its changes for itself in `own-settings.json` (a page's private files, gone at sign-out): only values that differ from the desktop's are kept, a managed policy wins, the reset arrows go back to the desktop's value, and the note on top of Settings drops all of them. Panel sizes and dismissed host warnings (`Window` in the list) stay in each browser whatever its rights. Gaps: settings of a single project (`project_overrides`) are not sent without admin rights; favourites, voice, "Open in" and keybindings stay with the host; with two tabs of one browser the last one to write wins; a font that the browser's device lacks falls back.

**W17: release and docs (2026-12-24, branch `feat/pack`).** `packaging/package.ps1` builds the page into `<target>/ochre-web-release`
and stages it as `web/` beside the programs, for the zip and the MSI (`ochre.wxs`, `<Files>`; `-d Web=no` with `-NoWeb`). It
checks Git Bash, Python, the wasm target and the CLI version before the long native build. `release.yml` installs the target,
Python and the CLI of `Cargo.lock`'s version. Version skew: see ADR-034 item 3. The spike crate is gone. Windows paths are
removed from the wasm (`dev/web-build.sh`: the old remap used Git Bash's form of the home folder, which rustc never sees).
- **Unproven:** the workflow on a GitHub runner; installing, upgrading and removing the MSI (only its tables were read).


### 7.2 Pairing and sessions (done)
- **Store.** `ochre-engine/src/access.rs`, behind `Ochre::access()`; `<home>/auth.json` holds `grants` and `sessions` with SHA-256 hashes of
  the secret and the token, never the values; an unreadable file is moved to `auth.json.bad` and nobody is let in on it. `last_seen`
  reaches the disk at most once a minute per session. Spent and revoked records are dropped after 30 days. Tokens are `ochs_` plus 32
  random bytes; link secrets are 24 random bytes (192 bits).
- **Rules, each with a test** (`access.rs`, `ochre-host/src/auth_tests.rs`): links work once and for 10 minutes; unknown and expired look alike; pairing narrows
  and never widens, and a request with nothing in common fails without spending the link; only an `admin` creates links and only for scopes it
  holds; a session ends when revoked or after 30 idle days; revoke closes live sockets and refuses unspent tickets; revoke others keeps the
  caller; nothing under `/api/auth` or `/api/ws-ticket` answers without a credential (`/pair`, the page that exchanges a fragment secret, is open);
  the file holds no secrets; plain-HTTP pairing from other machines; the cookie flags; `access_*` wire methods need `admin`.
- **Principals.** The owner is `endpoint.json`'s token (all scopes, no session, cannot be revoked; the window, CLI and MCP use it). A paired session is
  its bearer token, or in a browser the cookie `ochre_session` with the page's key (see "Remote security" below). MCP at `/mcp` still takes only the owner token: sessions are for `/rpc` and `/api/auth`.
- **Transport rule.** `transport_allowed(peer, x-forwarded-proto, opted_in)`, on every `/api` route and `/rpc`: another machine is refused unless
  `ochre auth insecure on` (kept in `auth.json`); this machine, including a reverse proxy, is fine unless the proxy reports `http`.
- **UI.** `ochre-ui/src/access_ui.rs`: Network access row (disabled switch, "Limited to this machine."), Authorized clients card with links and sessions, Create
  pairing link dialog, the link dialog with a QR drawn from `qrcode` modules. The window calls `Ochre::access()` directly as the owner. Ten languages:
  six Ochre-only strings were machine translated (`.ochre.json`). Snapshots: `dev/ui-scripts/sharing-access.json` (page, dialog, link).
- **Not ported.** T3 Connect device approval (relay), DPoP-bound tokens, MCP OAuth sign-in and the "Use in another app" button (Ochre's MCP uses the owner token),
  the endpoint picker for the QR ("Reach this machine via", 7.5), network access and Tailscale switches (7.5), `t3code://pair` deep links, session
  renewal in place (a session lives while used), a Permissions fold listing what the current session can do. The CLI has no MCP tool for pairing on purpose:
  outside agents must not mint access (T3 keeps pairing human-only).

### 7.5 Reachability (done, branch `feat/reach`, 2026-12-11; ADR-032)
- **Where.** `ochre-engine/src/reach/` (`mod.rs` settings, status, routes, Tailscale supervisor; `tailscale.rs` CLI and Serve parsing; `cloudflared.rs`
  the connector supervisor; `interfaces.rs` which addresses are offerable), `ochre-host/src/network.rs` (the sockets), `/api/network` and the throttle in
  `ochre-host/src/{auth,throttle}.rs`, `ochre-ui/src/network_ui.rs`, `ochre/src/network_cli.rs`. Settings are `<home>/network.json`; the named tunnel's token is the
  secret `cloudflared-tunnel-token` (never in the file). Fakes: `ochre-fake-tailscale` and `ochre-fake-cloudflared` read their scenario from `<exe>.json` beside them.
- **Behaviour kept from T3.** Private IPv4 only, virtual and host-only adapters skipped (T3's name and MAC rules), both ends private; `tailscale serve --bg --https=PORT`, `--set-path=/ off`
  naming the path, HTTPS-capability check before serve, root holder none/ours/dead/other, repair every 30 s, a foreign route is left alone; cloudflared args, `--metrics 127.0.0.1:0`,
  `/ready` every 30 s, restart after 6 unready checks (doubling to 60), crash backoff 1 s to 60 s (reset after 30 s up), kill after 5 s, 3-minute registration timeout, `TUNNEL_TOKEN` in the environment, token redacted from logs.
- **Ochre's own.** Network access, Tailscale and the tunnel are independent switches that act at once (T3 restarts its backend). A named tunnel's hostname is read from the connector's `/config` (or typed). The host port is remembered in `network.json`
  so Tailscale and the tunnel keep working across restarts. Adapters are re-read every 15 s. The tunnel is also restarted when the adapter addresses change while it is unready.
- **Not ported, with reasons.** QUIC to HTTP/2 fallback and pinned relay-client install (T3's relay machinery; `cloudflared` is the user's own install). Cloud/VM detection (T3's service default listens everywhere; Ochre listens only when asked). IPv6 and the `--host` flag (private IPv4 is what T3 advertises). Desktop restart dialogs (nothing restarts). The environment map and route reordering UI of Settings > Environments (one environment). Hosted-app (`app.t3.codes`) pairing links (no hosted client). A polite SIGTERM before the kill is Unix only; on Windows the connector is terminated, and a connector dropped by a settings change is killed at once.
- **Windows Firewall.** Ochre adds no rule. The first time something listens on a private address Windows asks; see TESTING-LATER.

### Remote security (branch `fix/remote-security`, 2026-12-22; ADR-032's amendment has the rules)
**What changed for links and clients that exist.**
- A paired browser must pair again: its old cookie has no page key. Bearer tokens keep working.
- A LAN or plain HTTP Tailscale address answers only after `ochre auth insecure on`; until then no link is pointed at one.
- `folder_list` needs `operate` (was `files`): only "Add project" uses it, which needs it too. It refuses network folders for a paired session; the owner's window lists them.
- `endpoint_info` needs the owner (was `admin`): "Connect an agent" is empty in a paired window. The insecure switch is the owner's too (was `admin`).
- Without `admin`: Diagnostics shows program names, not command lines; the Tools page shows an MCP server's program or host only; a provider sign-in's link and terminal are hidden.
- `link_probe` says "missing" for a path outside the known folders, so such a link in a chat is not clickable in a remote window.
- A pull request page's host must be github.com, gitlab.com or a host some project is on.
- "Revoke others", and revoking one client that has `operate` or `admin`, cancels open pairing links: make the new phone's link after revoking the old one.
- MCP refuses a request with a foreign `Host` or a proxy header; `127.0.0.1`, `localhost` and `host.docker.internal` work. Webhooks (`/api/hooks/...`) still answer through a proxy.

**The page's key and Block C.** `/pair` leaves the key in this origin's `localStorage` (`ochre-page`), which other ports of the machine cannot read and a reload keeps. `ochre_ui::page_key_header` reads it for each
request (ticket, upload, download, sign-out); the loader does the same. It is never in an address, a log, the IndexedDB copy or the service worker's cache. A picture opens in a tab and any other attachment as a
download from bytes the page fetched itself, because a plain link cannot send the header; so no route takes the cookie alone. Signing out removes the key even when the host is away.

**Looked at and left.**
- `project_create` and the other `operate` methods take any path, shares included: `operate` types in terminals, so refusing there guards nothing, and projects under `\\wsl.localhost` need it.
- Claude Code still gets its MCP configuration on the command line. A file would put the keys on disk instead, and only this user and administrators can read either.
- After an `operate` or `admin` session was stolen, Revoke alone is not a full cleanup: it could have left a program behind on the PC.
- A page in Preview can still claim a key press it did not get (the web view's message channel is the page's too); it can only open and close Ochre's own panels with it.
- An unclean exit leaves the Serve route until the next start. A connection cap is per listener, so one device on the network can still use it up.
- The owner's port has no connection limits; it is loopback only.

### Left for Phase 7
- **7.1 rest (small).** The method table covers everything the window calls. Request keys and claiming the host roles again after a reconnect are built (2026-12-21, ADR-033 amendment).
- **7.3 follow-ups.** The remote-window gaps in the 7.3 section (attachments, the commit-link check, file probes in the link resolvers, skill descriptions, the folder browser: each needs a host method before a window on another machine is fully right), `publish_host`, blocking client calls with a bound, and the dictation engine behind a trait (or left out of the browser build).
- **7.4 browser and phone.** Done (ADR-034). Left: dictation in a page (W16), a CJK and emoji font, and the real-device checks in TESTING-LATER. The first plan was: split `ochre-ui` into a platform-free part and a native shell as ADR-031 says (the 7.3 section lists the wasm32 errors, grouped, as the starting point); `ochre-web` as a cdylib with a WebSocket transport (web-sys; `ochre-client` has the link and the supervisor but its `ws` feature is native-only), a `Platform` of its own (the stub is the skeleton), served as static files by the host; narrow layouts; a reconnect supervisor with one owner and an offline badge. Needs a browser with WebGPU or WebGL2 to test (TESTING-LATER).
- **7.5 reachability.** Done (ADR-032). T3 Connect's relay stays out.
- **Not ported, by decision:** T3 Connect, relay, guest links, app.t3.codes compatibility, peer links (ADR-020), SSH hosts and preview tunnels (deferred).

## Parity batch E: keybindings, settings, appearance (2026-12-10)

Closes the gaps of batch E of the T3-parity survey. Each item names what was built and what stays out.

- **Send shortcut and `composerRequiresModifier`.** `Settings.send_shortcut` (T3's `sendShortcut`: Enter, Ctrl+Enter for multiline prompts,
  Ctrl+Enter always) with the Settings > General row and T3's follow-up wording per mode. The key context has T3's `composerRequiresModifier`;
  `Resolved::shortcut_in` / `resolve` move the plain Mod+Enter send rules to Mod+Shift+Enter while Enter alone does not send
  (`composer.sendAlternate` / `sendBackground`), as T3's `shortcutForContext` does, and the Keybindings command picker lists both labels for
  the multiline mode. In the composer a plain Enter adds a line while the mode asks for a modifier.
- **`composer.increaseEffort` / `decreaseEffort`** (no default keys, as T3): `AppState::step_reasoning` walks the model's reasoning levels in
  catalog order, wraps, skips Ultracode/Ultrathink as landing places, starts from where a typed Ultrathink sits and refuses when the word is in
  the prompt body. **`rightPanel.toggleMaximized`**: `Files.maximized` hides the chat column and the panel fills the window beside the sidebar;
  a Maximize / Restore button sits in the panel header with the shortcut in its tooltip; a closed panel opens maximized (`maximize_next` for
  the launcher). It resets with the panel, like the other panel state. **`editor.openFavorite`** shows its shortcut beside the favorite in the
  Open in menu. Still unbound and doing nothing: `composer.cycleHost`.
- **Project action shortcuts from the Keybindings page.** A project row is editable (record a key, Save) and has Remove; both write the action's
  `keybinding` through `set_project_scripts`. The action's own dispatch (`action_shortcut`) now matches through the rules' key matcher, so a
  recorded `mod+shift+1` and a typed `!` agree. The `when` of a project row stays "Always" (the action stores a key only).
- **Theme editor.** Open VSX search in "Add a theme" (below). The panel resizes from a grip at its top-left corner (the panel is anchored to the
  bottom right, so the grip is on the opposite corner: dragging up and left grows it; 280 by 220 at least). The font rows have a chevron that
  opens a searchable list of the installed families (`fontique` through DirectWrite, listed once; no monospace check). Not done, with the reason:
  "Show where used" (T3 highlights the places a color role is used through CSS; rune has no way to tag where a color token lands), Mermaid's
  error text (rune's Mermaid view falls back to the code block and reports no error), and the "Linked issues" row item was already there
  (issues landed in batch "Issue trackers").
- **Open VSX.** `ochre-engine/src/themes/openvsx.rs`: search (sixteen hits looked at in parallel, eight kept: supported license, a theme
  contribution, a package under 20 MiB), install (manifest, `.vsix` under 20 MiB, SHA-256 against the registry's file, the ZIP directory read by
  hand with T3's limits: 5,000 entries, 100 MiB, ratio 200, no ZIP64, safe paths; `package.json` must name the same publisher, name, version and
  license; themes and their `include` chain parsed with the used workbench colors only; light and dark halves paired; ids `ovx-theme-<hash>` stay
  the same across updates), `Ochre::replace_theme_collection` (an update replaces the whole collection; a removed variant in use falls back to the
  default). Every address the registry answers with must be on the registry's origin. The base address is `OCHRE_OPEN_VSX_URL` (default
  `https://open-vsx.org`), so tests and snapshots talk to a local server. UI: `theme_search.rs` (350 ms debounce, Popular chips, sort, cards with
  the extension's icon, Install / Update, "Update the installed collection?" confirmation, the T3 toast after). No MCP tool or CLI (T3 has none).
- **Diagnostics.** The Resource monitor gets T3's CPU speed limit stat (the processors' power limit against their maximum, read with
  `CallNtPowerInformation` in the host power script; "Unknown" when Windows will not say; the thermal state is always unknown on Windows). A new
  Host & collection section shows the host state (power source, low power mode, **idle** after a minute without input anywhere on the machine,
  session, thermal: this is the system-wide idle signal; T3 uses it only here) and the sampler's health (status, collection time, restarts) with
  **Retry monitor** when the status needs it (`ProcessMonitor::health` / `retry`; a retry ends the old sampler thread and starts a new one).
  Not ported: Electron main process, sidecar, process scan counts and inaccessible counts (no sidecar), the reclaim "copy command" row (a
  remote machine's row; Ochre's one environment reclaims itself).
- **Provider updates for pnpm, bun, yarn and mise.** The launcher's path says which (`provider_updates::package_install_of`, T3's path rules): bun
  `~/.bun/bin`, pnpm's global folders, yarn's `global/node_modules`, mise's installs (not its Node) and shims. Updates run `bun i -g pkg@latest`,
  `pnpm add -g [--allow-build=pkg on pnpm 10.4+] pkg@latest`, `yarn global add pkg@latest`, `mise upgrade claude|codex`. The latest version comes
  from the registry for bun, pnpm and yarn, and from `mise latest <tool>` for mise (which honours its release-age settings). Not ported: T3's
  ownership probes (`mise ls`, `bun outdated`, `pnpm outdated` for the release-age rules), Volta, Homebrew, WinGet, Chocolatey. The provider
  environment hook `OCHRE_CLAUDE_INSTALL` also takes `bun|pnpm|yarn|mise`.
- **Usage chart screen-reader table.** An invisible, zero-size table under the chart (caption, hour or day, a column per provider, a total column,
  one row per period) for assistive technology; T3's strings.
- **SnapShots app icon.** `ochre_os::file_icon` (`SHGetFileInfoW`, large icon, alpha from the bitmap or its mask); the capture stores a 64 px PNG
  data URL as `appIconDataUrl` in the sidecar (T3's field) and the strip shows it (the first letter without one). The arrival animation stays out
  (a flying thumbnail is a continuous animation).
- **Workflows editor colours.** The Definitions field is a code field (`rune::text_input` with the file viewer's highlighter) in a bordered box.
  "Beside the run" panes stay out (a design question: T3's pane shows a thread; Ochre opens it in the chat).
- **Floating player and the chat column.** `lane_inset_beside_player` is T3's `chatBeside`: when the player sits right of the column and 640 points
  remain, the column moves left to clear it (`details_lane_inset` takes the player into account beside the details card); otherwise the player
  floats over it and keeps off the composer as before. Position and width after closing stay out of scope (see the preview browser notes).
- **Leftover reasons.** `composer.cycleHost` (nobody asked for it); T3's `isMonospaceFamily` check on font choices (needs font metrics
  rune does not give).

## Gaps batch F: providers (branch `gaps/f`, stacked on `gaps/g`, 2026-12-10)

Supersedes the "not ported" lists of Codex, Pi and ACP/Antigravity above for what it names.

**Codex** (`provider/codex.rs`, `codex_wire.rs`). A `collabAgentToolCall` that spawns an agent becomes a `spawn_agent` row and a provider subagent thread (`SessionOutput::Subagent`, keyed by the call's id; further receivers add their thread id): the child thread's items arrive on the parent's connection and are recorded in it, its `turn/completed` or the call's `agentsStates` close it. A turn Codex starts on its own (wake after a subagent or background command) becomes a turn of the thread without a message (`SessionOutput::WakeTurn`, `Command::BeginProviderTurn`; Before/After checkpoints as for any turn; a message sent meanwhile queues behind it). `item/commandExecution/outputDelta` streams to the open row (`SessionOutput::OutputDelta`, `Update::OutputDelta`; the window keeps the last 64 KiB per row, shown in the opened Bash row until it has its output). `imageGeneration` items are an `image_gen.imagegen` row with the saved path. The user's `model_reasoning_summary` (`config/read` before the thread opens) replaces `auto`. A skill typed with any currency sigil becomes `$name`. Codex before 0.171 gets the turn's additional context back through `thread/inject_items` after a compaction.
Text and guides: `textgen::generate_codex` is T3's `codex exec` runner (read-only sandbox, ephemeral, no plugins/hooks, the user's enabled MCP servers switched off through `codex mcp list --json`, strict output schema). The writer model (commits, PR text, titles, branch names, transcript cleanup; titles and branch names now follow it instead of always Claude Haiku) can be Claude, Codex, OpenCode or Pi (`textgen::generate_by`). Review guides: Settings > Commits & pull requests > Review guide model lists Claude Code and Codex models (`review_guide_provider`); Codex runs `generate_codex` in the scratch checkout. `ochre triage --agent codex` and `OCHRE_CODEX_BIN`.
**Pi.** Editor dialogs prefill their answer field (`Question.initial_answer`, seeded into the window's answer edit); dialogs with a `timeout` are cancelled when it passes and the card closes as declined; Usage reads the `--session-dir` of the Pi provider's launch arguments and the provider's environment folder besides Pi's own; Pi writes text (`pi_wire::generate_text`: ephemeral, no extensions, no tools).
**ACP.** `plan` updates and Antigravity's `update_steps` calls are one `update_plan` row per turn; `usage_update` fills the context meter, and GLM's and Antigravity's prompt `usage` too (`Flavor::Glm`); Mistral Vibe (`Flavor::Vibe`): `_session/retrying` is a notice, code -31001 a usage limit; Devin's client terminals (`acp_terminals.rs`: create/output/wait_for_exit/kill/release, shell source through bash else cmd, embedded in tool rows); Antigravity: `fs/read_text_file` inside the folder and attachments (`acp_extras.rs`), image/audio/PDF/text prompt blocks by the agent's `promptCapabilities`, the install refuses under 1280 MiB free, and typing `/logout` in its composer signs out (UI only, so an agent's message never does).

**Not ported, and why.** Codex: requests (approvals, questions) a subagent thread makes are refused as before (they arrive for a thread the session did not open); a subagent that outlives the parent's turn stops recording when the turn ends; `thread-source` for `codex exec`, model fallback by family, image attachments and launch args for `codex exec`; generated images are not appended to the reply as Markdown (the app does not draw local Markdown images); async `agentMessage` delivery. Live output is not pushed to remote clients (they get the output when the command ends). Antigravity: client-read repair of tool rows, subagent child work, post-settle replies. Devin terminal ids are not shared with the user's terminal panes. Pi: a Pi-native wake. "Allow for session / always" was left to the approvals batch.
The Pi test that read the shared catalog no longer races Claude's probe (its Claude binary is absent).

## Muse Code and the Cursor decision (main, 2026-12-11)

Built without a Muse install or a Meta account, against `ochre-fake-muse` (a scripted `muse serve`; its header lists the prompts).
Ported from `packages/provider-muse` (`adapter.ts`, `sdk.ts`, `protocol.ts`, `itemPresentation.ts`, `modelCatalog.ts`, `status.ts`,
`usage.ts`, `usageLimits.ts`, `maintenance.ts`, `textGeneration.ts`), Meta's MIT `@muse-code/sdk` transport (`connection.js`, `spawn.js`,
`msp.d.ts`) and `docs/user/providers-muse.md`; frame shapes were read from T3's recorded transcripts under
`apps/server/src/orchestration-v2/testkit/fixtures/muse_*`. Nothing here has run against real Muse output: TESTING-LATER lists what to try.

**Built.** `provider/muse_wire.rs` (launch, connection, catalog, approvals, tool rows, usage, versions, one-shot runs) and
`provider/muse.rs` (translator and session loop, one `muse serve` per thread), `bin/ochre-fake-muse.rs`, `tests/muse.rs`.
- Launch: `muse [launch args] serve --trust-workspace` (`--disable-sandbox` in Full access; read-only hosts for probes and text:
  `--disable-shell --disable-write`, `--no-session-log` unless the run needs the log). Frames are NDJSON JSON-RPC 2.0 (10 MiB limit);
  `initialize` (client `ochre`, requests `sessionMcp`) then `initialized`, `model/list`, then `session/start` or `session/resume`. Every
  command carries a client UUIDv7 `commandId`; a `turn/start` refused as `overloaded` or `backpressured` is sent again, same id, up to
  three times. The inherited `META_API_KEY` is dropped (a provider environment setting wins), `MUSE_NO_AUTO_UPDATE=1`, a Windows `.cmd`
  or `.bat` launcher runs under `cmd.exe /d /c` (T3's quoting), workspace roots are canonical (verbatim `\\?\` for turns on Windows).
  Shutdown closes stdin, waits ten seconds, then ends the process tree.
- Sessions: Ochre mints the session UUIDv7 and records it as the thread's provider session; a new process resumes it
  (`session/resume` with `excludeItems`, then `session/setApprovalMode`); a session Muse no longer has fails the turn with "gone" and the
  next message starts fresh with the conversation handed over. Fork and rewind are handoffs of the kept conversation, as in T3 (Muse
  rejects completed-turn forks).
- Turns: the model is set (`session/setModel`) when it differs, then `turn/start` with a `<runtime_info>` part (Ochre's instructions when
  its MCP server runs, the other folders, MCP app notes), the message, images as `base64Data`, `displayText`, `workspaceRoots`,
  `ifBusy: "queue"` and the effort (the model's own default, or the user's pick when the model offers it). Ochre's MCP server is passed as
  an optional `streamableHttp` session server named `ochre` (a Muse without `sessionMcp` fails the open with T3's message).
  Steer is `turn/steer` (with `expectedTurnId`), Stop is `turn/interrupt` (joined turns first; no confirmation in 30 s ends the turn as
  interrupted and restarts the process next time), `/compact` is `session/compact` (the compaction item ends the turn; a `noop` fails it
  with Muse's reason; stopping a compaction ends the process, as T3 does).
- Items: agent messages (streamed), reasoning, tool calls as Bash / Edit / Write / WebSearch / WebFetch rows or the tool's own name
  (shell output streams into the row), the todo list as an `update_plan` row, compaction, workflows as one `Workflow` row listing their
  agents, subagents as provider subagent threads (prompt and result; Muse 1.4 cannot read a child session), retries as one notice per chain
  ("Retrying", then "Retried"). A turn Muse starts by itself (a subagent or workflow finished) becomes a turn without a message.
- Cards: approvals show as Bash / Read / Edit / Write / WebFetch cards; Allow, Allow for the session (offered when Muse offers a
  session-scoped choice: `approvedForSession` or a session policy amendment, `RequestKind::ToolApproval.session_grant`) and Deny map to the
  plainest matching choice; a shell approval has no `denied`, so a Deny is its `abort`, carrying the user's words as `feedback` when the
  choice takes it. A workflow child's approval (`subagentOrigin`) is shown on the current turn and answered for the user in Full access (Muse
  does not carry `allowAll` to children). Muse's questions become question cards (single or multiple choice; answers go by label, anything
  else as a note or free text, 500 characters at most).
- Models: `model/list` (a read-only host, also the status check) as the picker catalog: names as T3 labels them (`muse-spark-1.3` reads
  "Muse Spark 1.3"), Reasoning from each model's `variants` (T3's fallback of low to max, default high, when it reports none), the default
  model marked. Welcome signs in with `muse login` in its terminal when the catalog is empty (T3 has no Muse onboarding; Muse has no
  installer here, so a missing Muse shows "Not installed" and the Providers page). Settings: the ordinary provider rows plus a
  `META_API_KEY` hint; `OCHRE_MUSE_BIN` overrides the binary.
- Usage: the Usage page reads `<museHome>/sessions/**/session.jsonl` (`model_completed` and `automated_review_completed` events, T3's cache
  and reasoning subset rules, deduplicated by the source run record). `museHome` is what a read-only host reports at `initialize`, asked
  once per binary and remembered. Muse's account-wide `usage/changed` fills the Session and Weekly windows (plan = its tier) while a session
  runs and is kept between runs; a usage-limit failure (`error.quota`, or a 429 whose text says quota) records the reset (an exhausted window,
  the quota's time, or "resets at <time>") and the "Muse Code" label.
- Text: `textgen::Writer::Muse` is T3's `MuseTextGeneration`: a read-only host in an empty folder, `approvalMode: denyUnmatched`, the catalog
  default model at low effort, the last agent message as the answer; commits, PR text, titles and branch names can use it (Settings >
  Commits & pull requests lists Muse's models). T3 has no Muse review guide, so none is offered.
- Updates: T3's channel check (`https://api.meta.ai/muse-code/channels/<MUSE_CHANNEL>`, stable by default; `OCHRE_MUSE_LATEST_URL` in the
  provider environment overrides it) with T3's revision-aware comparison; the update runs `mise upgrade muse` for a mise install, or Meta's
  launcher itself with its synchronous-refresh environment (`MUSE_SYNC_UPDATE=1`, `MUSE_NO_AUTO_UPDATE=0`, `MUSE_UPDATE_INTERVAL_SECONDS=0`);
  never on Windows and for any other install: the Providers row then says an update is available and offers no button (`Update.command` empty).
  Untested against Meta's channel (TESTING-LATER).
- Policy, CLI and MCP: `driver_of(Muse)` is T3's `muse`; `--provider muse` and the MCP tools' `provider: "muse"`; a prompt link's
  `provider=muse`; the picker and Usage show T3's Muse mark.

**Not ported, and why**
- Custom model ids ("add an allowed ID under Custom models") and several Muse instances: Ochre's built-in providers have neither (only
  added ACP agents have custom models); the catalog's models and one install.
- User MCP servers: only Ochre's own server is passed, as T3 does.
- Child session items: Muse cannot read them (T3 too); a workflow's agents are lines in its row rather than T3's nested subagent rows.
- A subagent that outlives the turn that spawned it: T3 keeps the host and the child's row running (`hasPendingBackgroundWork`); here it
  stops recording when its parent turn ends (as Codex's). A turn Muse starts by itself begins at once; T3 holds it until a continuation
  request dispatches.
- Per-turn token usage on the turn (`turnTokenUsage`): Ochre keeps only the context meter (`session/contextUsage`).
- "Always allow" (`localPersistent`): not ported for any provider (see the Codex notes).
- The Context window switch (`reportsContextWindow`): Ochre always shows the meter. Accept edits and Plan modes: Muse has neither, as T3.
- Muse goals: T3's adapter maps none.

**Cursor (decided, not built).** There was no Cursor CLI to test with, so no adapter was written
blind. T3's Cursor provider drives Cursor's proprietary `@cursor/sdk` in-process in its Node server; Ochre will not take that: the SDK's
licence is proprietary (not redistributable in an MIT repository) and it is a Node harness, not a protocol Ochre could speak from Rust. The
route left open is Cursor's own CLI: if `cursor-agent` (or `agent`) offers a headless stream-json mode (`--print --output-format
stream-json` style), a native adapter can be modelled on `provider/claude.rs` with a fake test double, as the Claude stream-json adapter is.
TESTING-LATER has the next step: install the CLI, read `--help`, record a session, then build. Until then Cursor stays out of
`ProviderKind` (`policy::KNOWN_DRIVERS` still parses a T3 policy that names it).
## Parity batch C (branch gaps/c, stacked on gaps/b)

Ported:
- PR tools: `conversation.truncated` also when the comment reader stops at its 500-comment cap (`Gh::remarks_capped`); checks are kept per workflow and name (newest wins, an unfinished run outranks finished ones, a name two workflows share reads `workflow / name`; workflow names come from `actions/runs`), commit statuses carry their `description`; viewer-permission pre-checks with T3's refusal wording for labels (triage), reviewers, ready/draft, close/reopen and merge (`Gh::require_access`; permissions the host does not report count as enough); reviewer names matched case-insensitively to collaborators and `org/team` slugs (the page picker lists teams too).
- Timeline row labels for the PR, CI and issue tools (`ochre-ui/src/tool_sentences.rs`, T3's `t3McpToolPresentation` and sentence table, including "Linked PR #12", failed rows, and the outcome label of an existing pull request or a queued merge). The group summary clauses (`summarizeT3ToolCalls`) are not ported: a group of such calls still reads "Used N tools".
- Workflows: `issues.*` go through the issue tracker layer (GitHub, Linear, Jira; rows and reads are the tracker's neutral values in camelCase, `state` is `{category, name}` as in T3, `setState` takes a state name from `states`, `open`/`closed` still work); `pullRequests.act` also does enable-auto-merge, disable-auto-merge, delete-branch, revert and approve-workflows.
- Issues: GitHub reactions on the issue and its comments (`reactionGroups`, add/remove through the service, comment ids are node ids checked to belong to the issue; UI reuses the PR reaction bar); the assignee picker's "Search people…" dialog for trackers that search (Enter runs the search); the Jira writer turns top-level Markdown tables into table nodes.
- A thread's "pull-requests" surface: the Linked items tab (palette "Show linked items") with the issue and pull request rows and the counts footer.
- Worktree setup card: Init submodules, Run setup script and Start agent stages, per-stage and total elapsed times, a Details toggle (branch, base, path, setup command), failed/cancelled headers with the error, Cancel and Work locally on the draft's launch (the worktree a cancelled launch made is removed), and the card for any launch (MCP, CLI, UI) on the thread's view while it runs or after it failed (`Ochre::worktree_setup_of`).

Not ported, with reasons:
- PR `visibility`: GitHub has no private pull requests (T3 sends it only for hosts that do).
- Preview browser catching plain top-level navigations to PR links: T3's guest webContents has no will-navigate handler; the coordinator handles only OS-delivered links and the main window, so Ochre already matches.
- Issue templates (`listTemplates`): Ochre has no new-issue form; agents write their own bodies.
- Linked items tab: no checks/review/diff-stat signals, stack depth, speed actions, link source tooltips or "Link pull request" dialog (Ochre's link keeps only state and title).
- Setup card: no spinner/shimmer (nothing repaints continuously); Cancel and Work locally only before the thread exists (a script that waits is stopped by closing its terminal); the finished summary row is not kept in the timeline; a task folder's worktrees cannot be cancelled once made; `worktreeSubmodules` is read from `t3.json` only (no Settings switch).
- Reactions on Linear and Jira (T3 has them on GitHub only).

## Group summaries for the pull request, CI and issue tools
The timeline's grouped tool summary words T3's pull request, CI and issue tools per tool, as
`summarizeT3ToolCalls` does ("Opened 1 pull request, found 1 open", "Tried to merge 2 pull
requests"), in `tool_sentences.rs` (`summary_action`, `summarize`) used by `work_log::summary`. The
pull request icon (rows and groups) follows T3's. The tools are recognised as Claude's
`mcp__server__tool`, Codex's `server.tool` and a bare name (Muse, Pi), so every provider shares the
machinery. Not ported: T3's summary clauses for its other MCP tools (threads, queues, projects,
schedules, themes...) because Ochre does not expose those as tools of that shape; they read as
"Used N tools".

## Chat audit fixes (batches 1 to 4 of the chat audit)
Done (new modules `message_actions.rs`, `code_block.rs`, `chat_links.rs`, `composer_extras.rs`, `provider_banner.rs`, `branch_banner.rs`):
- Batch 1: Copy message (user rows after Edit from here, T3's order; assistant rows only on the last reply of a turn), Fork from this response and Reply to this response on finished assistant replies, the composer's "Replying to" banner with Cancel reply (the reference chip is put at the start of the message when it is sent), user messages drawn as Markdown with T3's fold (clips at 176 points, folds only when the body is twice as tall, "Show full message" / "Show less", opened by Find), the Steer marker (a message that joined a running turn), "(empty response)".
- Batch 2: code blocks have a header with the language, Wrap lines / Disable line wrap per block, Run in terminal (finished single-line shell fences without hidden characters) and Copy code; file links (and inline code naming a file that exists) are chips with a path tooltip, `:line` and `#L12C3` positions, a plain click opens the Files tab, Ctrl or Cmd opens the favorite editor, right-click shows T3's menu (Open in {editor}, Open in integrated browser for html and svg, Reveal, Copy relative path, Copy full path); web links get T3's menu (Open in integrated browser, Open in system browser, Copy Link).
- Batch 3: Scroll to end (with the queued count), provider status banner (unauthenticated, not installed, unhealthy; Open provider setup, Refresh, dismissed for the session), Branch changed banner with Restore branch (Ochre now remembers the branch each local thread last ran on, `thread-branches.json`), "Provider process is gone" under a pending approval, "Open chat" on a row whose tool made a thread (`thread_launch`).
- Item 14: the plan card's menu has Save to workspace (T3's dialog, folders made, toast "Plan saved to workspace"; `workspace::create_file`).
- `t3-thread://<id>` and `t3-thread://v2/<environment>/<id>` links in messages open the thread (as a thread chip does); a reply's thread link is labelled with the thread's title. A user message keeps the address as its label.
- Batch 4: `#` pull request menu (searches the project's repository; a chip that sends `[#n title](url)`), dropped, pasted or picked folders as `@folder` chips and the attach menu "Files..." / "Folder...", model favorites (star, Favorites tab in the rail, "No favorites yet", "Show less"), the queued row's "Editing in the composer" state with Cancel and T3's tooltips with shortcut hints, the 120,000-character check with T3's alert.

Skipped, with reasons:
- Item 10, table copy menu: rune at the pinned revision has no table hook (only styling); a copy control would need a rune change or splitting a message into pieces, which breaks selection and Find across them.
- Item 13, richer lightbox (zoom, Draw on image, media paging): not started (a feature of its own); left for a follow-up.
- Item 15, details and task lists: not checked in rune; left.
- Item 17, Stopping state and Force stop: Ochre's Stop ends the turn in its record at once (the decider's `Interrupt`) and interrupts the provider in the background, so there is no "provider has not confirmed" state to show. A hung provider is released by `Ochre::disconnect_session` (T3's Disconnect agent session), which only the subagent controls use; a "Restart agent session" action in the thread menu and palette belongs to batch 6.
- Item 7 "waiting to be read" and "Originally queued, then promoted": Ochre does not record when an agent reads a steer or how it got there; only "Steer" and "Steered the active turn" show. (Since V5 a steer the turn ended on unread says "Cancelled".)
- Item 19, the "known to be broken" / "unsupported" version advisories: Ochre has no compatibility advisory data.
- Items 21 and 23: approval details are shown whole (nothing is clipped) and a command's output is kept whole, so T3's "Scroll to read all of it" and "Earlier output not shown" have no counterpart.
- Item 28, code blocks in the composer: needs a rune capability (rich blocks in the editor).
- Item 29, Expand composer and the collapsed prompt preview: T3 shows them only in its mobile-width layout.
- Item 30, attachment state chips: Ochre saves attachments as they are added and keeps them with the draft, so there is no "not saved with this draft" state to flag.
- The copy button's clipboard flavour for context chips (`COMPOSER_CONTEXT_CLIPBOARD_MIME`) and the Favorites section inside a provider's list (the Favorites tab is there).


## Chat audit fixes 2 (batches 5 to 7 of the chat audit, branch gaps/chat2, 2026-12-11)
Done (new modules `thread_find.rs`, `thread_menu.rs`, `thread_select.rs`, `scope_picker.rs`, `link_pr_ui.rs`, `details_blocks.rs`):
- Item 33 and 43, message search: the sidebar's and the palette's search also run the engine's `thread_search::search_in` off the UI thread
  (`Incoming::MessageHits`, answers kept per scope and words). A hit shows "You:" / "Agent:" and the text around the words, found words in
  bold; sidebar rows whose title does not hold the words say which field does ("Branch:", "Project:"); "Searching thread messages..." while
  waiting. The sidebar also matches branches now.
- Item 34, thread menu: Mark unread (only for an idle thread with a run that finished), New thread on {branch} (a draft that works in
  that worktree), Copy > Thread (copies `t3-thread://<id>`), Project settings, and the "Archive confirmation" setting
  (`confirm_thread_archive`, off by default, T3's) with its dialog.
- Item 32, multi-select: Ctrl/Cmd+click toggles (the open thread joins the first pick), Shift+click selects a range from the anchor, Esc
  clears; right-click on a selected row opens the bulk menu (Unpin (n), Settle (n), Snooze (n) with presets, Indefinitely and Custom,
  Regenerate titles (n), Mark unread (n), Delete (n) with its confirmation).
- Item 38, project scope: any number of projects (`AppState::project_scope` is a list). A custom picker with a search field, "All
  projects", "Add project", a check on the chosen ones; click picks one, Shift+click or Shift+Enter toggles and stays open; right-click on
  a project offers Pin and Project settings; the button shows the project's icon (two when several) and "Projects: A, B". Picking
  "Filter by {project}" from a thread menu works as before.
- Item 35, unsent drafts: a project's saved composer text is listed above the threads (pen, project, first line, Discard draft on hover);
  a press opens that project's draft.
- Item 36 (part): the "Woke" status is a button that dismisses it. Item 37: dropping folders on the sidebar adds projects ("Drop folders
  to add projects"; files get T3's "Only folders can be added as projects" toast). Item 40: Shift+click on New thread starts a thread in
  the current project, a single scoped project is used without Shift, and the tooltip says so.
- Item 41/42/44, palette: Find in current thread, Link pull request to thread (T3's dialog; `resolve_pull_request` now takes a bare number
  for the thread's own repository), Restart agent session (`Ochre::disconnect_session`, toast "Agent session will restart"), a row per
  Settings page while searching, and "No matching actions." in the action-only sub-views.
- Item 45/46, thread details: items "Agent tasks" (off by default; the latest `update_plan` or `TodoWrite` list, the current step or all
  of them, n/m, expand/collapse), "Changes" (the card's Changes row, separate from Git actions) and "Automations" (the scheduled tasks
  bound to the thread: Edit, Run now, Pause/Resume, Manage scheduled tasks).

Skipped, with reasons:
- Item 17, Stopping state and Force stop: unchanged from batches 1 to 4 (Ochre's Stop ends the turn in its record at once, so there is no
  "provider has not confirmed" state). "Restart agent session" in the palette and the existing Disconnect agent session cover a hung agent.
- Item 39, dragging a thread onto the composer as a context chip: not started (the `@` thread mention covers the use).
- Item 36 rest: "Regenerating title" shimmer (Ochre does not keep a title-regeneration state) and "Waiting to sync" (no sync state).
- Item 42 rest: every individual setting as a palette row needs a settings index; only the pages are listed.
- Item 41 "Use T3 Code in another app (MCP)": Ochre's MCP page is Settings > Connections, reachable from the new page rows.
- Item 44 "Searching workspace skills...": Ochre's `$` skill menu loads at once.
- Item 47 (Signed-in accounts): needs T3 accounts, out of scope. Item 48 (Verify Google account, Retry on usage-limit rows), 49
  (screen reader announcer) and 50 (right panel tab overflow arrows, Mute tab): not started.
- Smaller gaps: the project scope is not kept across restarts; draft rows carry text only and are
  not ordered by recency; "New thread on {branch}" is offered for worktree threads only (a local thread's branch is not kept in the
  thread); a drag of selected rows is not supported; palette message hits have no Branch/Project hint line.


## MCP audit fixes (branch gaps/mcp, 2026-12-11)

The audit compared `apps/server/src/mcp/**` with `ochre-mcp`. Ochre keeps unprefixed names and snake_case fields; everything
else follows T3 (schemas, limits, texts, annotations). Tool results speak in T3's "runs" as Ochre turns: `run_id` is a turn id.

Done:
- `thread_wait`: `run_id`, `timeout_ms` (default 30000, clamped to 45000), `until_delegated_work_settled`, `until_output`;
  result `thread_id`, `run_id`, `status`, `timed_out`, `next` (a running task of the caller's, no pending question), `result_run`,
  `output`, and Ochre's `activity` and `pending_requests` (the CLI follows `activity`). The CLI waits in 45 s calls.
  Engine: `thread_run.rs` (`wait_run`).
- `thread_send`: `message` (max 120000), `mode` auto|queue|steer|restart, `fresh_context`, `client_request_id`, T3's text; result
  `thread_id`, `link`, `message_id`, `run_id`, `task_id` (a send to a delegated child restarts that task and re-arms its wake),
  `status`, `delivery` started|queued|steered|restarted. `client_request_id` replays the first result for the last 512 keys until Ochre
  restarts (T3 derives durable command ids from it).
- `thread_read`: `view`, `after_position`/`before_position`, `limit` (clamped 100, default 10), `run_limit`, `max_chars_per_item`
  (clamped), result `thread`, `recent_runs`, `items` (with `position`), `next_position`, `has_more`, `earlier_position`. Reading a
  delegated child's final result marks it delivered. Not read-only in the hints, as T3's.
- `thread_launch` (T3's shape): `title` required, `generate_title`, `model_selection`, `runtime_mode` + `interaction_mode` (Ochre's
  plan mode is the interaction mode; `permission_mode` is gone from the tools), `workspace_strategy` (worktree | existing_worktree |
  root, with `repositories`), `message`, `attachments`, `output_schema`, `client_request_id`; a thread inherits its caller's project,
  model and modes. Result `thread_id`, `link`, `project_id`, `model_selection`, `run_id`, `status`. `delegate_task` takes
  `runtime_mode`/`interaction_mode` (with `inherit`), `target.provider_instance`, and clamps `timeout_ms` to 45 s.
- New tools: `create_threads` (1-20, in the caller's checkout, all or none), `send_to_user` (the timeline shows its result as the
  agent's own Markdown, also for an imported T3 thread's `sentMessage`), `background_wait` (Claude Code threads: the turn stays open
  across Claude's `result` until the awaited tasks report finished, `task_started`/`task_notification`), `environment_preferences_update`.
  Hidden from outside clients: `create_threads`, `send_to_user`, `background_wait`, `worktree_status`.
- `thread_interrupt`: `run_id`, `reason`, `stop`, `client_request_id`. Without `stop` only the run stops and the queue goes on
  (`Command::InterruptRun`); with it the Stop button's meaning plus the thread's PR watches end and its delegates stop
  (`Command::Stop`, `stop_thread`). `task_cancel` takes `reason` and does the same for the task's thread; `task_status` says
  `waiting_for_children` and `has_pending_child_runs`; a task whose delegates still work is not delivered yet.
- `queue`: `edit` (max 100000; Ochre inlines attachments in the text, so an edit replaces them), `reorder` (`before_run_id` or null),
  `queued_run_id`; the queue order is `Turn.queue_order`.
- Tool annotations: T3's title/readOnly/destructive/idempotent/openWorld per tool (`hints` in `tools.rs`); unset hints take Effect's
  defaults as T3 does.
- `project_update`: `workspace_root`, `default_model_selection` (provider and model; a project's options are not kept),
  `auto_pull`, `default_thread_env_mode`; the last three are project overrides (`ProjectOverrides`). New settings:
  `default_thread_env_mode` (the new-thread draft starts in a worktree when it says so) and `auto_pull` (after a remote status read a
  default branch that is only behind, with a clean tree, is fast-forwarded: `auto_pull.rs`). `project_list` pages; `theme_set` and the
  preferences tool need a full-access thread.
- Texts: thread/orchestration instructions follow T3's (worktree base guidance, "mention a thread by its link", Workflow only when
  asked, the Monitor/ScheduleWakeup polling ban, native subagent text with Codex, the browser section when the thread has the browser
  tools); ACP agents get the Plan/Default interaction mode text with their prompt (and again when it changes), so Plan is now offered
  for ACP agents; Claude's system prompt gets `<runtime_info>`, `send_to_user` and `background_wait` guidance.
- Drift: `thread_update` is rename|regenerate_title, `thread_shelve` needs `snoozed_until` for snooze (no `until`, no `wake`),
  `thread_fork` needs `action`, `thread_configure` takes `model_selection` and reports `runtime_mode`/`interaction_mode`,
  `thread_search` and `thread_list` give `current_thread_id`, `link` and `all_projects`, `mcp_server_update` has T3's server shape.
- Thread links are `ochre-thread://<thread id>` (`ochre_wire::thread_link`); `t3-thread://` is still read, for imported text and older threads. Tools hand the link out in `<...>`, as T3 does, so an agent that repeats it gets a chip; one written without the brackets becomes a chip too, except in code.

Not done, with reasons:
- Clickable thread links in the timeline and a Settings control for `default_thread_env_mode`/`auto_pull`: UI, owned by the chat UI work.
  The tools and settings are in place.
- `t3_pending_request` `read` and its approval wording: Ochre's `request_list`/`request_respond` list approvals for outside clients
  by design (agents cannot answer approvals; that is enforced).
- `t3_thread_list` per-thread `pullRequests`, `pendingBackgroundTasks`, `blockedOnThreadWait`: not reported. The background tasks are known since `fix/chat` (`ThreadTrack::background`); the others are no state of a thread.
- `orchestrator_capabilities` `features`/`constraints`/`omittedModels` fields, `include_matching_remote_refs` on `git_refs`, the ACP
  deferred `tool_call` proxy and the "reminder" alias of `tool_search`: not needed by Ochre's agents.
- `t3_thread_send_attachments`/`prepare_upload`/`discard`: `thread_send.attachments` takes paths or base64 directly (by design).
- A turn that Claude Code ends while background tasks are awaited is held open; a thread the user never stops stays Working until the
  task reports, the user presses Stop, or the session exits.

## Settings audit fixes (branch gaps/settings, stacked on gaps/mcp)

**DEFAULT PERMISSION MODE IS NOW FULL ACCESS (T3's `defaultRuntimeMode`).** No ADR records Supervised as a deliberate default, and the
rule is to match T3. Settings files already saved keep their stored value (settings.json is written whole); only new homes change. An
agent that lacks full access starts Supervised. Revert with one line in `Settings::default` if wanted.

Done (T3 strings throughout; Ochre-only ones are machine translated):
- General: default model picker (agent, model, effort; `default_effort`), fallback model (`Ochre::new_thread_model`, used when the
  default agent's limit window is used up or a thread stopped at a limit), Permissions, Workspace (`default_thread_env_mode`, project
  override), Sidebar (project order via `AppState::sort_projects`, Working section switch via `shelf::set_working_shelf`),
  Confirmations (unpin and archive dialogs in `settings_dialogs.rs`, quit shortcut Ctrl+Q: direct/hold/double press with T3's hint pill).
- Chat: Composer (rich text, skills in the slash menu), Follow-ups, Activity, Screen reader (announcements by level and the window
  title, `a11y_ui.rs`; the window title is now `project / thread` as T3's).
- Rich text composer: Markdown stays visible and is drawn as marks (`md_marks.rs`); T3 hides the markers (Tiptap WYSIWYG). Deliberate:
  the composer's text is the Markdown that is sent.
- Threads: New projects (base folder opens the add-project browser; ghq clone layout in `clone_layout.rs`), Snooze options editor
  (`snooze_ui.rs`, feeds the snooze menus; rows keep typed order, the menu sorts), usage limits, Text generation model (also text
  generators) and Response streaming (`assistant_streaming.rs`, T3's paragraph boundaries plus the 800 ms idle flush).
- Diffs: diff colors, default file state, proactive panels (`proactive_ui.rs`). Source control: Repositories (automatic pull, remove
  agent credits, default merge method; `merge_message.rs` is T3's `removeAgentCredits`; stack merges are not cleaned, as T3 says),
  source control hosts (`scm_hosts.rs`: accounts from `gh auth status`, switch account, saved token per host used by `gh`, rescan,
  "offer when publishing"). Maintenance: continue threads after restarts.
- Providers: per-provider Models (favorites, hidden, custom; `models_for` applies them, `models_unfiltered` for Settings), instance rows
  (display name, accent, usage access, variables with sensitive values kept in the secret store or read from a secret provider),
  Text generators (`text_generators.rs`, OpenAI-compatible and Anthropic over HTTP, keys in the secret store).
- Secrets page (1Password `op://`, hidden unless `OCHRE_FEATURE_FLAGS=secretProviders`; `secret_providers.rs`): built, untested.
- Archive page, About > Legal > Open source licenses (`dev/licenses/generate.py` writes `crates/ochre-ui/assets/third-party-licenses.json`
  from Cargo's registry plus T3's MIT notice and the toolkit's asset notices; rerun it after dependency changes).
- Health check interval: already Background activity's "Provider health interval".

Not done, with reasons:
- Update track / Check for Updates: Ochre ships zip/MSI with no update channel to point at.
- Privacy policy row: T3 links its own hosted policy; Ochre has no telemetry and no policy page.
- Devices page: iOS/Android simulator control only.
- Multi-instance providers (add provider instance wizard, delete instance): the engine keys providers by agent kind; use the config-dir
  variable for a second account. Model "move up/down" ordering: favorites cover it. GitLab/Bitbucket/Azure hosts: no longer Coming Soon (see the next paragraph).
- Guest links, agent feedback, fast worktree checkout: sharing/telemetry/macOS only.
- Per-project override of the model effort is stored beside the model; `fallback_model` is global as in T3.

## Merge of reach, MCP audit and settings audit onto main
- Settings > Models stars and the model picker's stars are one list (`favorite_models`; `ModelPrefs` no longer has `favorites`).
- A `send_to_user` message is an assistant message in the timeline: it stays out of the work group and the "Worked for" fold, shows in Zen mode, takes thread-title links, and its reply button quotes it.
- Code block "Run in terminal" shows for a closed shell fence of any length; a fence the text leaves open (the fake provider's echo appends text after the closing fence) has none, as in T3.

## Other source-control hosts (branches `feat/forges` then `feat/forges2`, stacked on `gaps/c`, 2026-12-11)

The port of T3's `packages/source-control-*`. Part 1 (`feat/forges`): the seam, host detection, GitHub Enterprise and GitLab.
Part 2 (`feat/forges2`, below under "Part 2"): Forgejo/Gitea, Azure DevOps, Bitbucket Cloud, GitCafe, Cursor Origin, TanStack Source,
the Forgejo and Azure trackers, GitLab publish and per-surface wording.

**Built.**
- `ochre-engine/src/forge/`: the `Forge` trait (T3's `PullRequestProvider`: every operation the page, tools, git actions and watch call, with default
  "does not support this" bodies for optional ones), `Capabilities` per host (T3's flags: merge methods, ready/draft, update-branch merge vs rebase,
  auto-merge, revert, delete-branch, approve-workflows, reactions, range comments, request-changes, stacks, viewed files host vs environment),
  `ForgeErrorReason` (T3's six reasons, classified from the text a CLI printed; trait methods still answer `String` messages so the GitHub paths
  did not change), `GitHubForge` (a wrapper of `Gh`, unchanged), `GitLabForge`.
- Detection (`forge/detect.rs`, `ForgeEnv`): known names first (github.com, `*.ghe.com`, a `github` or `gitlab` dot-segment, gitlab.com, `altssh.gitlab.com`
  mapped to gitlab.com), then a signed-in CLI: `gh auth status --hostname H`, then `glab auth status --hostname H` (cached 5 minutes per checkout and
  host). A project can name its host's kind (Settings with a project picked, Commits & pull requests, "Source control host"; `ProjectOverrides.forge`).
  `Ochre::forge_env/forge_for/forge_in/forge_target(cwd)` replace the old `github.com` gate (`project_repository` stays GitHub for prompt links).
  `vcs::parse_github_url` now reads nested GitLab paths and ports. GitHub Enterprise therefore works wherever `gh` is signed in to that host.
- GitLab through `glab api` with `GITLAB_HOST` named per call and the default host's token variables cleared for other hosts (T3's rule). Reads: list and
  search with filters, MR view and page detail, discussions as review threads (thread ids are `group/proj!N:discussion`), commits, approvals as verdicts,
  award emoji as reactions, pipelines' jobs as checks. Writes: edit, labels (unknown labels refused), reviewers by user id, draft/ready by the `Draft:` title
  prefix, close/reopen, comments, replies, resolve, inline comments with `diff_refs` positions, approve, merge (squash, merge-when-pipeline-succeeds, SHA
  pinned; rebase first and wait), rebase as update-branch, cancel auto-merge, revert (branch, revert commit, MR), delete source branch, job trace and retry.
  Viewed files are kept by Ochre (`forge/viewed.rs`, `<home>/viewed-files.json`, a mark is the file's diff hash, so a changed file reads `DISMISSED`).
- Issue tracker `issues/gitlab.rs` (T3's `GitLabIssueTracker`) on `issues::Tracker`: list, detail with notes (newest page first, oldest first on screen),
  closing/related MRs, award emoji, create, update, state, candidates, `/-/issues/N` and incident/work item URLs. Projects bind to it by their remote's host.
- Wording: `ochre_i18n::wording` rewrites the English fallback text to "merge request"/"MR" (or "change request" when the window shows both kinds) for the host
  on screen (the term is set when a list, detail or git status loads; T3's `{term, select, ...}` messages also get `mr`/`cr`). Engine texts for agents (watch wakes,
  git action titles, CTAs) use `forge::reword`.
- Gating: the review composer drops "Request changes" and the base-update menu drops "merge commit" where the host lacks them; a remote on no known host shows
  Commit and Push only; `pull_request_*` MCP tools hide from a thread whose project is on no host Ochre knows; workflows' `pullRequests.*` ops and PR triggers go
  through the forge on non-GitHub hosts and refuse an unsupported action with the host's name.
- `ochre-fake-glab` (`OCHRE_GLAB_BIN`, state in `OCHRE_FAKE_GLAB_STATE` or `.git/ochre-fake-glab.json`) and `tests/forge_contract.rs` (one set of scenarios on
  GitHub and GitLab through the seam), `tests/forges.rs` (detection, tools, status, create, watch, tracker), JSON-shape parse tests in `forge/gitlab/json.rs`.

**Not ported (reasons).** Request-changes on GitLab (T3 needs 18.9's reviewer-state API; the review composer hides it and the tool says so). Merge-request stacks and
workflow approvals (GitLab has neither). Publishing a new repository to GitLab (T3's publish dialog is GitHub-only here; GitLab publish needs a namespace
picker, later). GitLab GraphQL list fields (additions/deletions and a review decision per row of the page list; the REST list has neither, so rows show checks
state only when the list carries `head_pipeline`). Per-comment reactions on GitLab issues (one call per note). Fork merge requests whose source project differs
(head repository is shown, checkout is not). T3's 30-second shared read cache. Settings has the host row but no MCP/CLI tool to set it (edit settings.json).
The wording is one global term rather than per-row: with GitHub and GitLab projects in one window it reads "change request" in the list and follows the last
loaded detail or git status elsewhere.

### Part 2 (branch `feat/forges2`)

**Shape.** `forge/generic.rs`: a `Host` trait (list, get, checks, comments, threads, commits, diff, `enrich`, and the writes a host has, with
"does not support this" defaults) and `Generic<H>`, which derives the page, list rows, detail, view, watch and activity reads and forwards the writes.
Each host is its routes and JSON shapes. `forge/http.rs`: the REST client (credential only to the base's origin and path, redirects by hand within
the API, timeout, per-origin concurrency gate). `forge/fakes.rs`: a route table plus a loopback `MockServer` (the stand-in for every REST host).
`forge/creds.rs`: `Creds` (Settings secrets then env), `Bases` (`OCHRE_FORGEJO_BASE_URL`, `OCHRE_BITBUCKET_API_BASE_URL`, `OCHRE_GITCAFE_API_BASE_URL`,
`OCHRE_ORIGIN_API_BASE_URL`, `OCHRE_TANSTACK_API_BASE_URL`), `feature_flag` (`OCHRE_FEATURE_FLAGS=tanstack_source`, T3's gate; no Labs switch).
`ForgeEnv` now carries `gt`, `fj`, `az`, `origin` (env `OCHRE_GT_BIN`/`OCHRE_FJ_BIN`/`OCHRE_AZ_BIN`/`OCHRE_ORIGIN_BIN`, `OCHRE_FJ_KEYS`), creds and bases.
Detection (`kind_of_host`): codeberg.org or a `forgejo`/`gitea` segment; dev.azure.com, `*.dev.azure.com`, `*.visualstudio.com`; bitbucket.org and
`*.bitbucket.org`; git.cafe and staging.git.cafe; origin.cursor.com; source.tanstack.com (only with the flag). A server `fj` or `gt` is signed in to is Forgejo.
Azure ssh/legacy remotes and Bitbucket ssh hosts are normalized to their web spelling (`detect::normalize`). Checkout of a change request fetches the
host's own ref (`ForgeKind::fetch_refspec`: `refs/pull/N/head`, GitLab's `refs/merge-requests/N/head`, the head branch on Azure and Bitbucket); this also fixes part 1's
GitLab checkout and review-guide checkout, which asked for GitHub's ref.

**Built.**
- Forgejo (`forge/forgejo/`, `issues/forgejo.rs`, `ochre-fake-gt`): `fj`'s token from `keys.json` over HTTP (same origin and path prefix, manual redirects, `fj whoami` renewal),
  else `gt api --include --host`; statuses as checks with branch-protection required marks (T3's glob), auto-merge from the timeline, merge styles incl. fast-forward-only,
  update by merge/rebase, inline review comments, reactions, labels (org labels too); no reply/resolve/draft. Issues: list, detail with timeline events and linked PRs, comments with reactions, create/update/state, candidates.
- Azure DevOps (`forge/azure/`, `issues/azure.rs`, `ochre-fake-az`): `az repos pr` + `az devops invoke` with `--detect`, text through `--option=@tempfile`, the Windows launcher's interpreter run directly,
  policies as checks and as the merge types on offer, merge/squash/rebase (`az` cannot rebase, so that goes through the REST API)/auto-complete/draft/abandon/reviewers; the diff is built by git from the two branches (T3 assembles it from blobs). Work items by WIQL with a keyset cursor, states by category, Bug Repro Steps, type fallback on create.
- Bitbucket Cloud (`forge/bitbucket/`): access token (Bearer) or email+API token (Basic), 4 in flight, 30 s, 3 redirects, `OCHRE_BITBUCKET_API_BASE_URL`.
- GitCafe, Cursor Origin, TanStack Source (`forge/niche/`, `ochre-fake-origin` for `origin auth token`).
- Settings > Source control > "Source control hosts": Bitbucket access token, Atlassian email, API token, GitCafe token (and TanStack's with the flag), T3's strings; tokens in the secret store (`forge_ops::SourceSecret`). The project host picker lists every host.
- GitLab publish: `GitLabForge::create_repository` (namespace id, then the project) and `publish_namespaces`; the Publish dialog has a GitLab card and a Namespace picker (nested groups work: the repository is split at its last slash); MCP `git_publish` takes `provider`.
- Wording: `ochre_i18n::wording::scoped` words each surface for its own host at render time (git panel, PR detail, PR list); the global load-time term is gone.
- Tests: `tests/forgejo.rs`, `azure.rs`, `bitbucket.rs`, `niche_hosts.rs` (route tables or loopback servers answering T3's shapes), JSON parse tests in each `json.rs`, detection and normalization unit tests.

**Not ported (reasons).**
- A project host-kind tool over MCP/CLI: T3 has no such setting (hosts are recognized from remotes), and Ochre's override lives in settings, which are UI-only (ADR-007).
- Stacks (GitCafe's native stacks, TanStack's), CI run logs and re-runs (TanStack, GitCafe), TanStack's event stream and GitCafe's reactions/labels/reviewer lookups: large and rarely used; the capability flags say so and the tools refuse in words.
- GitCafe's `cafe` CLI credential helper, Origin's avatars from `origin pr list --json` and its `/mergeability` call (the prepared merge commit answers), Azure's blob-zip diff (Ochre builds it with git), Azure reactions on comments, Forgejo issue templates, Forgejo's fast-forward in the merge-method UI (the method is accepted from agents), publish to Forgejo/Azure/Bitbucket (only GitHub and GitLab publish).
- Forgejo over `fj` for a server mounted under a URL subpath (T3 also drops it for `fj`; use `gt`).
- Part 1's gaps that remain: GitLab request-changes and stacks, GraphQL list fields, per-comment reactions on GitLab issues, fork merge requests whose source project differs, T3's 30 s shared read cache.
- Intermediate commits were verified with the host tests, clippy and fmt; the full `cargo test --workspace` ran at the start and end of part 2.

**Snapshots** (headless, fake `gt` and `az`): see the report; scripts `dev/ui-scripts/forge-forgejo.json` and `forge-azure.json` (env `OCHRE_GT_BIN`, `OCHRE_FAKE_GT_STATE`, `OCHRE_AZ_BIN`, `OCHRE_FAKE_AZ_STATE`; two projects with codeberg.org and dev.azure.com remotes).

## Workspace audit fixes (branch gaps/workspace, stacked on gaps/settings)

Done (T3 strings throughout; Ochre-only ones are machine translated):
- Diff panel (`diff_view.rs`, `diff_sources.rs`, `tool_diff.rs`): each file header is T3's (fold toggle, path that opens the file, Copy
  path); the Changes list is a folder tree with status letters, a count and Collapse/Expand all folders, sits right of the diff like T3's,
  and follows the scroll (`on_visible_file`); the comparison target is a searchable combobox (a branch's remote twin is its own row,
  remote-only ones say so, in place of T3's per-row local/remote switch); a selected commit's sha links to the forge when origin is
  GitHub (`ReviewCommits::commit_url_base`); an edit call's "Open diff" button shows its patch (`DiffSource::ToolCall`, built from the
  call's Edit/MultiEdit/Write input).
- Resizable, remembered columns (`resize.rs`, `Settings::panel_widths`): right panel (360 to 70 percent of the window), file explorer
  and Changes list (160 to 560), with arrow keys, Home and End. One width for all threads (T3 keeps one per thread). The terminal
  drawer height is remembered and capped at 75 percent of the window.
- Files: tree right-click menu (Open preview, Download, Copy path, Copy mention, Add to chat), Collapse/Expand all folders, breadcrumb
  chevrons open the folder's contents (pop-up menu, Back to, drill-in; `file_menus.rs`), Save file, Mermaid files render with a
  source toggle, Escape in the editor drops the selection, project search shows Enter/Esc hints and Enter opens the first match.
- Right panel tabs (`files.rs`): Shift-click multi-select, group drag, Close selected tabs, scroll arrows, Duplicate and Mute for
  browser tabs (`View::set_muted`, WebView2 `SetIsMuted`; the tab shows an unmute button while muted), add menu with Pull request and
  Linked items and the reason a surface is unavailable, Terminal as a panel tab (`Tab::Terminal`: the drawer's content docked in the
  panel; the bottom drawer stays hidden while it is open, Ctrl+` closes it), a sheet below 980 points.
- Branch toolbar: typing a PR reference (`#12`, number, URL, `gh pr checkout 12`) offers Checkout pull request, which opens T3's dialog
  (Local or Worktree; `pr_checkout_dialog.rs`); a running turn blocks only picks that change worktree, with "Stop the current turn to
  switch worktrees." (T3's rule; the old code blocked every pick).
- Git actions: commit dialog file rows open the file, start-truncated; "none" and "vs {ref}" are translated; the behind notice follows
  T3's clean-and-behind rule. Terminal tooltips read the live keybindings; failed terminal writes are toasts.

Not done, with reasons:
- Drag a tree row into the composer as a mention (17): rune's Tree has no per-row drag and in-app drag-out is macOS only. "Add to chat"
  and "Copy mention" in the row menu cover it.
- HTML "Show rendered page" and "Open file in preview browser" (23, 25): the preview browser accepts http(s) only (T3 serves workspace
  files through asset URLs), and Ochre has no workspace-file HTTP route. Needs a host route for files.
- Diff scroll position restored per scope (8, second half), the per-row commit links in the Commits submenu (a menu row has one action),
  the "This tool call changed N files" / "recorded file content without a diff" states (Ochre builds the patch from the edit input),
  the tab strip's mute control while a page plays audio (WebView2 audio state is not read), vertical wheel scrolling the tab strip
  sideways (the strip scrolls with Shift+wheel and the arrows), Device surface (no simulators), "Retry loading folder" and truncated
  index notes in the breadcrumb menu (the tree is already in memory), terminal copy and clipboard toasts (those calls cannot fail in
  rune), the status-error line in the git menu (Ochre's status never fails), password prompts for encrypted files (27: no viewers).

## Source control hosts, one section (merge of the settings audit and `feat/forges2`)
Settings > Source control > "Source control hosts" is one section: GitHub logins from `gh auth status` (account switch, saved token,
"offer when publishing"), GitLab logins from `glab auth status` (`scm_hosts::parse_glab_status`, the status only; no account switch or
token because `glab` has none Ochre can drive), Azure DevOps from `az account show` (signed in or not), then the REST hosts' token rows
(Bitbucket access token, Atlassian email and API token, GitCafe, TanStack Source behind its flag) and a Rescan button. The "offer when
publishing" switch of github.com or gitlab.com keeps "Publish repository..." in the git menu. Not in the section: Forgejo/Gitea (`fj`/`gt`
keep their own login; no row) and Cursor Origin.

## Misc audit fixes (audit-misc batches 1 to 6)
New modules: `settings_search.rs`, `theme_collections.rs`, `mcp_use_ui.rs`, `cli_path.rs`; `ochre-os` gained `user_path` / `set_user_path`.
Done:
- Palette rows: Find on page in browser (only while a Browser tab is the active right-panel tab), Copy PR link / Copy thread (the detail line
  shows what is copied), Project settings, Focus Next / Previous Workspace Area, "Use Ochre in another app (MCP)" (dialog with the command
  or URL per client: Claude Code, Codex, Cursor, By URL; T3's hosted-app handoffs need T3 Connect). Matched words in a row's title are
  bold (T3's `HighlightedSearchText`); a thread row found through its branch says "Branch:".
- Settings search: the index is built from the pages themselves. `settings_row` / `plain_row` report their title and description while
  `settings_search::index` renders each page once (cached per language), and `section()` gives the rows their section. Every row also
  carries the key `setting:<title>`, so a pick scrolls to it. A box tops the Settings sidebar ("Search settings"; `/` focuses it while
  nothing has focus, Esc clears, Up/Down/Enter walk the results, "No settings found", a clear button); the palette lists each setting as
  "Settings · Page · Section" while a query is typed. Matching is every word as a substring of title, description, section or page, title
  hits first (the palette's fuzzy match was too loose for descriptions). Not covered: rows a page builds without `settings_row` /
  `plain_row` (cards such as provider instances, Keybindings rows, the Archive list), and rows a page hides in the state it is indexed in.
- Toasts: error toasts with a description get a Copy error icon (check mark and "Copied error" after), and a description of 180 characters
  or more is clamped to about four lines with Show details / Hide details (full text in a 160 pt scroll panel). Timed toasts stop their
  clock while the window is unfocused (`toasts_focus_changed` pushes `until` back by the time away). `ToastItem.thread` scopes a toast to
  a thread (git action, pull and init errors use it). Not done: the stacked/peeking toast pile and swipe to dismiss.
- Regenerate title (thread menu, bulk menu, `thread.regenerateTitle`) now toasts "Title kept" / "Titles kept" / "Kept n of m titles" or
  "Failed to regenerate thread title" (`AppState::regenerate_titles`). An invalid keybindings.json raises "Invalid keybindings
  configuration" with an Open keybindings.json action, once per distinct problem.
- Scheduled tasks: Destination can name an existing thread (searchable list of every thread; picking one also sets the project; "Start a
  thread on the first run" clears it). An empty Name is refused. Verified: the weekday group already refuses to unpick the last day.
- Themes: a VS Code extension's themes show as one card ("Light and dark theme variants": a picker under each preview circle, the card
  tooltip "Use the first variants for light and dark") and its trash button opens "Remove themes from “{collection}”?" with a grid of
  variants to tick and "Remove selected (n)". The import dialog's dashed zone takes dropped .json files ("That is not a theme file." for
  anything else).
- "No active thread" / "Pick a thread to continue" / "Select an existing thread or create a new one to get started." in the empty main pane.
- "Add to PATH": a row on Welcome (Agents band) and in Settings > About, shown only when the running app's folder holds `ochre.exe` and is on
  neither the process PATH nor the user's PATH (the MSI already adds it). The button appends the folder to the user's registry PATH
  (`REG_EXPAND_SZ` kept) and broadcasts the change.
Skipped, with reasons:
- Item 37 "Couldn't start a new thread" retry page, and T3's auto-started draft on the home route: Ochre's draft is local synchronous state
  and cannot fail; Ochre keeps showing the empty "No active thread" pane instead of opening a draft by itself.
- Item 39 "Could not read settings" gate: Ochre moves an unreadable settings.json aside as `settings.invalid.json` and starts with defaults,
  which does not block the app (Ochre's way is better); it does not tell the user, which is a known gap.
- Item 14 "Create private repository" while adding a project, and item 15 "Open WSL folder": publishing is in the Git panel after creation
  (more than T3's one toggle, same result); WSL needs agents spawned inside WSL (far more complex than its value here).
- Item 34 reset credits and pooled accounts: need a ChatGPT account to test, so still open. Items 24, 29, 30: updater and star prompt are T3 services; the
  eyedropper was already recorded; per-theme custom CSS cannot apply to a native renderer. Items 13, 23, 40, 41: not applicable.
- Verified present, no change: item 12 was missing (done above); item 35 (per-agent usage access lines, `Provider::reads`); item 32.

## T3 delta E1 and E4 (branch `t3delta/e1-e4`: git and worktree robustness, auto-settle, usage engine)

Ported (T3 PR numbers in code comments):
- Pre-push hook (#56389, #56643): `vcs::push` runs through `run_traced`; `HookWatch` follows trace2 `child_start` / `child_exit` per
  (session, child id) and calls a hook nested when its session descends from a seen one or another session's hook is running. A
  non-zero top-level `pre-push` makes the error "The pre-push hook exited with status N. Push this branch from a terminal to see its
  output." (T3's `push_hook_failed` reason is not a separate field: Ochre's push errors are plain text).
- UTF-8 subjects (#56146): `--encoding=UTF-8` on the log reads (recent subjects, PR context, review commits) and
  `-c i18n.commitEncoding=UTF-8` on commit.
- A branch held by a detached worktree that is rebasing or bisecting it (#58009): `list_refs` gives it that worktree's path
  (`operation_branch`: `rebase-merge/head-name`, `rebase-apply/head-name`, `BISECT_START`). The current checkout stays `None` as before.
- Cleanup (#54284, #58037, #54304): a paused merge, rebase or bisect (`operation_in_progress`: rebase-merge, rebase-apply, MERGE_HEAD,
  MERGE_AUTOSTASH, BISECT_LOG) keeps the worktree as "Repository or branch changed", also for task-folder checkouts; an unborn branch
  ref is kept as "Branch ref is missing" (was a Failed entry); `remove_for_cleanup` no longer runs `git clean` first: it checks that
  tracked files are unchanged, then `worktree remove --force`, so a refusal keeps untracked and ignored files; a folder still on disk
  after a successful remove is reported as failed.
- Threads sharing a worktree through a symlink (#53454): cleanup and "Delete the worktree too?" group threads by the real path
  (`worktree_key`; network paths stay as written).
- Pulls (#52950): one lock per checkout (`vcs::pull_if`); the automatic pull re-reads the local status once it holds the lock and
  stops if the branch moved, the checkout is dirty or it is no longer behind.
- Auto-settle (#58669): a snoozed thread is now a candidate for PR-driven settlement (merged or closed after the snooze began and
  after the work); snooze still defers inactivity settlement. The decision is the pure `settle::settles`, with unit tests.
- Usage (#55115, #55141, #57725, #53822): Claude `output_tokens_details.thinking_tokens` fills `reasoning` (capped at output), also for
  advisor iterations; a Grok cost below zero is no longer a reported cost; Claude window labels are the bare display name ("Opus"), OpenCode
  Go windows read "Go session / weekly / monthly"; `duration` never shows "0m" while time is left. The scan cache is version 2: a version 1
  cache keeps its history (deleted transcripts included) and re-reads only Claude and Grok files.

Not ported, with reasons:
- Branch cut from a non-default base shows the base's PR (#58090): Ochre looks a branch's PR up by its own name (`lookup_pr`, `head_ref == branch`), never by its upstream, so the bug cannot occur.
- `T3CODE_GIT_PRESERVE_ASKPASS` (#24105): Ochre's background fetch (`fetch_upstream`) does not clear `GIT_ASKPASS` (only triage does), so the user's helper already applies.
- Turns may start during pushes (#54543): Ochre has no workspace leases; a push never blocks a turn start.
- Gitlinks (#54312) and dangling junctions (#56611): Ochre never forces removal of a worktree that has submodules (git refuses, files stay) and removes with git itself, not T3's Electron worker.
- Merged task folders with the pull request in a tracked repository (#57513): Ochre's task-folder cleanup applies the time rules only; the merge and unchanged rules are not ported for task folders at all (an older gap).
- Auto-settle ownership (docs `thread-sidebar.md`: opened, checked out or hand-linked PRs, and their stack): Ochre settles on the thread's own worktree-branch PR only, which is the opened-or-checked-out case; links carry no source field, so manual links and stack layers do not settle a thread.
- Usage: per-account quota and "reset credits banked" (#54605) was reverted upstream (#55810) and is not in T3 now; Antigravity grouping (#49811) and the Antigravity and OpenCode v2 wording: Ochre has no Antigravity or OpenCode v2 limit readers.
- Deferred UI (ochre-ui, other sessions): the Thinking / "Other output" token segments in `usage_page.rs` (the data is in `Totals.reasoning`), collapsible limits in thread details and the "fill bars from used" setting (#55118, #54608).
## T3 delta E2/E3 (branch `t3delta/e2-e3`, T3 origin/main of 2026-12-18)
Engine, provider, MCP and CLI half of the T3 changes after the surveys. UI strings are left to the UI batches (listed per item).
- **Next-prompt suggestions for Pi and ACP** (T3 #55495). The Labs setting now reaches every provider that can predict.
  - ACP: `Translator` advertises `clientCapabilities.session.promptSuggestions` when `SessionConfig.prompt_suggestions` is on and takes `prompt_suggestions_update` (also with no turn open, since it follows the prompt's response). Offered only against the session's last prompt and not for a continuation (a `RESUME_PROMPT` message); only a text-only suggestion counts; every update replaces the list, so one with nothing offerable emits `PromptSuggestion` with empty text, which the sink treats as a withdrawal (T3's `if (nativeEvent.text === "") return next`).
  - Pi: after a completed turn that is not a continuation or a slash command, a copy of the session predicts (`pi_wire::sample_suggestion`, T3's `samplePromptSuggestion`): a snapshot of the session file (complete lines only) is forked into a scratch `--session-dir` with `--fork`, Ochre's extension is loaded as in the live Pi (full-access, so no approval waits on nobody), plus a guard extension that blocks every tool call and maps the copy's `prompt_cache_key` and headers to the live session's id (`OCHRE_PI_CACHE_SESSION_ID`). The model and thinking level are the live Pi's (`Translator::applied`), set on the copy by `set_model`; extension dialogs are cancelled; 2 minute cap; a newer turn (or the session stopping) aborts the sampler. Text with control characters is dropped.
  - All providers: `prompt_suggestion::offerable` (T3's `offerablePromptSuggestion`) drops text with no letter or digit, "Delegated task..." and "Update on pull request #N..." imitations. T3's third check (a suggestion that repeats an attachment-only message) is not ported: Ochre sends no attachment placeholder text.
  - Fakes: `ochre-fake-pi` ends a good reply with `stopReason: "stop"` as real Pi does and answers the prediction prompt with `OCHRE_FAKE_PI_SUGGESTION`.
  - UI left: T3 reworded the Labs row ("after a turn, for providers that support it. Tab uses it on web and desktop, Space on mobile ... Open threads may need a restart"). Ochre's `settings_view.rs` row still says "after a Claude turn"; change it with the next i18n pass. Mobile "Space accepts" does not apply.
- **Claude in Chrome** (T3 #52256, `ClaudeChrome.ts`). New Claude sessions start with `CLAUDE_CODE_ENABLE_CFC=1` (`provider/claude_chrome.rs`) when the thread has browser access (Ochre's own tools carry `browser`), a browser profile on this machine has the Claude in Chrome extension (Chromium family data folders per OS, `Default` and `Profile N`), the user passed neither `--chrome` nor `--no-chrome` nor the variable, and the account's `.claude.json` does not say `claudeInChromeDefaultEnabled: false` (an unreadable config counts as off; `CLAUDE_CONFIG_DIR` is resolved against the thread's folder). T3's survey wording said `--chrome`; T3's code sets the variable, so Ochre does too. It only reads the browser's profile folders; it never starts or drives a browser. Not ported: T3 skips the project's `.claude/settings.json` on purpose and so does this.
- **MCP and CLI additions** (T3 #50935, #53290, #58240, #55348; names are Ochre's, no `t3_` prefix).
  - `thread_force_stop` (`thread_id`, `run_id`): for outside clients only (T3 `hiddenFromThreads`: not in a thread's `tools/list` or `tool_search`, and refused with "Force stop requires an external MCP client."). After Stop was ignored it lets go of the thread's agent session (`Ochre::force_stop` runs `disconnect_session`: the turn is already interrupted in the log, the process is torn down). Refused with "A new turn started, so nothing was force stopped." when a newer run began; a delegated task points at `task_cancel`. Result `{ outcome: "released", shared_with_thread_ids: [] }`: Ochre's agent processes are one per thread, so `killed`, `releasing` and `shared` never occur. The window's own Force stop is in "T3 delta U3 and U4, the UI"; the engine call is `Ochre::force_stop`.
  - `thread_launch` takes `notify_on_completion` (T3's `notifyOnCompletion`, description verbatim). For a thread caller with a started run, `Ochre::notify_when_launch_ends` waits (24 h cap, until its delegated work settled) and queues one message to the caller: "The thread you launched, <link>, ended: <status>. Read it with thread_read thread_id <id>." with a `Notification` (outcome completed, failed or updated; summary "Launched thread <status>"). Best effort: dies with the process, skipped for an archived caller. Not applied for a remote environment (Ochre has no linked environments).
  - `thread_list` pages stop at 30,000 bytes (T3's `THREAD_RESULT_MAX_BYTES`), always keep the first row, and `next_cursor` resumes at the first thread left out.
  - `ochre mcp url [--json]` (T3 `t3 mcp url`): prints the running owner's MCP URL, no token (`ochre endpoint` has it), starts nothing, and fails with "No running Ochre server uses <home>. Start Ochre, then retry." JSON is `{ url, connect: false }` (`connect` is T3 Connect, which Ochre has none of). `ochre mcp` without a subcommand is still the stdio bridge.
  - Not applicable: `thread_read` expanding inline citations (#58683): Ochre's composer already expands `[Assistant quote]` links when a message is sent (`ochre-ui/src/review.rs`), so stored text is expanded; and a linked task's blocking question waking the parent (#57006): no linked environments.
- **Scheduled-task engine** (T3 #50365, #53283, #54639, #54981, #55405, #52176, #56811, #53006, #51064, #54716, #55425, #56229, #57025, #57121, #52529, #53438). Code: `ochre-engine/src/scheduled_tasks.rs`; additive fields on `ochre_wire::scheduled::ScheduledTask` and `TaskInput`.
  - **Gate script** (`gate_script`, `TaskInput.gate_script: Some(None)` clears, blank clears). Runs before each timed run only ("Run now" and webhook deliveries are explicit requests): `/bin/sh -c` or `cmd.exe /d /s /c` with the line as written (`raw_arg`, so quotes survive), in the thread's folder for a bound task (its worktree, else the project folder when the worktree was cleaned away), else the existing worktree or project folder; 60 s cap (a timed-out `cmd.exe` tree is taken down with `taskkill`). Exit 0 starts the run; any other exit skips the slot silently (the next run counts from the later of the start and now); a script that cannot start or times out skips it and records "Gate script could not run: ..." or "Gate script timed out after 60 seconds." as the last error. An edit while the script ran wins (compares `updated_at`), and a skip never overwrites a newer outcome or an edited task. Saving one is the Admin-only `scheduled_task_upsert` (it is a host command); MCP `schedule_task` never takes one and the tool summaries do not show it. UI left: the Add/Edit dialog has no field for it yet (T3 labels it "Gate script" with a hint about exit 0; add with the next i18n pass).
  - **Delivery** (`send_mode`: `queue` default, `auto` = "Steer or start"). Only a task that continues one bound thread uses it (`effective_send_mode`). With `auto`, a run joins the thread's running turn when `unattended_steer_ok` (T3 `unattendedSteerAllowed`): the provider can steer, no request waits on the user, the user is not holding the queue, the running turn is not a slash command or compaction, and the prompt is not a slash command; otherwise it queues (an idle thread just starts). A previous occurrence still queued is sent now into the running turn under the same conditions instead of adding a copy (the run is skipped); under `queue` it is only skipped. Not ported: T3 also refuses to steer when the target turn's tools would be interrupted, the model differs, or the steer was never read by the agent ("previous steer still unread"): Ochre's steer is fire and forget and bound runs never switch model. MCP `schedule_task` takes `send_mode` (T3's description) and shows `send_mode` and `last_run_queued`.
  - **Running until the turn ends and Queued** (#56811, #52176): after a successful send the task keeps `last_run_status: succeeded` (as T3, and as tests pin) with `last_run_in_progress` and `pending_turn` until that turn ends (`follow_runs`; a queued message sent now moves the run to the running turn; a restart reconciles at start); `last_run_queued` while the message waits. `ScheduledTask::reported_status()` (T3's `reportedScheduledRunStatus`) is what MCP and the Schedules page show: Running while in progress or queued. The page shows "Queued" when `is_queued()`.
  - **Quiet runs** (#53006): a scheduled run that completes with no text, steer, output, sent message (`send_to_user`) or rendered page (`html_render`, `html_preview`) settles its thread unless it is pinned, snoozed, set never to settle, watches a pull request, waits on a request or has another open turn, decided once as the run ends (so a later change does not settle it). Even with auto-settle off, as T3. `thread_notify::see` marks such a thread `quiet`, so no completion alert. Such a thread never reads as unread and has no "Mark unread" row.
  - **Cadence**: an interval counts from the slot that was due, so a late tick or slow dispatch does not push later runs back and passed slots are skipped (#57025); nothing counts from before a run's start, so a clock step back never hands out the slot that just fired (#55405, `next_after_run`); a fixed-time run more than 10 minutes late runs the later slot the server is back on time for, else moves to the next (`current_fixed_time_slot`); a wall time the clock skips (spring forward) runs an hour late instead of that day being skipped. Start-up recovery of a run a restart cut short (`recovered_next_run`, #54716, #55425, #56229, #57121): retried if its message never went out (an interval run that was due when it started, a fixed-time slot still on time, a once task), keeps its slot's cadence when it did, and never pulls tomorrow's occurrence forward; "went out" is a turn marked with the task created since the run began (Ochre has no command receipts). `last_run_at` is now set when a run starts, as T3's `markRunning`.
  - **Warm-cache compaction** (#51064): `schedule_idle_compaction` also compacts a Claude thread at once when a scheduled task that continues it fires again only after the prompt cache expires, in any mode but Never (the 200,000 token floor and "never compact a compaction" still apply).
  - **One hung run stops no other task** (#52529): due tasks run in tasks of their own (the per-task guard still allows one run at a time). A task paused during the queued-run check never sends (#53438): the checks come before `Running` is recorded and a skip leaves an edited task alone.
  - Not ported: DST weekday and fall-back double-run fixes beyond the spring-forward gap (Ochre computes the next time from local calendar days with the first of a repeated hour, which already never fires twice); webhook task state in `scheduled_task_webhook_pending` (Ochre keeps deliveries separately).
- **Automatically update provider CLIs, engine half** (T3 #55152). `Settings.auto_update_providers` (off by default; needs `provider_update_checks`) and `Ochre::provider_auto_update_sweep`, run every 30 minutes (the first after 5): when no turn is open or queued and no request waits, a provider whose latest release (Claude Code, Codex, Muse Code, the ones `provider_update` knows) has stayed the latest for a day is installed through `update_provider`; a release that changes or comes back starts its day again, a failed install is tried once more a day later (two attempts; since V2 kept in `<home>/provider-updates.json`, so the day counts while Ochre is closed), and an install Ochre cannot update itself (no update command) is left alone. T3 also refuses a release its compatibility advisory calls broken or unsupported and re-checks "may start" inside the installer after its lock and drain; Ochre has no compatibility advisory and no drain, so the check is made just before the install. T3's lease directory that lets several T3 servers on one machine see each other's work is not ported (one Ochre home per machine is the norm; a second home would not hold the update back). Not exposed through `environment_preferences_update`, as T3 (it is a host command, a settings change needing the settings scope). UI left: the "Automatically update provider CLIs" switch (T3: Settings > Providers > Advanced, "Install newer provider CLIs when no agent is working. Needs provider update checks; pinned or manually installed CLIs are left alone.").
- `ochre-fake-claude` answers the prompt `quiet` with no reply, `Ochre::run_scheduled_task_as_due` is a hidden hook that starts a task as the tick does (tests).
- **Gates of this branch** (`t3delta/e2-e3`): fmt, clippy `-D warnings`, `cargo test --workspace` (engine suite `--test engine` 87 passed), NUL scan, i18n `--check` (no strings changed), wasm32 check of `ochre-wire` and `ochre-client`, and `dev/ui-scripts/run-all.sh --check` from a worktree: 159 SAME, 6 SKIP (the usual six), and 6 DIFF that are not this branch's: `html-rows@*` and `mcp-app@*` embed the checkout's path in the replay prompt (`...\ochre-wt-d\...` against `...\ochre\...`), and `repositories-details@card` and `diff-turns@row` are the known async-load flakes (SAME on a rerun with `OCHRE_ONLY`). To run the harness from a worktree: `dev/ui-scripts/baseline/` is untracked, so copy it from the main checkout first, point `OCHRE_RUN_DIR` at a directory of your own (the default is the shared `D:/ochre-run`, which the script deletes), and `OCHRE_TARGET` at the worktree's debug folder.
## T3 delta P1: terminal links, command labels, copy and search rules (branch `t3delta/p1`, 2026-12-17)
- Terminal links: replaced by T3's simpler `links.ts`, see "T3 delta 3, batch V4".
- `command_label.rs` is T3's `commandLabel.ts`: `command_program_name` ("Running git" for `bash -lc 'cd x && git status'`; "Running command" when a
  script has no program), `command_display_text` (the script inside `bash -lc`, `cmd /c`, PowerShell `-Command`, fish, zsh, `script -c`, `nice`, `time`,
  `env`, `sudo`, heredocs and ANSI-C quoting), `with_visible_control_characters` and `command_highlight_language`. The work-log row shows the display
  text on one line, the live label the program, and an expanded command shows control characters as pictures. Every case of T3's
  `commandLabel.test.ts` is a unit test. The Windows-host flag is `cfg!(windows)` (the Ochre host's own; the thread's host OS is not in the state);
  there is no PowerShell or shell highlighter on the expanded command yet, so `command_highlight_language` is unused for now. Not ported: T3's
  "Declined command" and "Stopped command" labels (Ochre's calls have no declined or stopped state).
- `project_monogram.rs` is T3's `projectMonogram.ts` (NFKC with Thai and Lao sara am kept whole, words and glyphs with their marks, Indic, Khmer,
  Myanmar, Tai Tham, Tibetan, Chakma, Newa, Brahmi, Grantha, Siddham and Kawi conjuncts kept in one glyph, `ß` uppercasing to one initial); every
  case of T3's `projectMonogram.test.ts` is a unit test. `projects::monogram` calls it. Not ported: `countProjectMonogramGraphemes` (T3 uses it
  to size the tile text from `Intl.Segmenter`; Ochre's tile has one size).
- `fuzzy.rs` folds the query and the text as T3's palette search does (NFC first, so decomposed accents and kana voicing marks join their letter,
  then NFKD without marks, lowercase, `ς` to `σ`, curly apostrophes, `ł ø đ ð ħ ı`): "cafe" finds "Café", and か finds が. Not ported: the rest of
  `paletteSearch.ts` (typo tolerance, exact phrases, message search, thread scoring by recency and use, linked pull requests, match hints and
  highlight ranges that never cut a Hindi syllable or a skin-tone emoji): Ochre's palette ranks with the plain subsequence score above and shows no
  highlights; that model is a whole feature (2,900 lines), not a rule for a helper.
- Not ported: T3's `markdown-clipboard.ts` (copying a selection of the rendered page as Markdown, and a table's Copy as Markdown, CSV or HTML with
  nested-list quotes, super and subscripts). It serializes browser DOM selections; Ochre's Markdown is drawn by `rune-kit`, which owns selection
  and copy, and has no table copy menu. A message's copy button copies its Markdown source. Adding the table menu needs a rune-kit change.
## T3 delta U1: keybindings and navigation (branch `t3delta/u1`, T3 `origin/main` of 2026-12-18)

Ported: the new commands and default keys in `ochre-wire` `keybindings.rs`: `thread.previousTurn`/`nextTurn` (no default key; the minimap's
turn buttons, `timeline_minimap::step_turn`), `thread.toggleRead` (no key; unread thread is visited, else marked unread, and a thread marked
unread while open stays unread until it runs again or another opens: `bg.held_unread`), `chat.citeSelection` (no key; the Cite button from the
keyboard, the comment editor opens mid-timeline because the button's point is only known while it draws), `composer.sendAndNextThread`
(Mod+Enter in a sent thread's composer: sends, opens the next unsettled, unsnoozed thread in sidebar order without wrapping, else a new thread;
with Enter-alone-does-not-send and an empty prompt it steers the first queued message), `thread.recent.next`/`previous` (Ctrl+Tab and
Ctrl+Shift+Tab: `recent_threads.rs`, visits of this window first then topped up by recent use to 10, list after 200 ms of holding Ctrl, Tab moves,
release or Enter opens, Esc, focus loss or a missed Ctrl release closes; root `on_key_preview` so a focused field never takes the keys).
Default key changes: Escape stops the running turn (`thread.stop`, T3's `when`; the composer handles it itself because a rune text field takes
Escape to drop focus; palette, picker, details popover and find bar keep Escape first) and the Stop button reads "Stopping" and is inert until the
run ends or 10 s pass, with the tooltip "Interrupt (Esc)"; Ctrl+Enter steers the first queued message; Ctrl+Shift+comma/period lower/raise effort;
Usage month/quarter are Mod+Shift+3/4 off macOS and Mod+Alt+3/4 on it. Older `keybindings.json` files get the changed defaults once through T3's
late-default migration (`ochre-engine` `keybindings.rs`, ids in `<home>/keybindings-migrations`). Settings labels for the new commands.
Palette and menus: "Turn on/off boring sidebar" row (no Labs gate in Ochre), Escape steps back out of a palette submenu, the thread menu shows its
keys for the open thread (Settle, Pin, Regenerate title), "Copy link" is top level and the submenu is "Copy other" (Thread ID, Branch, Path),
a "Copy thread" palette row beside a PR/surface copy row, and `thread.copyReference` copies the active right-panel tab's browser URL, file path or
folder path first (palette row titled to match).
Not ported: a PR, issue or diff tab's address for `thread.copyReference` (falls back to the thread's PR or thread); keybinding rows in the palette's
settings search (Ochre's index has no per-command rows); T3's thread pop-out command (Electron windows); the macOS-only parts (Cmd+Shift+3/4 move
is wired but untestable here). The new keys' T3 translations were first copied by hand
into the `.ochre.json` files; the generator now reads T3's new format (4.9), so they come from T3 again and the hand copies are gone.
Scripts: `recent-threads.json` and `stop-key.json` (eighth home).
## T3 delta V1 and V2: voice input updates and read aloud (branch `t3delta/voice`, 2026-12-17)

**V1 ported** (T3 12-01 to 12-18): `resolve_commit` spaces by script and quote style (Cyrillic, Greek, Hebrew incl. maqaf, Hangul, Bangla and Devanagari with vowel signs, Arabic scripts, French guillemets, German and Swedish quotes, curly quotes, ellipsis); the five-minute recording cap is gone (also in `wav::validate`); filler removal keeps names with decomposed accents; dictionary aliases match straight and curly apostrophes; a repeated hint takes one of the 100 recognition places; a microphone below 16 kHz is interpolated up instead of refused; Advanced > Model memory with "Unload now". Already there: dictation off ("Transcribe with: Off"), Esc discards, Retry after a failed transcription, "No microphone found". Skipped, with reasons: raw audio (#55091; needs audio prompts through the ACP, Antigravity and Codex adapters, Codex is deferred); the new Stop-in-place mic and waveform in the editor (#52979; Ochre's capsule already has Finish and Cancel, same behaviour); the "Hex cleanup" ONNX tagger, ITN fractions and dotted clocks (#53104, #54652, #57657; a model download, cleanup uses the text generation model); ElevenLabs as a transcription provider (it is a read aloud provider only); prewarm on mic intent and 100 ms PCM chunks (web transport details); Escape closing find bars before cancelling dictation (Ochre's Esc handler already runs after open menus and dialogs).

**V2 read aloud.** Route: Windows' built-in speech (`Windows.Media.SpeechSynthesis`, `ochre_os::speech`, safe WinRT calls rendering to memory with the position of every word, no download), plus T3's hosted providers (Grok TTS, OpenRouter, ElevenLabs) through the host (`speech_catalog`, `speech_synthesize`; `ochre_voice::speech`; keys `cloud-speech-<id>`, shared with dictation for Grok and OpenRouter). Hosted audio is requested as raw PCM, so no decoder; ElevenLabs words come from its character alignment, others are estimated. A voice that cannot speak at the chosen speed (OpenRouter, ElevenLabs) is stretched in the window (`read_aloud_audio`, WSOLA). Settings live in `VoiceSettings.read_aloud` (host settings; T3 keeps them per device). UI: `read_aloud_ui` (controller, button beside Copy, player above the composer, lit word and paragraph through the Markdown highlights, Settings > Voice > Read aloud, key dialog), `read_aloud_text` (T3's `readAloudSpeech`: one sentence a line, source offsets, code skipped, pieces of 400 then 1000 characters). Speed changes restart from the current sentence, as T3. Reading stops when the thread changes. Headless: `OCHRE_READ_ALOUD_FAKE=1` (fake voice, silent speakers; `OCHRE_READ_ALOUD_FAKE_WORD_MS`, 30000 by default, so the first word stays lit); no tree script was added, because read aloud is off by default and needs a provider in the home's settings.
Not ported: local models (Kokoro, Qwen3-TTS, Piper; Windows' voices need no model), the Word timing model, OpenRouter sign-in for read aloud, click a word or "Read from here" (the Markdown view gives no hit test from a click to a source offset), maths and emoji read as words, key and place-name words for links, an audio-reactive level in the player, popped-out thread pause, mobile background playback.

## i18n generator and the `actions@card` tree (branch `fix/i18n-actions`, 2026-12-17)
- `ochre-i18n generate` reads T3's current catalogs (message trees, General Translation 12) from `origin/main` with `git show`; see 4.9. Catalogs
  regenerated: 55 translations added per language, and T3's own rewordings applied (pl 9, ru 1, fr 1, zh 87; de, es, ja, ko, pt-BR, sv none).
  53 strings T3 has since reworded or removed keep the translation the catalog already had (`kept` in the report).
- `actions@card` was not a regression and its baseline is not stale. The tree differed only when `OCHRE_RUN_DIR` named a directory an earlier
  run had used: the scratch home and repo were still there, the new thread's branch became `ochre/fake-hello-2` (the first thread had taken
  `ochre/fake-hello`) and extra threads showed in the sidebar, so every `actions@*` tree differed from a baseline recorded on a fresh run.
  The same code gives SAME on a fresh directory, also under CPU load. Guard: `run-all.sh` empties a run dir it (or an older run) used before it
  starts (marker file `.run-all`, or the `home`, `out` and `bin` folders a run leaves); it never empties a directory it did not make.

## T3 delta U2: chat timeline and composer (branch `t3delta/u2`, 2026-12-17)
Ported from T3 `origin/main` (items 8 to 12 of the delta survey):
- Item 8: Settings > Chat > "Opening threads" > "Open threads at your last message" (`open_threads_at_last_user_message`, off). A thread opens with its last message from the user 16 points under the top (`tx.scroll_key_to`); a turn Ochre resumed, a task's or a watch's message does not count. From the composer, Home and End (caret at the start or end of the draft) and Page Up and Page Down (caret on the first or last line) scroll the timeline, also in a side chat's pane. "Jump to current" is Read aloud's, not ported.
- Item 9: `ItemKind::ProviderRetry` (core; Claude's `api_retry` events, one row per turn: "Retrying provider (2/5)", "Provider recovered (2/5 retries)", "Provider error after 2/5 retries", "Provider retry stopped (2/5)", with what failed and "Retrying in 0.6s."; the next real reply settles it, a turn that ends with it running marks it failed or stopped in `decide::finish`). A stopped turn ends with a "Run interrupted {reason}" work line (reason from the `Interrupt` item). An empty thread shows an icon, "No messages yet" and "Send a message to start the conversation.". The question card's heading is "Question" with the topic (or "{provider} needs an answer" / "The agent needs an answer" when the header is generic, "Question 2"), and the question itself when folded. Compaction notices are work-log lines (icon plus text) instead of dividers. `ochre-fake-claude` takes `retry:<n>[:fail|:hang]`.
- Item 10: a Subagents right-panel tab (add menu "Subagents", key A, the empty-panel launcher, palette "Show subagents", the Lineage heading's "Open subagents in panel" / "Close right panel" button) listing the thread's subagents with `relation_row`, a count footer and "No subagents yet"; the proactive-panels setting is now "Open subagents, pull requests, and changes panels proactively" and opens the tab when a subagent starts.
- Item 11: `:skill-name` expands a local skill's instructions into the draft (new host method `skill_text`, Read scope; only skills with their own folder under `~/.claude/skills` or the project's `.claude/skills`; Send waits while it reads); in full access on this machine a file over 50 MB is inserted as a path mention instead of an error.
- Item 12: "Open diff" on a chat file link's menu (the newest turn whose loaded diff lists the file, exact workspace-relative path); the diff panel opens on the scope picked last (Changes, Uncommitted, Latest turn) for a thread with no pick of its own (session only); a "Hide Terminal" button ends the drawer's action bar, and the drawer's top edge is drawn at 17% of the text color; Git actions are hidden by default in thread details.

Not ported, with reasons:
- Item 9: "a pending approval shows as one card": Ochre's approvals were cards in the composer already. "Questions waiting on you" is the Workflows inbox's.
- Item 10: expanded tool rows reusing the background command box (cosmetic), subagents inline with the work rows (Ochre keeps them outside the "Worked for" fold, in order; moving them would change every subagent tree).
- Item 11: "Quote selection in composer" from the file viewer (needs a text selection across virtual rows and a new "File excerpt" context format the model is told about; line comments cover citing lines), the image resizing setting (Ochre does not resize attachments), queued messages' token counts (those are the thread details' context tooltip upstream), "Click to queue / steer" hints (already T3's tooltips since batch 4).
- Item 12: "Open in new tab" (Ochre's file tabs are always kept; there is no preview tab to replace), Copy folder path / commit SHA / issue link / browser URL (they belong to the Cmd+Shift+C `thread.copyReference` command, batch U1), Find in terminal (the window holds only the visible rows; a search over the scrollback needs the host terminal), Cancel for Push and Commit & push (the engine runs the push to the end and has no cancel; a button that only hid it would lie).
- Wire/engine additions: `skill_text` method, `ItemKind::ProviderRetry`, `open_threads_at_last_user_message`. Strings: T3's own translations where its newer catalog has the sentence (from `origin/main`, now through the generator), five machine translations for the rest.

## R0: fixes for lost files, git work and conversations (branch `fix/r0-r1`, 2026-12-21)
From the second T3 delta survey. Each was reproduced by a failing test first, with real git on Windows or `ochre-fake-claude`.
- Revert after a rename that changes only case (T3 #50743): `git restore` deletes the file it just wrote. T3 runs the restore again, which works because it also restores the index; Ochre leaves the user's index alone, so a plain second pass would delete the file again. `restore.rs` writes the missing files back with `--overlay`, which never deletes. The sweep of untracked files also folds case now (an untracked folder renamed only in case was deleted).
- Revert and ignored files added with `git add -f` (T3 #60876): captures and working-tree diffs seed the scratch index with them. Checkpoints made before this fix still lack such files, so reverting to one still deletes them.
- Not handled, same as T3: a file that was ignored and untracked when the turn began, and that the agent itself adds with `git add -f`, is not in the Before checkpoint, so a revert deletes it.
- Revert in a workspace that is a subfolder of a repository: checkpoint paths are read with `--full-name`.
- `local_status` drops an upstream whose tracking ref is gone, as T3 does (an unborn branch keeps it), so push really pushes. `VcsStatus::ahead` of a branch without an upstream is now what the default branch lacks (T3's rule); it was 0, which disabled Push for every branch that was never pushed.
- Multi-repository launches compare branch names without case (T3 #61279). A branch is deleted after a failed launch only when no name that folds to it was there before.
- A pull request whose head repository is unknown comes from a deleted fork (T3 #47947) and is checked out as `pr-<n>-<branch>`. GitLab says so with a missing `source_project_id`. Azure DevOps, GitCafe, Origin and TanStack name only forks, so there a missing name still means the same repository.
- A Claude session that restarts its process goes on with the conversation it had, not with the one its thread started from.
- `html_render` and `html_preview` read local images only for full-access threads (T3 #49265). The check is in the facade, on the references found, before any file is touched.

## R1: Claude session safety (branch `fix/r0-r1`, 2026-12-21)
The rest of the survey's Claude batch (efc6af690, a steer during a long command, came with V1 below). All items reproduced first; tests in `crates/ochre-engine/tests/claude_session.rs` with new `ochre-fake-claude` prompts.
- Steers: an unread steer no longer holds a turn open after a stop, a crash or a new turn. A stop also sends `cancel_async_message` for it, so Claude Code does not answer it later as a turn of its own (older versions refuse the request, which is ignored). A stop also ends a turn that only waited on `background_wait` tasks: Claude Code had already sent its result. When a write to Claude fails, the process is killed and its output read to the end, so the turn fails with the real reason.
- Gone conversation: "No conversation found with session ID" (a `result` error or stderr) fails the turn and sends `ResetSession`; the next message starts a new conversation with the thread's history, as T3. A native fork keeps its own fallback.
- Launchers (`provider/claude_shim.rs`): a `.cmd` is never run when its program can be found (npm and pnpm, native or Node.js; WinGet), so arguments never pass through `cmd.exe`. A hand-written wrapper whose program is unknown still cannot start a session; the error now says to set the path of `claude.exe`. Used for sessions, text generation and the catalog probe. `--version`, sign-in and update still run the launcher: their arguments are fixed.
- Turns Claude starts (`WakeTurn`, as Codex and Muse): the main agent speaking (`message_start` or a real assistant message) or a permission request opens one when no turn runs. A turn opened only by a background agent's request gets no `result` on a stop, so the session ends it and refuses the request. A result of a finished task with nothing in it (`num_turns` 0, origin `task-notification`) ends no turn.
- Model switches: `model_refusal_fallback` (not `local`) and `informational` with `model_restriction` change the thread's model (`Command::RecordModelChange`, only while the thread still has the old one) and leave a "Model changed" notice with Claude Code's sentence. T3 also shows every other warning-level `informational` message; Ochre does not yet.
- MCP servers and disabled skills are compared before each turn (`SessionInput::Tools`). A changed set restarts the process on the same conversation, but not while it has background tasks, or once Claude used `CronCreate` or `ScheduleWakeup` in it, since those live only in the process.
- Handoff budget: with known usage only 16k tokens are reserved for work (T3 #48610).
- Usage limits: the survey's unconfirmed loop is real. A resume that is refused without a future reset is retried after 2, 5 and 15 minutes, then left (T3 #33737). The count is in memory, so a restart starts it over.
- Not ported: T3's list of Claude's cron jobs as background work with a Stop for them (e75ea8d59): the strip above the composer lists tasks, commands, monitors and subagents only. Their turns do appear now. Stop does not cancel a cron job.
- Known gap: when Claude starts a turn itself in the same instant a user's message is written, the first `result` ends the user's turn early; the real answer then shows as a turn of its own instead of being lost.

## T3 delta U4, engine half: thread groups, moving a thread, a missing workspace (branch `t3delta/u4-engine`, T3 `origin/main` b0d4a7d3e27)

Everything under the UI for items 5 and 6 of the delta survey; the UI is in "T3 delta U3 and U4, the UI" below. New summary and thread fields are left out of the JSON when empty, so old homes, old event logs and `settings.json` keep their bytes (`store.rs` `a_home_from_before_thread_groups_loads_and_replays_unchanged`, on a home dumped by the build before this).

**Thread groups.** As in T3 there is no group entity: `Thread.group: Option<ThreadGroup { id, name, icon: Option<ProjectIcon> }>`, a copy on every member, joined by id, across projects. Pin, order, count and status are derived from members; collapse and tint are the viewer's settings. It is a Labs beta, off by default: `Settings.thread_groups_enabled` (T3 `threadGroupsEnabled`). Off means groups are hidden and every group command is refused, and threads keep their group. Other settings: `thread_group_tint` (T3 `sidebarThreadGroupTint`), `thread_groups_toggled` (T3 local storage `collapsed-groups`).
- Core `thread_group.rs`: commands `SetThreadGroup { thread_id, group, expected }`, `EditThreadGroup { group_id, group }`, `JoinSpawnedThread { parent, child }`, `CreateThread.group`, `ForkThread.grouped`. They emit `ThreadUpserted` for the threads that changed and nothing else (no new `Event` variant), so clients get those threads' events and summaries only.
- Rules kept: an agent-started thread joins its parent's group and an ungrouped parent takes a new one named after it (`thread_launch`, `create_threads`; not on a replayed launch); a fork does the same; subagents, side chats, delegated tasks and workflow threads never do. A thread added to a group whose open members are all snoozed is snoozed until the latest wake, unless it needs the user, failed or has a queued message. `expected` guards against a stale page.
- Wire: `thread_group_set` (`GroupSetParams`) and `thread_group_edit` (`GroupEditParams`), both `Operate`; `LaunchParams.group`; `Slices.thread_groups` (the switch, also for sessions that may not read settings).
- Client: `thread_groups_enabled()`, `set_thread_group(id, group, seen)`, `edit_thread_group(group_id, group)` (rename, icon, ungroup), `launch_thread_in_group(..)`. Pin, settle and snooze of a group are `shelve` per thread.
- List logic, pure, in `ochre_wire::thread_groups`: `place_pinned`, then `adjacent(threads, groups_first)` per section (`true` except Pinned and Settled), then `layout(section, threads, &Context)` -> `Row::Heading(Heading)` / `Row::Thread`. `Heading` has the most urgent `status` (only while collapsed; one pass over that section), `pull_requests` (distinct linked PRs), `threads`, `partial`, `active`, `shared_wake`. Also `icons`, `listed` (groups to offer in "Add to group"), `unpin_targets`, `is_collapsed`, `toggle_collapsed`, `status_of(summary, Rolled)`; `ochre_core::group_name` cleans a typed name and `ThreadGroup::new(name)` makes a group. `Rolled` is what the sidebar already works out (`side_chat_ui::rolled_need`, and whether children or background tasks still run). A grouped thread never goes to the Working shelf. The boring sidebar shows headings in its shelves, not inside project folders, as T3.
- MCP `thread_group` (T3's description, minus linked machines), listed only while the switch is on; `thread_list` and `thread_read` show `group` only then. CLI `ochre thread group <thread> --name .. [--id ..] [--icon .. --color ..]` and `ochre thread ungroup`.
- T3 UI to copy: `apps/web/src/components/sidebar/SidebarThreadGroup.tsx`, `ThreadGroupDialog.tsx`, `ThreadGroupIconEditor.tsx`, `ProjectFavicon.tsx` (`ThreadGroupIcon`), `Sidebar.tsx` and `Sidebar.logic.ts` (drag into, out of and between groups, destinations of "New thread in group"), `threadActionMenu.logic.ts`, `hooks/useThreadActionMenu.ts`, `lib/draftThreadGroup.ts`, `chat/useComposerSend.ts` and `useMultipleModelSend.ts` (the draft's group on send), `settings/LabsSettingsPanel.tsx`; words in `docs/user/thread-sidebar.md`.

**Moving a thread, and a missing folder.**
- `Client::move_thread_workspace(thread, WorkspaceTarget)` (`thread_move_workspace`, `Operate`) -> `MovedWorkspace { project_id, cwd }`. Targets: `Project { project_id }` ("Move to project...", also back to its own project's folder), `Scratch` ("Continue without project"), `Directory { path }` ("Choose folder", this thread only), `ProjectDirectory { path }` ("Change project folder", every thread in the project folder; only while the old folder really is gone). Errors are T3's sentences, to show as they are.
- Rules (core `workspace.rs`): refused with open or queued turns or a pending request, for archived threads and subagents, for a side chat leaving its project, for an archived or deleted target, for a folder that is not there, and when the thread moved since the caller looked. The conversation, link and linked PRs stay; files stay where they are; the provider session stops and the next message runs in the new folder; scheduled tasks that continue the thread follow it. A moved-to folder is a `WorktreeRef` with an empty branch, as No project threads have. Commands `MoveThreadWorkspace` and `RepairProjectRoot`; events are the existing upserts.
- `Turn.checkpoint_root`: the folder a moved thread's older snapshots belong to. A single turn's diff is still read there, the whole-thread diff covers the current folder only, and "Revert files too" refuses such a turn.
- Missing folder: each turn start checks the folder (also under a live session), first recreating Ochre's own worktree as before. A folder still gone fails the turn with T3's message (`t3_workspace_missing` is T3's *error code*, not an MCP tool as the survey guessed; Ochre keys on the message, `workspace::missing_workspace_path`). The failure holds the queue. `ThreadSummary.workspace_missing: Option<WorkspaceMissing { turn_id, path }>`.
- For the UI: when `Client::missing_workspace(id)` is `Some` (it compares with the folder the thread works in now, so a repaired project clears it), call `check_thread_workspace(id)` once per `turn_id` and on "Check again". While `missing`, show the warning at the end of the conversation and block send, steer, "send now", compact and resume, still allowing queued-message edits; an error from the check blocks nothing. As in T3 the pause is the client's: the engine takes a message and fails it again. `WorkspaceCheck` says which buttons to offer (`change_project`, `can_move`, `can_leave_project`).
- Resume: `resume_queue` sends the message the agent never got, reusing its turn, then lets the queue go on. `AppState::can_resume` must also be true when the last turn failed this way and the folder is back, and `resume_thread` must then call `resume_queue`, not send "Continue where you left off.".
- T3 UI to copy: `chat/ThreadWorkspaceDialog.tsx` (warning and dialog), `state/threadWorkspace.ts`, `ChatView.tsx` (`missingWorkspace`), `chat/QueuedRunsControl.tsx`, `chat/useComposerSend.ts`, `sidebar/SidebarProjectFolderHeader.tsx` (drop a thread on a project folder), `threadActionMenu.logic.ts` and the command palette.

Different from T3 on purpose: grouping a started thread is one command instead of T3's launch batches with undo; `thread_group_edit` changes all members in one commit, archived ones included; a move does not wait for a snapshot still being taken (it is recorded under the folder it was taken in); resume reuses the failed turn. T3 refuses a move while messages are queued, held ones too, so the warning's buttons fail until the queue is empty; kept. Not ported: groups across linked machines, the phone list's per-row differences (`threadGroupRows`), T3's refusal of a folder that only holds worktrees. No MCP tool or CLI moves a thread, as T3 has only the RPC. Turning a No project thread into a project now leaves side chats out, as T3.

## Reliability: leaked temp folders, the doubled sidebar, reconnects (branch `fix/reliability`, 2026-12-21)

**Temp folders.** A full test run left 676 folders in the temp folder. Two causes, both of the same kind: a folder was removed while the engine still had its database open, Windows
refuses that, and `TempDir` drops the error.
- The engine never went away, not even with its runtime: `Inner` owned the workflow engine, whose `Platform` (`App`) owned an `Ochre`, which is `Inner` again. `Inner` holds a
  `WeakEngine` now and the workflow task owns the engine, so everything closes with the runtime. In the shipped app this only mattered at exit.
- A `TempDir` in a `#[tokio::test]` is dropped at the end of the body, before the runtime. `ochre-testdir` (dev-dependency) gives `tempdir()`, `labelled()` and `keep(runtime)`: the folder goes
  when the test's thread ends, after the runtime, its tasks and its agents, and a folder that still cannot go is named on stderr. **Use it in every test that opens an `Ochre`**;
  `tempfile` is fine for the rest. A full run now leaves one entry, Git Credential Manager's own marker folder. It replaced `ochre-ui`'s own version and that one's sweep of old folders.
- `ochre_terminal::Terminal` ends its shell when it is dropped; before, a terminal dropped without `kill` left the shell running in its folder. The engine always killed its own.
- `ochre-ui`'s unit tests name agent binaries that do not exist: with none named they started the machine's real `opencode`, which unpacks libraries into the temp folder.
- Shipped code: the one-shot folders of the Codex and Muse text generators and Pi's suggestion share `scratch_dir::ScratchDir`, which also cleans up when the call is cancelled and waits
  for a killed CLI to let go. The other temp files (commit index, trace, `gh`/`az` bodies) are removed on every path but a crash.

**`prompt-suggestion` and its extra rows** was the harness, not the client. With `OCHRE_RUN_DIR` set (every parallel agent sets it) `run-all.sh` never cleared the folder, and its own default folder
went with a plain `rm -rf` whose failure nobody saw. A second run over the same folder seeded `home8` again, so every thread was there twice (12 in the database, not 6), the pinned and
settled ones too, and both `prompt-suggestion` trees were DIFF: the old script over a used folder does that every time, the new one is SAME over the same folder. From a clean folder 14 runs of
seeding and looking under 24 busy loops, 14 more of the window alone, all SAME, so load is not it. The window cannot list a thread twice either: the replica and the rows are keyed by
thread id. (The trees of the original two bad runs were not kept; the symptom is the same.) `run-all.sh` now clears what it seeds, waits until a stopped owner is gone, stops its owners when it is
interrupted, and ends with the PIDs to stop when something of an earlier run cannot be removed; the per-mark copies of a home go through the same check.

**Reconnects.** See the ADR-033 amendment. Tests over real sockets in `ochre-host/src/ws_tests.rs`: an answer lost after the host acted, a request the host never heard, an owner that restarted, the roles
back with the shown tabs and a fresh page link, and a reconnect that leaves another window's role alone.

## Where the three re-send paths meet (merge of `fix/r0-r1`, `t3delta/u4-engine` and `fix/reliability`, 2026-12-21)
Each works at its own level, so none repeats what another sent:
- The client repeats a *request* whose answer was lost, and the host runs it once (request keys). It never looks at turns.
- `ResumeQueue` sends a *turn* again only while it is the thread's last, failed for its missing folder and never started (`State::unsent_turn`). It reuses the turn, so a second resume finds nothing to send. A turn that died with the agent, was stopped, or lost its conversation started or failed for another reason: it is not sent again, and a new conversation gets it in the history.
- A steer the agent never read is withdrawn and not sent again by anything; it stays in the transcript.
- A fork whose folder was gone took the "Native fork failed" fallback, which sent the message twice into the missing folder and gave up the branch. It now waits for Resume like any other thread.
Tests: `ws_tests.rs` `a_message_that_found_its_folder_gone_reaches_the_agent_once_though_answers_are_lost` (send, move and resume each lose their answer), and the last three in `ochre-engine/tests/claude_session.rs`.
Still open, by design of U4: a new message sent while the last one waits for its folder takes its place; Resume then sends only the newer one, and the older one stays in the transcript as failed. The pause that prevents it is the client's and comes with the UI half.

Harness notes from the merge run: a run that crossed midnight differed in every tree with a thread row ("yesterday at"); `OCHRE_UI_SAME_DAY` ended that. On a machine at full load the refs of `branch-toolbar`, the changed-files row of `clear-compact` and `prompt-suggestion@hint`, and `stop-key` (the stop lands before the agent started, so the row says "before provider start") can differ, and a seeding command can give up after 15 s, which shows as SKIP on scripts that have a baseline. `branch-toolbar` and `auth-terminal` read what earlier scripts left in the main home, so `OCHRE_ONLY` must name those too.

## R5 and R8: pull requests, code hosts, files, import and HTML (branch `fix/r5-r8`, 2026-12-21)
Every fix came from the second T3 survey; each has a test that failed before it, except where noted.
- Pull request tools: `pull_request_create` looks for an open request into the same base only (`source_control::open_pr_into`). A merge that worked but could not be read back answers `state: null` with a `note`. Linking a linked request again reads its state, unless a watch keeps it current.
- Git actions hold on to the branch they started on: a commit, push or pull request step stops with "<branch> is no longer checked out" when another client switches the checkout. `vcs::push` pushes `refs/heads/<branch>`, not `HEAD`. `vcs::commit` looks again after staging (T3 #47526, added when the branches were merged).
- A branch with no remote-tracking ref (single-branch clones) is checked with `git ls-remote` before its pull request opens (`vcs::check_published`).
- `vcs::pr_template` lists only the root, `.github`, `docs` and template folders. It used to list the whole repository and give up past 100 KB. As T3, single files in all three places now come before template folders.
- `LineComment` has `old_path` and `other_line`; only GitLab uses them. GitLab needs both numbers for an unchanged line. Ranges on GitLab are still sent as their last line (T3 also sends `line_range`).
- Forgejo: a label edit reads the organization's labels too, and removing one of those replaces the label set, because Forgejo 17 refuses to delete it by id. An issue opens on its newest 50 comments, and a comments cursor is `<epoch ms>.<id>` of the oldest one shown. Required check patterns follow gobwas/glob; a pattern with braces inside braces, or `*` or nothing in a brace option, still holds the request pending, as in T3.
- `link_issue` honours `project_id` (it was documented but ignored) and refuses an issue that project cannot show. Issue keys compare without case, so links stored before stay valid. Only the comparison has a test; the upper-casing in the tool does not.
- Background settings: values that happen to equal another preset stay custom over the chosen policy. A test expected the old behaviour and was changed.
- HTML pages: `find_local_images` walks tokens like T3's. Text bodies (`textarea`, `title`...) and text attributes (`alt`, `title`...) never name an image.
- Content search: regular expressions go to `git grep -P` (PCRE, so `\d` works), or to `-E` when Git has no PCRE. Files over 10 MiB are left out as arguments; when too many exist for one command line, the largest go first.
- Import: Claude's `queued_command` attachments are user messages. Threads imported before are not re-read unless their transcript changes.
- Servers: a process in the agent CLI's own process group is the CLI's (stdio MCP servers). Windows has no process groups, so there an MCP server that listens on a port still shows, as in T3.
- Not applicable: T3 #48414 (an Azure default branch that ends in a non-breaking space).

## R6 and R7: ACP, Pi, Muse, usage, schedules, workflows (branch `fix/r6-r7`, 2026-12-21)
From the second T3 delta survey; built on `fix/r0-r1`. Each fix has a test that failed first, except where the test needed the fix to compile (unknown cache savings, the least number of picks, workflow clock changes) and two that have none: Pi's full-width dollar pattern and the order of Antigravity's `ResetSession`. New tests: `crates/ochre-engine/tests/acp_session.rs` and `tests/scheduled_tasks.rs`; `ochre-fake-acp` and `ochre-fake-pi` have new prompts and switches (see their headers).
- Plan mode on ACP agents (T3 #60475): the only thing that told such an agent to plan was a note in the prompt, and a prompt that began with a path went without it. A prompt is now a command only when `handoff::is_slash_command` says so, and four more ways to lose the note are closed: it is sent again when the agent cancelled, refused or failed the prompt that carried it, or compacted or cleared the conversation; a steer into a turn that began with a command carries it; a side chat's first message no longer loses its context to a leading path.
- An ACP agent with a mode of its own for planning (`plan`, `architect`, Copilot's `#plan` URL, or a `collaboration_mode` option) is put in it (T3's `isAcpPlanModeId`). It wins over the mode picked for the thread. A resumed session is taken out again when the thread leaves Plan mode; Ochre does not remember the mode from before, so it picks `default`, `build`, `code` or `agent`, else the first that is not a plan mode.
- Known gap, as in T3: a real slash command in Plan mode goes as typed, so an agent without a plan mode of its own is not told to plan until the next message. Edits still ask, since Plan starts OpenCode, Kiro, Grok, fx and Antigravity in their asking mode; a registry agent asks by its own rules.
- Pi and Muse have no Plan mode. A thread, schedule or workflow step that asks for one there runs as Supervised (`start_session` falls back), so edits ask. `delegate_task` refuses it by name.
- ACP sessions: a model the agent refuses (or quietly does not take) becomes the thread's model through `RecordModelChange` (T3 #60319). Found on the way: a process that died started a new conversation (the same bug as Claude's in R0), a stored session the agent no longer has failed every message, and Antigravity's `ResetSession` came before the turn's end and was refused. Now a lost session fails one message and the next goes on with the history.
- ACP forms: choices that share a title show their values, an empty choice shows as `""`, and `minItems` is `Question::min_selections`. The card then hides its text field and waits for enough picks, and `RespondRequest` refuses fewer from the CLI or MCP.
- Usage prices: `alias_of`, a maker's alias over a reseller's price, three more first-party names, and entries that only differ in tiers they leave out. A missing cache-read price now makes savings unknown: the page says "Unavailable" or "(partial)" (`Bucket::priced_cached_input`; a host without the field reads as unavailable).
- Usage scan: cache version 3 (Pi and OpenCode files are read once more). `list_files` walks linked folders after their parents, each real folder once. Codex's `archived_sessions` is part of its root (`Root::archive`). A file is resumed only when its file number is the same (`winapi-util` on Windows).
- Schedules: a first run binds its thread before the message goes out, and startup recovers the binding from the marked turn. An interval edited during a run keeps the slot the edit saved, also after a restart. The held-queue warning goes once that message completes or joins a turn. `skew_task_clock` moves the scheduler's clock in tests.
- Webhooks: the query is kept as sent and decoded when a value is looked up, so `{{request}}` still shows the original line. Form names are flat; a repeated name gives its first value everywhere. A JSON body sent with a form content type (curl's default) is still read as JSON, which T3 does not do.
- Workflows: new issues and pull requests must be newer than the trigger's first look (`since`, `newest` in its state), not just unseen; T3 instead pages back by update time. A cancel during an agent's start stops the agent. Infinite sleeps are an error and an infinite signal ttl never expires. Helper files are part of a definition's stamp. Also fixed, not in the survey: `daily` used today's UTC offset for the next day, so the run after a clock change was an hour off, and a missed day skipped a time that was due now.
- Not done: a steer Codex never read is lost after a stop (T3 #54670). Codex is supported, so this is open work.

## N1: new models and tools (branch `fix/r2-r3`, 2026-12-21)
- The built-in `ochre-engine/resources/model-manifest.json` (until the download was ported, `claude-models.json`) is T3's manifest as of 2026-12-21 (#62362): Opus 5.6 and Sonnet 5.6, Opus 5.6 the default, `opus` and `sonnet` now mean 5.6. The file also carries each model's context window, which now wins over the one Claude Code reports. T3's manifest has no prices; both apps take them from LiteLLM's table.
- **A Claude thread always has a model** (`claude_default.rs`, one hook where every command passes). A thread created, switched to Claude or reset without one is given the catalog's default, and the session passes it, as T3. So launch, resume, delegated tasks, schedules, workflows and side chats all run what the picker shows, and a later change of the catalog's default moves no thread. Two exceptions:
  - `ANTHROPIC_MODEL` in Claude's provider environment (or Ochre's own) stays in charge: no `--model` for a thread that never chose one, and the picker's default is that model (`ModelList::default_from_env`). A value kept in the secret store is listed as "Default", not shown.
  - A conversation an older Ochre started without a model goes on without `--model`, so it does not change model behind the user's back. Until its next answer the picker names only Claude; then the model Claude Code reports in `init` becomes the thread's, is shown and is passed from there on. No "model changed" divider is drawn for it.
  - Not covered: a `--model` in the provider's launch arguments. It still comes last on the command line, but the picker does not know it. T3's picker does not either.
- `thread_list` with `client_request_id` (T3 #57518) knows only launches since Ochre started, like the retries it shares its memory with.
- `ochre usage limits|tokens|cost` and the MCP tool `usage_read` (T3 #13920) count days in this computer's time zone, where T3 takes UTC: Ochre's usage cache is summed by local day.
- Bitbucket Pipelines logs and re-runs (T3 #58527): `CheckRef` carries no commit, so `BitbucketHost` remembers the commit of each check it read, by link.
- Tool rows while Claude writes the call (T3 #58583): Claude only. Not for `mcp__ochre__*`, whose rows are pages, messages and cards. T3 does the same for Codex file changes and Pi; not ported.

## R2: revert and commits (branch `fix/r2-r3`, 2026-12-21)
Every item was reproduced by a failing test first, with real git (`crates/ochre-git/tests`).
- The commit step is `ochre-git/src/commit.rs`. It stages into the real index, as T3 does, so hooks see what they expect; `IndexSnapshot` puts the index back when nothing was committed and keeps what others staged meanwhile. After a commit of selected files the index follows what hooks changed, except files the user had staged.
- **Junctions (not from a T3 commit).** Git for Windows walks through a junction as if it were a folder. A revert deleted files in whatever an agent had linked into the worktree. `restore.rs` `settle_links`: a junction younger than the checkpoint, or with nothing behind it in the checkpoint, is taken off first; an older one is left alone with everything behind it, so changes made through it are not reverted. The age is compared in whole seconds. Captures still record files behind a junction, as before.
- A turn without a closing checkpoint ends where a later turn began; a Claude process that dies now takes one.
- `refs/ochre/fetch/*` are short-lived refs for fetched pull request heads.
- Found on the way: `symbolic-ref --short` says `heads/main` when a tag is called `main`.

## R3: worktrees (branch `fix/r2-r3`, 2026-12-21)
Tests: `ochre-git/tests/worktrees.rs` and `cleanup.rs`, `ochre-engine/tests/worktree_safety.rs`.
- **Never call `git worktree remove` on a folder that still exists**: it forgets a worktree it could only half delete, and before Git 2.54 it deletes what a junction leads to (on an older Git, the test lost the linked file before the fix). `ochre-git/src/removal.rs` makes Git's checks, renames the folder aside, or moves its files one by one when something in it is open (T3's way), undoes that when a file is held, deletes the copy, and then lets Git drop its record. A crash in between leaves a `<worktree>.removing-*` folder, which the cleanup report lists as unused.
- `checkout_guard.rs`: branch switches, "commit on new branch" and "check out here" wait for every thread in the checkout. `git pull` is not guarded, as in T3.
- Held settle actions are in memory: a restart drops them (T3 stores them).
- "Delete the worktree too?" for a multi-repository thread removes the whole task folder since `feat/leftovers` (see there).
- Folders an older build left half deleted are not repaired: `restore_worktree` still leaves a folder that exists alone.
- A squash-merged fork checkout is recognized by its branch name `pr-<n>-<branch>` and the head commit; T3 records the pull request in the branch's Git config.
- Harness after this branch: trees that name the default model or list models read 5.6 instead of 5.5 and need a new baseline (`model-picker`, `new-thread-picker`, `muse`, `settings-scroll` and others with the composer). `provider-switch.json` names a model by its id. On a busy machine the seeds can stop the owner before the first turn's closing checkpoint, which drops the `diff-<turn>` row from the first home's trees.

## T3 delta U3 and U4, the UI (branch `t3delta/u3-u4-ui`, 2026-12-22, T3 `origin/main`)

**Controls whose engine half was waiting.**
- Schedules (`schedules_ui.rs`): Delivery (only when the task continues one thread), Gate script, "Queued", three example tasks on the empty page (`empty_page.rs`).
- **Force stop.** The engine remembers a stop until the agent's turn really ends (`stops_asked`, `unanswered_stop`, `stop_confirmed`), because the record says "interrupted" at once. The window offers Force stop
  after 10 seconds without an answer (`now_rows.rs`). This memory is not stored: after a restart nobody asks any more, and the agent process is gone too.
- Usage: provider limits fold, can count up from used, and tokens show thinking. Debug builds take made-up limits from `OCHRE_FAKE_USAGE_LIMITS`, so a headless run never asks a real account.

**Moving a thread and missing folders** (`workspace_ui.rs`): "Move to project..." in the thread menu, by dropping a row on a project folder of the boring sidebar, and the warning with its folder browser (the palette's, `Browse.folder_for`).
The warning appears once a turn has failed for the folder, as in T3, not on opening the thread.

**Thread groups** (`groups_ui.rs`, `sidebar.rs`; Labs, off by default).
- One drag resolver (`Landing`, `Hit`, `resolve`) decides every drop, from positions worked out once when the drag starts; the unit tests in `sidebar.rs` pin it. Do not add a second path for a new drop target.
- Rows build their context menu when it is opened, not for every row on every frame.
- Scrolling 2,000 active threads (debug builds, busy machine, four interleaved runs, median frame CPU): main 66-70 ms, this branch 53-58 ms, with 200 groups 60-65 ms. No release build was measured.
  `synth_home`'s threads are old, so Ochre settles all of them on first start and the sidebar is empty: clear `settled_at` and turn auto-settle off before timing it.
- Everything a drag does has a menu row; Alt+Up and Alt+Down move a focused pinned row or heading (Ochre only, T3 has the drag alone).
- Different from T3: Ochre's Active section has no order set by hand, so a heading there cannot be dragged, only one in Pinned. A group in Active takes the place of its first thread and can move when that one settles.
- A draft carries its group and has its own stored text per group. A draft for several models that comes back after a failed launch has lost its group.

**Sidebar and Settings details.** Recent searches (this device only, `recent-searches.json`), navigation entries that can be hidden, Archive search, notifications "Only when a thread needs you", files dropped on a row go to that thread's composer.
A press blurs the search field before the row's own press arrives, so the recent searches stay while the pointer is over them (`recent_hover`).

**MCP servers of the agents** (`ochre-engine/src/agent_mcp.rs`, Tools page). Reads the global configs of the agents on this machine and offers the servers it finds. It never writes to them. A value is copied only when it is a
reference to an environment variable; every other header and environment value is left out and named in the dialog as "to fill in". Secrets in arguments and URLs are left out too, which T3 shows as they are: Ochre's
list is logged and drawn in more places. The host method `agent_mcp_servers` needs Admin.

**Not done from U3 then, built in `feat/leftovers`** (see there): items 20, 30 and 31, an OAuth client registered by hand, turning off an agent's own server, and T3's text for missing Bitbucket credentials. The prompt suggestion text leaves out T3's "Space on mobile".

Harness: an eleventh home (`run-all.sh`) has a group across two projects and a project whose folder is gone; `mcp-import` runs with a made-up profile (`seed/agent-*.json`).

## Chat, Git and composer batch (R9 and N2 of the second T3 survey, branch `fix/r9-n2`, 2026-12-22)
**Timeline (`view.rs` `TurnRows`, `turn_fold.rs`).** A turn's rows are built in the order things happened; before, every user message went first and only the last text stayed out of the fold. `turn_fold` is
T3's `turnFoldReplies.ts`: which replies stay beside the last one. Work after a steer folds under "Continued for", keyed `fold-<turn>-<steer>`; `view::fold_over` names the fold an item is under (find opens
it). It works on the items before tool visibility hides any, and only for turns with two replies or more, so it costs an ordinary turn nothing. Left out, with why: T3's `phase` (Ochre's items do not keep
Codex's commentary phase, so a long commentary before "Done." can stay in view) and its wake runs (Ochre does not fold a wake's turn into the one that started it). A stopped last turn still folds under
"You stopped after", where T3 leaves it open until the next turn: that was so before and was not part of this batch.

**Pasted keys (`pasted_secret.rs` finds them, `pasted_keys.rs` is the UI, `Ochre::store_pasted_secret` saves).** `paste_keys` runs before the field's own paste, so a key is never in a `TextEdit`, an undo step or
the drafts file. It waits in `AppState::keys` by draft key, in memory only, and neither the module's types nor `StorePastedParams` print it. The file is one of `<home>/secrets/files`, written and swept like an
answered secret card's (owner-only where the platform has modes; on Windows the user profile guards it, as for all of Ochre's secrets). The message carries T3's sentence with the path, which
`commands::chips` reads back into a chip, so drafts, the stash, recall and Edit from here keep it. A failed save shows no reason, since an error could quote the key. Anything new that takes a composer's
paste has to go through `paste_keys` first.
Differences from T3: "Add a secret" takes a typed value only, not a 1Password reference (the agent's card has none either, and secret providers are behind a preview flag); a key pasted in a question's answer
shows its chip in the composer below rather than in the question; a sent key is a plain chip without T3's lock.

**`/fork` (`fork_command.rs`)** and the fork button under a reply now open the fork, as T3 does, unless the user went elsewhere meanwhile.
**Pull requests.** `pr_linked_elsewhere` hides a shared checkout's pull request on the threads that did not link it. `Permissions::approval_advisory` is for the header's Approve button too (U3 item 20): use the same note.
Quick actions show and act only while Shift is held; they used to show on hover and merge on one click.
**A pairing link for this machine only** keeps the link (it works in another app here) but shows no QR code; T3 drops both.
Masking sensitive details while screen sharing (N2 item 9, Labs) is in `feat/leftovers`.
**Harness trees this changes on purpose** (101 of 169; baselines not re-recorded here): every tree with a composer (the attach button says "Attach" now that it also adds a secret, as T3's); a plan shows where it
was proposed instead of after the text that followed it (`save-plan`, `plan-ready@end`, `sidebar-drag@mid`/`@end`, `thread-switch@second`/`@history`, `recent-threads@list`/`@next`/`@cancelled`, `project-add@sources`/`@browse`/`@typed`);
`fork@forked` shows the fork, which opens; `pr-page-edit@hover` has no quick actions without Shift. On a busy machine a seeded thread's checkpoint or branch name can come too late for its tree
(a missing `diff-<turn>` row, "Select ref"): each tree that did was clean but for the change above when run again, except `diff-turns@row`, which
kept showing "Reading changed files…" and does so with the binary from before this branch as well.

## R4 and Codex: turns, the queue, delegated tasks and agent tools (branch `fix/r4`, 2026-12-22)
The survey's R4 rows and the Codex work notes had skipped. Tests: `ochre-core/src/turn_tests.rs`, `ochre-engine/tests/turns.rs` (orders forced by the fakes: `ask` holds a turn until it is answered, `ochre-fake-gh` waits while `<state>.hold` exists), `codex.rs`, `ochre-mcp/tests/thread_run_tools.rs`.

**Who gets what, once.**
- A delegated task's result comes from the running turn, else the next queued one, else the last that ended; messages in a *held* queue are passed over (T3's `delegatedTaskResultRun`). So a failed or stopped task reports that, and a follow-up an agent sent reports its own result when the queue is resumed. `Thread.track.task` keeps both facts: `follow_ups` (turns that still owe a result) and `wakes` (the parent's turns that carried the latest one).
- `Command::WakeParent` sends the result and notes it as handed over in one commit. A wake whose agent never started is sent again after 5 and 30 s, not when the folder is gone (Resume sends that turn) or the provider is off. At start-up, and when the event channel overflowed, `sweep_tasks` hands over what ended in the last 24 hours and was missed.
- `steers.rs` knows who wrote into a running turn. A session reports steers its agent never read (`SessionOutput::SteersUnread`, ahead of `TurnFinished`; with `ended: None` when the steer crossed with the end of its turn, which every provider reports and which used to lose the message). After a normal end or a restart by `thread_send`, the message moves to a turn of its own ahead of the queue. Stop drops a person's steer, as before, and tells an agent that sent one. Ochre's own notices are kept, held, after a Stop or a crash. A steer in a turn that broke stays in the transcript (the R1 rule).
- Codex (T3 95b847df7): it can take a steer and drop it, so only its recorded user message (`clientUserMessageId`, Codex 0.166 and later) proves a read. Ochre sends an unproven steer again only after this Codex has echoed a name at least once; otherwise it would risk sending it twice. A refused steer is always sent again. Unlike T3 the restart prompt does not carry the steers: they are the next turn.
- Launch notices join the caller's running turn; pull request news does so only while a goal keeps the turn going. As steers they show as a notice row of their own (`ItemKind::NoticeMessage`). An engine restart before the agent read one loses it.

**Scheduled runs in a fresh session.** A queued one is marked with its `NewSession` item (`Command::QueueFreshRun`), goes on after the run before it failed (not after a usage limit or a Stop), and starts a session of its own. The thread's conversation comes back for the next message, see "T3 delta 3, V2".

**Sessions.** A parked session is not resumed when another provider compacted the thread after it last ran. A rewind past the turn whose handoff began the session starts over with the kept turns: the kept cursors belong to another conversation (portable forks, recovered threads). A side chat rewound to its first message is handed its parent's history again.

**Not a bug any more:** 089d7b931f9 (resuming at once after a usage limit) was fixed in R1.

**Different from T3:** whose queued message an agent's automatic one waits behind is in memory, so after a restart only the five-minute rule holds. An unread steer that waits for a user stop is not offered for resending in the UI. The settle asked for by an agent is checked and applied in two steps, a moment apart. T3's note that Stop also stopped delegated tasks (`stoppedDelegatedTasksNote`) is not ported.

**Codex notes corrected** (each was already done): Codex goals, MCP apps, prompt suggestions, the setup card, triage, `codex exec` text, live command output. Built now: unread steers, and a goal's tokens, token limit and time on `ProviderGoal`, which clients get with the thread.
**Codex, still open:** the rest of this list is built, see "Codex gaps". Left: reset credits, pooled accounts and T3's managed sign-in, which need a ChatGPT account to test.

## Model list download (branch `feat/model-manifest`, 2026-12-22)
T3's `ModelManifest.ts`: `model_manifest.rs` (decoder, home copy, download), `model_refresh.rs` (when), `models.rs` (what the picker and the command line make of it).
- The built-in file is T3's `model-manifest.json` unchanged. **To update it, copy the file; do not convert it.** Older copies in a home lose to it by `updatedAt`. The old conversion took "current" from `currentModels`, which T3 no longer reads; `status` counts, so Opus 5.5 and Sonnet 5.5 moved out of "Show more".
- Looked for with every Claude Code, Codex or Antigravity check and every 15 minutes, at most hourly; when a model picker opens, at most every 5 minutes; at once for Refresh, `provider_status` with `refresh` and after a CLI update, as T3's `forceRefresh`. "Provider update checks" turns all of it off, also when a managed policy sets it. The policy's `limits.updates.mode` is about the app's own updates, here as in T3.
- **Taken whole or not at all, by T3's schema.** Fields Ochre does not know are ignored. A value it does not know (`version` 2, a new `status` or option type) refuses the file, and the list in use stays. Ochre adds limits: 1 MiB, list and text lengths, and every Claude id, alias, effort, option and suffix must be plain characters and not start with a dash, so none can become a flag or a second argument, not even through `claude.cmd`.
- **No list moves a conversation.** A thread stores the model id it was given, and a running session keeps the list it started with. T3 also keeps a stored id, but turns a stored alias into the id the current list gives it. Ochre hands an alias (`--model opus` from the CLI or an agent) to Claude Code as typed, so Claude Code decides. Its effort levels and `[1m]` suffix do follow the list's idea of the alias.
- A model the installed CLI is too old for is not offered; the picker says which version it needs. Before the first check, everything is offered. When the default is one of those, the first model the CLI has is the default. A model no list knows (the user's own, or one a later list dropped) still gets the levels low to max, as in T3.
- Codex and Antigravity list their own models. The file only says which are older and new, and which a newer Codex would add. Its *default* for them is not used: a Codex thread without a model runs Codex's own default, and the picker must show what runs.
- **Tests stay off the network.** The engine downloads nothing until `use_model_manifest`, which only `owner.rs` calls. `OCHRE_MODEL_MANIFEST_URL` is another address or `off`; the harness scripts set `off`, and an Ochre whose `OCHRE_CLAUDE_BIN` is an `ochre-fake-*` is off by itself. **A test that starts the real `ochre` must set it too**; one did not, and a logging proxy (`HTTPS_PROXY`) found it. The one test that reads GitHub is ignored: `cargo test -p ochre-engine --lib live_manifest -- --ignored --nocapture`.
- Not ported: `compatibility` (it rates CLI versions against releases of T3 Code, which Ochre's versions do not match); the "too old for" text in the provider's status, since a status message here means the provider is not ready (the picker's notice says it); the notice's "newest this install can update to" forms and Homebrew hint; a second provider check right after a new list (the cached latest CLI versions are dropped, so the next check asks again); mapping Antigravity's old model ids to the listed ones; refusing an MCP launch with a model the CLI is too old for.
- `ochre-fake-claude --version` says 2.9.0 (was 2.1.0), or the version rules would hide most models.
- Harness: `model-picker`, `new-thread-picker`, `muse`, `settings-scroll` and the three `auth-terminal@*` trees need a new baseline: the 5.5 models listed as current, the text of the setting, and no "Update available" row. That row was there only because every run asked npm for the real latest Claude Code, which it still does; `background-activity` covers the row with a version of its own.

## The six branches together (branch `integrate/dec-22`, 2026-12-22)
- **Outside servers: `ochre-engine/src/outside.rs`.** Every HTTP client of the engine starts from `outside::agent()`, which stays on this machine until `outside::allow`, and only `owner.rs` calls that. With a fake Claude Code or
  `OCHRE_OFFLINE=1` it stays shut. So a new lookup is quiet in tests by itself; do not build a `ureq` client another way. Git is separate: a test repository with a real host as its remote also sets `http.proxy` to a closed port.
  A logging proxy (`HTTPS_PROXY`, `NO_PROXY` for loopback) around `cargo test` or the harness shows whether anything gets out.
- **A lost session is reset with the end of its turn.** An adapter sends `SessionOutput::ResetSession` ahead of `TurnFinished`, and the engine does both while it holds the store. They used to be two steps, and a message between
  them went to the old session and failed once more.
- **A Claude turn does not end before its tool rows.** A row whose MCP app is still being read shows what the tool said when the turn ends; the app joins it when it has come.
- **Harness.** `OCHRE_UI_SETTLE_MARKS=keys` (set for every script) keeps a branch button's key back until the host has named the branch, and `await_keys.py` waits for it. That showed that the thread a window opens on never asked
  for its branches; it does now (`AppState::setup`).
- **Size and speed, release builds.** `app_bg.wasm` is 11,597,785 B gzip (budget 12 MB; the whole folder 12,134,360 B), so Block D has about 0.4 MB. Scrolling a sidebar of 2,000 active threads takes 22-26 ms of CPU a frame
  (median of three runs beside other builds; p95 43-56 ms, slowest 138 ms), over the 16.7 ms of a 60 Hz frame. Where that time goes was not looked into (the list draws only the rows in view). `synth_home` with `--features rune/tooling` on `ochre-ui` gives the numbers.
- **"Only when a thread needs you"** silences sounds and system notices only, as in T3; the in-app notice has its own switch. A page's attach menu has Files and Secret, no Folder.

## Token use (branch `fix/token-usage`, 2026-12-22)
From a review of what Ochre makes the agents spend. Tests: `ochre-engine/tests/claude_session/settings.rs` unless named.
- **What the picker shows is what runs** (`models::claude_selection`, T3's `compileClaudeModelSelection`): a Claude session is told the catalog's default effort when nobody chose one, and `fastMode: false` where the model has Fast mode. Both override the user's own `effortLevel` and `fastMode` settings, as in T3. A conversation whose model is unknown (see `claude_default.rs`) shows no effort, so gets none until its model is known. Custom models get only a chosen level; the prompt-injected Ultrathink runs at the default. Not covered: a catalog model named by an `ANTHROPIC_MODEL` kept in the secret store runs at its default effort while the picker says only "Default".
- All of Ochre's settings and the user's own go in **one** `--settings` (`tools::with_claude_settings`), as T3 merges them. There used to be two when Fast mode or thinking was set.
- `<runtime_info>` no longer names Claude's model and effort (nor does T3): they change while a session lives, and the system prompt must not.
- Generated text and review guides (`textgen::claude_flags`) run without the user's hooks, at the model's default effort, with the `--settings` of the provider's launch arguments. Titles run in `<home>/claude-title`, so no project's `CLAUDE.md` is read for them; commit messages and branch names stay in the project, as in T3. The slash command probe runs no hooks either.
- A Claude process that resumes gets `MCP_CONNECTION_NONBLOCKING=0` (`claude.rs` `start`, so also the session's own restarts) unless the provider's or Ochre's environment sets it.
- **Muse** keeps every turn's input, so Ochre's instructions, the folder list and app notes go once and again when they change, after a compaction, or when the turn that carried them did not complete (`Translator.told`, test in `tests/muse.rs`). The `<runtime_info>` line stays on every turn, as in T3, which sends Muse no other instructions but the browser section. What was told is kept in memory: a new session after a restart is told again, as ACP agents are and as T3 does. That repeat is about 1,300 tokens once a restart, and leaving it out would keep an updated Ochre's agents on the old text.
- Ochre's MCP server gives its `instructions` (how to launch and wait for threads) to outside clients only. T3's server has none.
- Left as T3 has it: the `preview_*` tools stay listed for a thread whose browser access is off (they answer with an error), and app notes are told again after a restart.
- **Stop is for the whole piece of work** (`thread_run::stop_with_tasks`, tests in `tests/turns.rs`): the user's Stop, from any window, phone or browser (all call `Ochre::interrupt`), also stops the tasks the thread delegated and theirs, ends their pull request watches and the thread's own, and holds every queue as before. T3 does the same; an agent's `thread_interrupt stop:true` and `task_cancel` already did. A stopped task reports nothing to its parent, nor does one that was done but not handed over yet or whose failed wake was to be tried again. The thread Stop was pressed on still reports "interrupted" to *its* parent. A follow-up held in a task's queue reports once the user resumes that queue.
- **Changing settings of an open thread** (`provider/claude_live.rs`; `Command::SetThreadSettings`, `Effect::ApplySettings`). Picking what is already picked does nothing. Nothing ends a running turn any more:
  - Claude Code is asked to change (`set_model`, `apply_flag_settings`, `set_permission_mode`), so background commands, monitors and wake-ups survive. Effort and Fast mode reach the running turn; another model waits for its end, as in T3. A new process is needed for thinking, for Full access when the session did not start with it (Claude Code refuses it then), and for what Claude Code refuses or leaves unanswered for 10 s. While that process has background work, a permission change is refused and the user's next message fails with T3's text; a turn nobody typed goes on with what runs.
  - The permission mode is refused while a turn runs, with T3's message, for every provider and for Plan too. **T3 allows it for Codex and Antigravity, and Plan for all, and applies it to the next turn.** Ochre has one control for both, and would show a stricter mode that does not hold yet.
  - An idle Claude session takes a new mode *before* the thread shows it (`Ochre::hand_over_mode`). A message that comes in between wins: the change is refused and the session is told the old mode again before that turn.
  - Every turn offers the session what the thread shows, so nothing else has to keep the two in step. Do not send `StopSession` for a settings change.
  - Other providers read their settings at the start, so they get a new session: at once when idle (their background work ends, as before), with the next turn when one runs (`Ochre.outdated`).
  - The request shapes come from the Agent SDK's types (0.3.321) and T3's calls. Inferred, and only in the fake: the text of the refusals, and the `<local-command-stdout>` note after `set_model` (T3 only tests how it begins).
- **Who writes titles, branch names, commit messages and cleaned transcripts** (`source_control::usable_writer`, test in `tests/codex.rs`): the chosen model, else Claude's Haiku, whatever agent the thread runs. When that agent is off, missing or signed out, the first of Codex (`gpt-6-luna`, low effort), Claude Code, Muse, Pi and OpenCode that is on, installed and signed in, with T3's order and models. Different from T3: its default is Codex rather than Claude; it also passes over an agent whose usage limit is reached; it can use Cursor and Antigravity, which have no one-shot here. Review guides keep their own error. An Ochre that was told which Claude to run (tests, the harness) falls back only to agents whose executable is set too, so it never finds a real one on PATH.
- **The prompt cache is guarded by tests**: `two_launches_of_a_thread_start_claude_code_the_same` (every argument, the appended system prompt, `--settings` and the MCP servers, for a new session, the session's own restart and another thread; only `--resume` and the bearer token may differ), `a_threads_tools_are_the_same_bytes_every_time` in ochre-mcp (`tools/list` for every provider) and `two_processes_of_a_thread_open_it_the_same` in `tests/codex.rs` (`thread/resume` and `additionalContext`). They cannot see what Claude Code itself puts in front, such as its git status.
- **Two optional savings, off by default** (`claude_options.rs`), both T3's:
  - Settings → Providers → Claude Code → "Auto-compact after" (`ProviderSettings.auto_compact_window`, 100,000 to 1,000,000 tokens) goes in `--settings` as `autoCompactWindow` and, because Claude Code ranks that higher, as `CLAUDE_CODE_AUTO_COMPACT_WINDOW` in its `env`. A running session gets it with its next process. Not ported: the mark for it on the context meter. A number out of range is not saved and the field does not say so.
  - The cache lifetime of delegated tasks has no control in T3 either: it is Claude Code's own `subagentPromptCacheTtl` ("5m" or "1h", in the project's or the user's Claude settings, or `CLAUDE_CODE_SUBAGENT_PROMPT_CACHE_TTL`), which T3 and now Ochre also apply to delegated tasks, since each is a session of its own (`CLAUDE_CODE_PROMPT_CACHE_TTL`, unless that is set).
- Not looked into: whether Claude Code names a session itself (the review's finding 7); it needs a real session.
- The real-session measurements are one script in TESTING-LATER ("Token use").
- Harness (`run-all.sh --check` against the baselines recorded for 2bd1774): 211 trees the same. `muse`, `settings-scroll` and the three `auth-terminal@*` need a new baseline for the "Auto-compact after" row. The row also pushed the sign-in terminal out of the 800-point window, so `auth-terminal.json` now scrolls before it types. With `OCHRE_ONLY` the sidebar lacks "1 terminal process running", which an earlier script leaves behind: record these from a full run.

## Leftovers of the recent batches (branch `feat/leftovers`, 2026-12-22)
**Broadcast mode** (Labs, T3 #57681; `ochre-ui/src/broadcast.rs`). T3's six patterns: emails, IP addresses, known key prefixes, `Bearer`/`token=` values, amounts of money. It changes only what is painted: sent and copied text, and the accessibility tree, keep the words.
- **Covered:** every text of the window and its overlays, timeline, sidebar, file viewer, terminals (a key that wraps over two rows too), text fields; in diffs and code the text is only transparent, without a grey box. Window, popout and Windows notification titles say "Ochre". Pairing link and QR code, labels and details of paired devices are gone while it is on, as in T3. Help on hover is off, since a tip can hold a full path or address.
- **Not covered:** web pages (preview browser, HTML pages, MCP apps), pictures, diagrams, native right-click menus, a name or host name that is no address, and what a screen reader says.
- **To keep it whole:** make text fields with `broadcast::TextInput`/`TextArea`, not rune-kit's; give a new `Markdown` its `.highlights(broadcast::marks(..))` (the kit keeps its drawing, so the cover from above does not reach it); call `broadcast::hide` in the row builder of a new virtual list.

**"Delete the worktree too?"** With yes, a thread with several repositories loses its whole task folder, as in T3 (before, the removal failed or took one checkout). The engine keeps the record and the agent's session of a deleted thread in memory (`left_worktrees`), waits for the agent to leave the folder, and refuses while a thread or project is anywhere inside.
- **Stricter than T3, on purpose:** T3 forces the removal without a word about unsaved work. Here the question names each folder with uncommitted changes, commits on no branch, or files outside every checkout, and the answer sends those names back (`RemoveWorktree::unsaved`). With such work anywhere the user was not told of, nothing at all is removed. Branches stay, so commits on them are no reason to ask. Ignored files are not named (T3 does not either).
- Everything goes through `ochre-git/src/removal.rs`. A folder name that ended in a separator made it move the folder into itself until the stack ran out; fixed there.

**MCP servers of an agent's own** can be turned off for Ochre's sessions. **Ochre keeps its own list (`disabled_agent_mcp_servers`) and never edits an agent's config, like T3** (accepted decision). The list becomes `deniedMcpServers` for Claude Code and `mcp_servers.<name>.enabled=false` for Codex when a session starts; the agents outside Ochre are not affected. Agents over ACP (Kiro, Grok and others) cannot be told, so they have no button.
- A server can have an OAuth client registered by hand: id and secret, the secret in the secret store. No issuer or token address, which only T3's own gateway uses.

**Pull requests.** Artifacts tab (also MCP `artifacts`, `artifact`), Approve in the header, sorting of a thread's linked pull requests, a pasted link in the search. The HTML artifact's preview opens over the window, T3's inside the tab. Sorting by ready or blocked reads the open pull requests of those repositories when picked.

**Workflows** is one workspace: list, question and run beside each other, keys as in T3, and runs read past 500 a page at a time. A compact window shows the list, then the row a person opened (`Inbox::opened`): a row is always *picked*, so do not take the pick for an open screen. Linked items open where links open, not beside the list. The list is not virtual.

**Publish** says "Setup Required" for a host that is not ready. GitLab publishing was there since `feat/forges2`. T3 also publishes to Bitbucket, Azure DevOps and Forgejo; Ochre does not.

**Preview.** A page nobody sees is muted. "Leave site?" is WebView2's own dialog; that, and drawing and full screen of a hidden page, come from its documentation and were not seen in a real window.

**Large files from a desktop window on a socket** go over HTTP (`ochre-client/src/upload.rs`), so the 8 MiB message limit no longer closes the connection.

**Model picker.** The provider column scrolls instead of drawing over the composer, in T3's sizes, with Add provider at its end.

**Harness.** New scripts: `model-picker-rail`, `publish`, `pr-artifacts`, `mcp-switch`, `broadcast` (12 trees). Against the baselines of `integrate/dec-22`, 29 of 221 trees differ, all on purpose, and need recording:
- `model-picker`, `new-thread-picker`: the provider column is a scrolling list.
- `workflows@needs-you`, `@run`: the new workspace (the script waits longer too).
- `pr-page@summary`, `@timeline`, `@files`, `@review`, `pr-page-edit@stack`, `@stack-menu`, `@people`, `@labels`, `@title`, `pr-line-voice@done`, `pr-line-voice-clean@done`: Approve and the Artifacts tab. The tab row wraps in a narrow panel, as in T3; before, the Review button was cut off.
- `mcp-import@found`, `@add`, `@added`: Turn off.
- `repositories-details@card`, `@open`, `actions@card`, `@menu`, `@imported`, `@ran`, `@editor`: the folder's path has no separator at its end.
- `html-rows@rows`, `@dialog`, `mcp-app@row`, `@dialog`: only the path of the checkout they ran in.

## T3 delta 3, batch V4: browser and HTML tools, dictation, terminal (branch `t3delta3/v4`, T3 `82b9c81219c`)

Ported: a thrown string, boolean or null is named in `preview_evaluate`, the preview tab's console and `html_preview`;
`html_preview` reports `console.count` and `timeEnd` and fills format strings; `html_preview`'s new rules text; HTML
inside SVG and MathML (`foreignObject`, `desc`, MathML text elements) is read as HTML when looking for local images;
`preview_type` puts the caret in the targeted part of a rich editor; the longest exact custom word wins in dictation;
locking the viewport's aspect ratio (and turning the viewport, as T3 did already) keeps a typed size; Ctrl+/ and
Ctrl+2 to Ctrl+8 in a terminal (desktop and the phone keys row; a bound shortcut such as Ctrl+2 "jump to thread" still
wins, as in T3).

**Terminal links** are now T3's `packages/terminal-ghostty/src/links.ts`: a few general patterns, no rule per tool, and
matches that overlap (the first that is a URL or an existing path is the link). `terminal_links_cases.json` holds what
T3's function returns for its own cases and Ochre's earlier lines (353). T3's rule holds: a fix that needs to know which
tool printed a line does not go in. Ochre keeps, beyond T3: doubled backslashes (UNC shares, paths escaped in JSON),
the folder in PowerShell's prompt, and no link for a `file:` URL that could reach a network share.

Behaviour that changed with it (all as T3 now):
- No line number from: a shell's `x.sh: 3: not found`, Babel, Prettier, Rollup and webpack trailing positions, Sass
  `1:19`, a Haskell span, `:line 29` (.NET) and `:[12,4]` (Maven); the file still links where it has a slash.
- A bare file name links only before `:12`, `(3,7)` or `line 3`, so make's, hadolint's, codespell's and troff's
  `file:line` still link only when the name has an extension (`Makefile:2`, `Dockerfile:2` and `ls.1:3` do not).
- A path ends at `’`, a dash, `(..)`, `(a,b)`, `{$}` or `=` (SvelteKit matchers, TanStack params), and at a space
  unless it starts at a root or is quoted (`src/my file.ts:3` links `file.ts:3`).
- A folder with a space under the terminal's folder is no longer linked without an extension.
- `PATH=/a:/b` and `-v /a:/b` are now two links.

Not ported: T3's OSC 8 links and the host name and home of the terminal's machine for `file://` and `~/` (as before);
the "height:100% on html/body loops" clause of `html_preview`'s rules (Ochre's frame takes one measured height, so
nothing loops; `html_render`'s own guide keeps T3's text). Seen on the way and not part of this batch: T3's
`LOCAL_IMAGE_PATTERN` also inlines `file://` image paths in HTML replies; Ochre leaves them as they are.

## Files, git and pull requests from T3's 335 commits (branch `t3delta3/v3`, 2026-12-23)
The save that no longer overwrites an agent's change is under 5.8.
- **Pull request files** come in T3's review order (source, tests, generated; folders whole), by path only: `ochre-ui/src/changed_file_kind.rs` holds T3's `changedFileKind.ts` and `diffFileOrder.ts`. Only the pull request's Files tab is ordered, as in T3; a thread's own diff keeps git's order. Names compare in an order close to `localeCompare`, without the accents' own rules.
- **Pasted addresses** (`ochre-wire/src/forge_links.rs`): a page of a repository clones the repository, also through `project_clone` and the CLI, because the engine reads the address too (T3 does it in the client). The rules cover every host T3 has rules for. A bare `owner/name` is still not a clone address here. A GitLab link's `+` or `+s` is dropped when any link opens, not only one in a pull request's text.
- **Codex's "review running" comment** wakes no watching thread. Findings, and the comment once it is edited to the result, do.
- **`pull_request_list` with a query** on a host without search: T3 returns every row and says so. Ochre matches the rows itself, so it never returned unrelated ones; what it says now is that a page is not the whole list.
- **An ACP registry agent** without npm or uv stays listed, and adding it names the runner. Where an agent comes both ways, the one that runs here is taken first (T3 takes npm and fails).
- **Azure DevOps** offers what the branch policy allows. T3's Rebase stands for both of Azure's (with and without a merge commit).
- **Harness:** six trees change with the file order and need recording: `pr-page@files`, `@review`, `pr-line-voice@done`, `pr-line-voice-clean@done`, and `pulls@pull-code` at both narrow sizes.

## T3 delta 3, V1: Claude's process and tokens (branch `t3delta3/v1`, T3 82b9c81219c)
Each bug was seen in a failing test first. Tests: `ochre-engine/tests/claude_session.rs` with its `settings.rs` and `steers.rs`, and units in the files named. New `ochre-fake-claude` prompts and variables are in its header.
- **Delegated Claude tasks run without the Artifact tools** (`claude_options::task_artifacts`), about 8,000 tokens per request by T3's figure. `CLAUDE_CODE_ARTIFACT` in any letter case, in the provider's or Ochre's environment, is the user's choice and stays.
- **One process per conversation** (`provider/claude_exit.rs`): a session starts none before the thread's last session on that conversation is over, 10 s at most, and a session is over once its process is gone. T3 waits per process and not after a Stop; here any session that was let go counts, since Ochre kills it anyway.
- **A late notice of an earlier run** (`run_id`) of a resumed background agent is dropped.
- **`__COMPAT_LAYER`**: `ochre` and `ochre-app` take Windows' `Detectors*` out of their own environment at the start of `main` (`ochre_os::compat_layer`), so everything they start, terminals too, is without it.
- **A steer during a long command** (`provider/claude_moves.rs`) asks Claude Code to move the command or subagent to the background (`background_tasks`), so Claude reads the message now. At once when a person wrote it; else 3 s after the call began; again each second for 15 s while Claude Code says it moved nothing; never while Claude still writes that message, nor when a later call of the same message waits on it. The system prompt says that "Manually backgrounded by user" means Ochre.
  - Who wrote it: `steers.rs` `typed_by_a_person`. Agents, schedules, Ochre's notices and outside MCP clients did not; nor did their queued messages when the user sends them on. A person's answer to a question that goes out as a steer counts as typed (T3 gives it the 3 s).
  - What belongs to it: a command (`task_type` `local_bash`) no longer shows as a subagent, tasks in the foreground are not background work until they move, and `background_tasks_changed` replaces the list, so a missed notice cannot keep a process from being replaced. A subagent that moved is not finished by the placeholder its call returns.
  - Not ported: a Claude subagent that outlives its turn. Ochre ends its thread with the turn, as before; the work goes on in Claude Code and its answer comes with the turn Claude starts then.
- **Messages from another Claude session** that Claude Code holds or lets expire show as a notice (`peer_message_hold`), also after the turn, then in the latest turn. The shape is from T3's tests; the Agent SDK's types leave it out.
- **After a VPN or Wi-Fi change** an idle Claude or Codex process starts again before the next message (`provider/network_watch.rs`), because its connection is dead and would hang for minutes. T3 switched its fix off on Windows, since its UDP connect might make the firewall ask. Ochre reads Windows' tables instead (`ochre_os::network`: `GetBestRoute2`, `GetUnicastIpAddressTable`, `GetIfEntry2`): no socket, nothing sent.
  - T3's rule: dead when the address new connections come from changed, unless both addresses are on real network cards that are still there. "Real" is Windows' `HardwareInterface` flag, not only a hardware address as in T3: many VPN adapters have one. A Hyper-V external switch then counts as virtual, which costs at most one needless restart.
  - Never in a turn, and not with background work, a schedule, an open question, or a wake-up Claude still owes. Such a process waits this once and has a new connection then, as in T3.
  - Only the host process brings the reader (`Ochre::watch_network`, in `owner.rs`); tests bring made-up tables or none. IPv4 only, as T3. Not noticed: the same address on a new network, and a change in the middle of a turn. Other agents are left alone, as in T3.

## T3 delta V5: chat, composer and search (branch `t3delta3/v5`, T3 82b9c81219c)

Built: attached code keeps `<Context.Provider>`; "Steer · Cancelled" (the turn records `cancelled_steers`) and "Not sent"; the live row
names the running command; a live thought previews its latest heading; "Searched X in Y"; command labels from `commandArguments.ts`; a
code block's header names its fence's file; `@`, `#`, `$` and `:` start after full-width punctuation (`@` and `#` after `(` too); Codex
`:::question_for_user` lines are hidden; one name folding (`ochre_wire::search_fold`) behind the list filters; GitHub emoji shortcodes
(table `ochre-ui/assets/github-emoji.txt`, from `dev/emoji/generate.mjs`); the VS Code import's Send hover; letter shortcuts on
non-Latin layouts (`keys::surface_letter`, by rune's `Tx::physical_key`); catalogs at T3 82b9c81219c.

Catalogs: generate with `--t3-ref 82b9c81219c`. T3 `origin/main` has moved on, so a bare `--check` reports them out of date.

Not ported, or different:
- Code block header without a file name: T3 shows a language icon; Ochre the language. The file row has one generic icon (no per-type
  icons). Files shown in the file viewer (`files.rs`) have no file name in their code block headers.
- Thought preview: plain text, so T3's kept asterisks in globs and its Markdown styling are not reproduced.
- Emoji: T3 expands pull requests only; Ochre also issues of GitHub, GitLab and Forgejo. Comment excerpts and titles keep the text.
- Non-Latin layouts: Ochre has no image annotation overlay (T3 #63171's subject); the browser page's annotation letters (v, r, d, e in
  `annotate/overlay.js`) still compare the typed letter, as T3's preview does. T3 keeps a user's own binding on the typed character;
  Ochre's bindings are matched before these letters. The review guide has no J and K in Ochre at all.
- Accents: the file tree filter is left as it was (T3 searches files on the server). Palette and thread search keep their own folding.
- `$` skills still need a dollar sign (T3 takes any currency sign), and `@file:12` still searches.

Web build after V5: 11,807,516 B gzip (about 40 KB more than before the batch, 15 KB of it the emoji table).

## T3 delta 3, V2: turns, waits, handoff and updates (branch `t3delta3/v2`, T3 82b9c81219c)
Each bug was seen in a failing test first. Tests: `ochre-core/src/scheduled_session_tests.rs`, `handoff_tests.rs`, `ochre-engine/tests/{scheduled_tasks,turns,engine}.rs`, and units in the files named.

**A scheduled run beside the conversation** (`ochre-core/src/scheduled_session.rs`; T3 #63064 and its `conversationProviderThread`). A fresh-session run used to drop the thread's session and history as `/clear` does. Now `Thread.set_aside` holds what the conversation had (session, parked sessions of other providers, `/clear` boundary, pending fork, context size, goal), and `Turn.own_session` marks turns that ran in a run's own session.
- The next message returns to it: typed, queued, from an agent, or from a schedule that continues the thread. It does so after several runs, a failed or stopped run and a restart. The run is shown nothing of the conversation, and does not use up a side chat's or a merge's waiting context.
- What stays in the run's session: news of its own background work, a restart's continuation, "Continue where you left off.", and the answer to a question it asked. A delegated task's result, and news of a watched pull request, go to the session that started them.
- Another provider picked after a run: the conversation goes along, the run's session is let go. A compaction in a run does not retire another provider's session (T3 #58695). A handoff to the conversation tells of runs only when it has news of another provider too, as in T3.
- Revert: removing a run leaves the conversation alone, and a run in between is no place to rewind to. Reverting the message of a `/clear` brings back what it cleared, as in T3 (before, the session was sent to a place in another conversation). Fork: from the conversation, or from the latest run, whose session is then the fork's conversation; from an earlier run, or from before a `/clear`, with the history handed over.
- `/clear` still clears for good, also while a conversation is set aside.
- A thread only its schedule ever used has no conversation of its own: a reply goes on in the latest run, as in T3.
- **Threads an older version left in a run's session**: when only runs came since, the next message starts a session that is handed the thread since its last `/clear` ("Recovered context"); the old session's id was lost. When somebody already talked in the run's session, that is the conversation, and what came before stays in the timeline only.
- Different from T3: a side chat opened after a run branches from the conversation and hears of the run in its digest (T3 branches from the run). Pull request news goes to the session that watched (T3: the active one). The conversation's process is stopped when a run starts, with any background work, since Ochre has one process per thread; T3 lets a busy one live. For a wake that waited in the queue behind other turns the same rules apply when it starts.
- Not done: a T3 database imported with a scheduled run as its latest turn takes that run's session as the thread's. A steer an agent never read in a run becomes a message of the conversation, as in T3.

**`thread_wait` with a `run_id`** follows the message (T3 #62553, #62911). Sending a queued message into the running turn removes its turn, which used to read "cancelled". The wait answers with the turn the message joined, also when it starts after the button was pressed, and moves on with it when the message gets a turn of its own. It holds its answer until the session has dealt with the steer: `SteerReceipt` travels with `SessionInput::Steer` and reports when it is dropped, whatever the provider did. Which turn a message left is kept in memory: after a restart that `run_id` is unknown, where T3 still has the cancelled run.

**Handoffs** carry the first 2,000 characters of a command (T3 #62917) and the last 2,000 of its output (T3 #48951, missed before). What the running provider is estimated to hold still counts them whole.

**Auto-settle** waits while the agent's process has work of its own (`SessionOutput::BackgroundWork`, Claude and Codex), at most 30 minutes after the thread's last activity (T3 #63005, there for delegated ACP commands only). A quiet scheduled run with such work does not settle its thread, decided once as before. Other providers report no background work.

**Provider updates**: one that is turned off is not checked, not updated by itself, and leaves "Update all". The day a release must wait survives restarts.

**Agent text**: T3's sentence on looking back past a compaction (#63242). That commit also shortened T3's lines on reviewers; Ochre has the older wording of those and was left as it is.

**Machine load** is the CPU's share since the last reading; the 200 ms look is taken only without one from the last 30 s.

## Asking before the window closes (branch `feat/close`)
Ochre only: T3 asks about its quit shortcut and nothing else. Closing the main window (X, Alt+F4, the taskbar's Close, Ctrl+Q) asks first when that would stop work. Setting: `confirm_close_while_working`, Settings > General > Confirmations, on by default.

**The rule** is `ochre_wire::closing::asks_first`: the setting is on, this process owns the engine, and `Ochre::work_in_progress` (`ochre-engine/src/closing.rs`, its `collect` is pure) is not empty.
- Work: an open turn, also one that waits for an answer; a queued message that will start by itself; a provider's subagent or background command (`SessionOutput::BackgroundWork`, Claude and Codex, as for auto-settle); a workflow run with a step or its cleanup running; a terminal with a program below its shell, or one started for a single command. A subagent is named as the thread that started it, a workflow's agent step as its run.
- No work: idle threads, messages held after a Stop, workflow runs that sleep, wait for an answer or are paused (all of these are stored and carry on), idle shells, scheduled tasks that are not due.
- **Who owns the engine** decides, not how the window talks to it. `NativePlatform::with_closing` gets the answer from `ochre::desktop`: a window that owns its engine reports its work; an attached one (background service, `ochre serve`, another window) reports `None` and closes at once; one that took a lost owner's place, or runs with `OCHRE_UI_LINK=ws` and started the owner itself, reports its work (`OWNED`). When an owner ends, its job object ends every agent and terminal, so nothing survives it.
- Terminals are read from the owner's own job object, so no foreign process is opened. Not seen: a command built into the shell (`Start-Sleep`, a script loop without a program), and what runs inside WSL. When the processes cannot be listed, an open terminal counts as work.
- Not counted: clones, pushes and other Git work Ochre itself runs, and background work of other providers, which do not report it.

**The question** (`ochre-ui/src/close_ui.rs`): up to three names, then "and N more". "Keep open" has the focus and is the default button; Escape and the X keep the window open too. A minimized window is restored and brought forward (`ochre_os::focus_own_window`, which now skips tool windows: a popped-out page is always on top and was found first). Another close request or Ctrl+Q while it shows does nothing. It looks again every second; when the work has ended it stays, says so, and offers "Close Ochre": a window that vanished by itself a while after the click would be the bigger surprise.

**Ctrl+Q**: while work would stop, the first press opens this question in every mode of the quit shortcut, in place of the hold or second press. Otherwise the modes work as before.

**Shutdown, sign-out, installers.** rune answers `WM_QUERYENDSESSION` and `WM_ENDSESSION` in a hidden window of its own (`rune/src/quit/win32.rs`), also for the Restart Manager (`ENDSESSION_CLOSEAPP`, what the MSI uses): it always agrees and quits without `on_close_request`. The hook also lets every close through once `rune::quitting()` holds. No `ochre` command closes a window. A plain `WM_CLOSE` from another program (`taskkill` without `/F`) looks the same as the taskbar's Close and is asked about.

**Popped-out pages** close as before. **Browser client**: nothing to do, since closing a tab stops nothing; the leave warning would be untrue.

## Git compared with T3, operation by operation (branch `fix/git-gaps`)
What the comparison with T3's Git layer found is fixed, each with a test. What changes for a reader of the code:
- **Where a pull request is opened** (`ForgeEnv::target`): on GitHub and GitLab in the repository `gh` and `glab` would choose, which is the remote marked by `gh repo set-default` (GitHub), else `upstream`, `github`, `origin`. A branch pushed to a fork is named with its owner (`source_control::Head`). `ForgeEnv::push_target` is where the branch itself goes. The pull request page and lookups follow the same choice.
- **`StackedRequest::expected_branch`** is the branch the window showed; an action on another one is refused.
- **A base that no longer exists** is skipped (`vcs::pr_base`), so a stacked branch whose parent was merged and deleted targets the default branch.
- Submodules have checkpoints of their own under the same ref.

Left as they are:
- Forgejo, Azure DevOps, Bitbucket and the other hosts still open a request in the repository the branch is pushed to, also from a fork. `glab`'s own choice of a default project is not read.
- A pull request's worktree that is opened again moves forward only. After a force push it stays where it was, where T3 resets a checkout that has no commits of its own.
- A pull request from a fork is checked out without following the fork's branch (T3 sets it as the upstream), so a push makes a new branch in this repository, as in T3.
- A launch whose recorded base is gone fails and names it; T3 falls back to the default branch.
- A pull stopped by a lock on an unrelated branch's ref is not tried again for its own branch alone (T3 #22107).

## The window's own title bar (branch `feat/window-frame`)
On Windows there is no native title bar (`rune::App::titlebar`, 40 points, T3's `WINDOWS_TITLEBAR_HEIGHT`). rune draws minimize, maximize and close over the top right corner and answers Windows' hit tests for them, the edges, the snap layouts and the window menu. The app's part is `ochre-ui/src/frame.rs`:
- **A new page needs nothing to move the window**: `frame::strip` lies under every page and takes what no control takes. A focusable or hoverable element over the whole band hides it (`surface_launcher` has a strip of its own for that).
- **A bar at the top** takes its height from `frame::bar` and, where it reaches the right edge, its right padding from `frame::end`. What hangs from the top edge starts at `frame::below`. A browser page and the headless phone (`OCHRE_UI_PHONE`) have no band, and all of these give back what they were given.
- **Dialogs** go through `crate::dialog::Dialog`, not rune-kit's: it adds the room when the dialog is broad enough to reach the buttons.
- The right panel as a sheet (below 980 points) starts under the bar, as T3's does.
- **Icon and identity**: rune shows Windows' default icon until it is told the executable's icon resource, and the taskbar knows the window for the shortcut's app by the AppUserModelID (`ochre_os::set_app_identity`).

What rune's API does not offer: the red of the close button and the washes are its own, so a contrast theme's highlight colour is not used for them; the buttons take no Tab stop and have no tooltip (as native ones); a window cannot be dragged while a modal is open (T3 neither); the small icon is always loaded at 32 pixels and the big one at 128, and Windows scales them.

Popped-out pages have a bar of 32 points with the title and one close button. It keeps the theme it was opened with.

## Text boxes, pictures in messages, sidebar rows (branch `fix/side`)
- **Text fields**: every field and select gets T3's look from `ochre-ui/src/fields.rs`, through the `TextInput` and `TextArea` of `broadcast.rs`. A field that is bare on purpose (inline rename, a search inside a box of its own) says `.plain()`. Do not style one field by hand.
- **Attachments in the composer** are chips in the text (`inline_attachments.rs`): the chip's place in the text is the attachment's place in the message, and a deleted chip drops its file. A sent message keeps the links, so older messages show as before.
- **A sent picture's slot** needs its size before it is decoded: the host reads it from the file's head (`asset_stat`). A file whose size cannot be read keeps 192 points.
- **The sidebar's shelves** stand at the bottom because the layout grows the space above them. Do not add up row heights for it: they are guesses, and a sum a little too high makes a list that fits scroll.
- **Focus**: `thread_focus.rs` decides when opening a thread puts the caret in the message box.

Left as they are:
- Pictures inside an agent's reply and `view_image` results do not open the lightbox (T3's do).
- An inline picture reads as a link in the sent bubble, not as T3's chip, and the agent gets pictures in the order of the text, where T3 sends them in the order they were attached.
- The settings navigation has no icons or groups.
- Discarding a draft cannot be undone, so T3's "Discarded" hint is missing.
- Every field is 32 points high; T3 uses its 28-point size for some in Settings. A rune-kit menu behind a select keeps its own row height.
## The chat: histories, scrolling, tool output, thoughts, background work (branch `fix/chat`)
- **A copy's index and its histories change together** (`State::put_thread_rows` and `drop_thread_rows`): never put turns or items of a thread into the maps directly. The index was trusted by its size, and a thread opened after one live turn elsewhere read as empty.
- **A thread without its history is never called empty** (`thread_loading.rs`): it loads, and after ten seconds offers Retry. A summary that knows of a message or a finished turn is enough to tell.
- **The timeline keeps one place in the tree** (`timeline_follow.rs`), whatever appears beside it. An element wrapped around it when a button shows gives it a new scroll state, which starts at the end. Areas that scroll inside it go through `timeline_follow::inner`.
- **Tool output goes in `output_box`**, everywhere: a box as high as its text up to a limit, which scrolls inside. Rows and dialogs that print text of any length use it too.
- **Background work** is state of the thread (`ThreadTrack::background`), recorded by the engine from what the provider session lists and cleared by a restart. The strip (`background_work_ui.rs`) adds delegated tasks and provider subagents from the thread list. `turn_over` says that an open turn only waits (`background_wait`): the strip stands in for "Working..." then.
- Stop on a Claude thread at rest closes its process, as T3 does; the next message resumes the conversation.
- **A delegated task's news is never the person's message.** Its result and its question carry a `Notification` with a `task` (`ochre_core::task_news` holds the agent's words and reads them back from threads stored before). Anything that treats a user message as written by somebody asks `task_news_ui::notice` first, or `Turn::notification` and `task_news::recognise` in the engine.

Different from T3, on purpose or for now:
- A row of a delegated task's news keeps the outcome it came with; T3 shows the child's live status again once the child was resumed. Its full text folds out under it; T3 has it only in the child.
- News that waits behind a running turn is not listed in the queue (as in T3), and cannot be steered, edited or moved.
- The strip stands above the composer, where Ochre's other lines are; T3 has it as the last rows of the timeline.
- Watched pull requests keep their own line. Claude's scheduled wake-ups and cron jobs are not listed.
- A Claude background command shows no live output (Claude Code writes it to a file); Codex commands do.
- While an agent waits for work only the user can finish, the sidebar says "Working"; T3 says that it needs input.
- Details is offered by the length of a label, not by whether it was really cut off.
- A tool's input, output and error share one box; T3 has a box for each.

## Settings and Usage as popups, "Back" (branch `fix/popups`)
- **`page_popup.rs`** draws Settings and Usage over the page they were opened from (T3's `AppRouteModal`). `layout.rs` tells the three apart: `popup_shown()` is what lies on top, `page_drawn()` the full page that is drawn (also behind a popup), `page_shown()` what the person looks at. In a compact window there is no popup and Settings and Usage are pages.
- **One modal layer.** What `view.rs` builds after the popup (dialogs, menus, toasts, the palette) is placed inside the popup's own layer: rune makes everything outside the last modal inert, so a toast beside it could not be pressed. A new overlay needs nothing for this.
- **Shortcuts** in a popup are a short list (`takes_command`); the thread behind gets none.
- **A field that saves on blur** is not told when it goes with its page, so `close_settings` saves the two there are (project name, Bitbucket email). A third one belongs there too.
- **"Back"** stands in the sidebar's footer on Pull requests, Issues and Workflows (T3's `isSidebarUtilityPage`), and at the start of the page's bar while the sidebar is hidden. It closes the page over the thread or start screen, which is where T3's leads.

Different from T3:
- After a close with the pointer the message box has the keyboard; T3 leaves it nowhere and sends typing there.
- The popup fades as Ochre's dialogs do and does not scale.

## The brand theme and the themed icon (branch `feat/brand-theme`)

- The theme with the id `default` ("Ochre") has the brand's colors: limestone and manganese neutrals, ochre as the accent. T3's grey and blue are their own theme, `neutral` ("Neutral"), exactly as before. Settings hold ids, so whoever used the default gets the new Ochre. A theme of the user's own with the id `neutral` is renamed to `neutral-2` when the engine opens (`theme_service::free_neutral`).
- `#DB9A2C` cannot carry white text and is too light for text on limestone. So buttons take manganese text, the light theme's fills are a deeper ochre, and its accent text and links deeper still. Every other role is chosen so that `themes/contrast_tests.rs` passes: 4.5:1 for text, 3:1 for controls and focus rings. The pairs of the older themes that fail are listed there as `KNOWN`; a new failing pair fails the test, and so does a listed one that no longer does.
- Ochre is close to the usual amber, so this theme's warning is orange, its error is a bluer red, and the amber of the HTML preview's charts becomes blue. The hue distances are tested too. "Working" stays blue: it is a state, not the accent.
- Links are T3's blue in every theme but Ochre's own (`theme::link`). A switch or radio whose accent is too light for a white knob gets a flat dark one.
- Windows: the open window's icon follows the theme (`ochre-ui/src/app_icon.rs` draws it from the numbers of `packaging/make_icon.py`; `ochre_os::WindowIcon` sends `WM_SETICON`). rune's `set_app_icon` only reaches windows opened later. The tile takes the theme's accent, the mark limestone where that has 3:1 on it, else manganese. In the Ochre theme, or with "Match the app icon to the theme" off, nothing is sent and the window has the icon of the .exe. The theme editor's draft does not change the icon.
- **The taskbar shows the shortcut's icon, not the window's**, once both have the same AppUserModelID (`lasatre.Ochre`, set by the process and the installer's shortcut); the window's shows in Alt+Tab and its title bar. So `ochre_os::set_shortcut_icon` also gives the Start menu and pinned shortcuts that start this .exe an icon file with the theme's colors (`<data>/app-icon/<tile>-<ink>.ico`). An icon the user picked, and a shortcut to another program, stay. A new pair of colors needs a new file name, since Windows caches by path. Giving the window another id would split it from its pinned shortcut.
- Of the notices to Windows only `SHCNE_ASSOCCHANGED` made an open taskbar button change (tried on a real Windows 11 taskbar: about 0.7 s). `SHCNE_UPDATEITEM`, `UPDATEDIR`, `UPDATEIMAGE` and the window's `RelaunchIconResource` did nothing; `DELETE` with `CREATE` works, but says that the shortcut is gone. It makes Windows reload its icons, so it is sent only when a shortcut really changed, and one second after the last change of theme. Not tried: a pinned Ochre.
- Linux docks take the icon of the desktop entry in the same way, so the entry Ochre writes (`X-Ochre-Written`, same program) gets an absolute `Icon=` path to a PNG there. `desktop_entry::install` keeps it while the file exists. Whether an open dock changes at once is up to the desktop; not tried on GNOME or KDE.
- The browser client changes its favicon and `theme-color` the same way. There is no tray icon.
- The pictures in `docs/images` still show the old colors.

## Pop-up menus (branch `feat/themed-menus`)
- **Every menu goes through `AppState::show_menu`** (`app_menu.rs`), which takes what `tx.popup_menu` takes. rune's own call opens a Windows menu, which ignores the theme; a test fails when one appears in `ochre-ui`. The callback runs once, with `None` when the menu closes without a pick.
- The menu lives in `state.extra.menu` and `view.rs` draws it last, inside the layer of a Settings or Usage popup. It is an overlay to `browser.track`, so a web page steps aside only when the menu lies over it.
- Its place comes from `cx.window_layout`: `cx.layout` leaves out how far the page is scrolled. The last place is kept, since a button that shows on hover goes once the menu covers it.
- While a menu is open it has the plain keys, and shortcuts do nothing. It closes when the window loses focus and when another thread or draft shows.
- `PopupItem::danger()` colours an item that deletes. In a group with a checked item the others are drawn as unchecked choices.
- UI scripts pick with a tap on `menu-item-<id>`; a submenu opens with a tap on `menu-sub-<index>`, counted from 0 with separators.

Still the system's own:
- Cut, Copy and Paste in text fields and on selected text. rune opens these itself and offers `on_field_menu` only where the system has no pop-up menus, which is not so on Windows. In a browser they are the browser's.
- The window's system menu (right click on the title bar).

Different from T3:
- Only the programs of "Open in" have icons (`PopupItem::program()`): rune's `PopupItem` carries only macOS symbols.
- The menu is solid, whatever the glass setting.
- A menu opened with the pointer shows no highlighted row until the pointer or an arrow key reaches one.

## What was just sent, the working rows (branch `fix/chat-feel`)
- **A sent message shows before the host answers** (`sent_now.rs`). The window keeps its own copy and draws it as the row the host's answer will become: in the turn for a steer, in the queue, or with the turn it starts. The copy goes when the thread holds one more message with that text, so it is never there twice. A message the host refuses goes back into the composer. New ways to send go through `show_sent`.
- **"Working for 5s" stands where "Worked for" will**, with the same height, and "Thinking" is the last row while nothing else is at work (T3's rows). The newest finished call says "Thinking" itself until something follows it, so no row comes and goes between two calls.
- **Gaps between rows are `TimelineRow::space_after`** and nothing else: a row brings no empty room of its own. The row with copy, fork, reply and the time is only under the last reply of a finished turn (`with_metas`), or below the work that came after it.
- **Pictures in the message box** have their thumbnail in the chip, and a number when two share a name (`chip_label_among`). The number is only shown: the text that is kept and sent is the one without it. The box has its own line height (`prompt_kit`), or the chips of two lines touch.

Different from T3:
- "Thinking" does not shimmer: a loop draws the whole window again. A faint time counts beside the last row instead, once the header is no longer right above.
- A steer the agent has not read yet stands where it will stay; T3 puts it under "Thinking" and moves it. It has the "Steer" label from the start, not T3's label for one that waits to be read.
- T3's buttons beside several own messages in a row are not ported.

## Linux (branch `feat/linux`, 2026-12-25)
Ochre runs on X11 and Wayland and ships as an AppImage (ADR-036). The AppImage has run on one Fedora desktop. Everything else was tested without a screen: Xvfb with openbox, nested Weston and Sway,
Mesa's software Vulkan, virtual sound devices, fake agents, and the AppImage's command line and window in Debian 12, Ubuntu 24.04,
Fedora 44, Arch and openSUSE Tumbleweed root systems. Other desktops, graphics cards and sound hardware: `TESTING-LATER.md`, "Linux".

- **Where the code is**: `ochre-os/src/linux/` beside `win/`, `ochre/src/service/linux.rs`, `ochre-ui/src/own_frame.rs`, `ochre-webview/src/chromium/`, `packaging/linux/`.
- **The program's path** is `clean_env::stable_exe()`, never `current_exe()`, wherever it is stored: in an AppImage the running file lies in a mount that goes away. Children get an environment without the AppImage's variables.
- **Child processes** carry a mark in their environment and lead a group of their own; a small watcher ends what carries the mark when the owner is gone, also after SIGKILL. A program that clears its environment and whose parent is gone can stay.
- **The window bar** is Ochre's own. `OCHRE_SYSTEM_FRAME=1` brings back the desktop's, which is also used on X11 when the window manager cannot move windows for a program.
- **The browser** is a headless Chromium of the system, or Chrome for Testing after a press on Download, driven over a pipe; `ochre-ui` paints its picture. Not WebKitGTK: it has no DevTools protocol, which agents' browser tools, screenshots and recordings use, and its child windows are X11 only.
- **Recordings** use ffmpeg, GStreamer or Cisco's OpenH264, whichever is there first; the last is downloaded at the first recording.
- **Voice** needs a processor with AVX2 for the local model. Packages set `GGML_NATIVE=OFF`, on Windows too.

Not there, or different from Windows:
- The browser: developer tools, dropping files onto a page, snap and flatpak browsers, HTTP sign-in for files a page loads, `Ctrl+Shift+=`.
- The window has no shadow and no round corners. The themed icon does not change while running on Wayland. If the desktop's portal hangs, the window starts dark and changes when the portal gives up.
- SnapShots on Wayland need the Screenshot and GlobalShortcuts portals and bring neither the app's text nor the flash; T3's helpers for GNOME, KDE, Hyprland and Niri are not ported. Dictation there is toggle only.
- Read aloud uses eSpeak NG only. Idle time is unknown on Wayland outside GNOME unless logind reports it.
- "Add to PATH" is not offered while the AppImage runs without FUSE.
- arm64 and musl systems are not built.

Seen once and not explained: Ochre still running 15 seconds after Ctrl+C in one end-to-end run; `outage::tests::a_new_owner_is_asked_what_became_of_a_message_it_does_not_remember` and the screen `welcome-terminal@typed` each differed once on a busy computer.

## Other machines (branch `feat/machines`, 2026-12-25)
The desktop window shows and controls Ochre on other computers (README, "Show your other computers in
Ochre's window"). Hosts say which computer they are, the client keeps a list of machines with their tokens
(`ochre-client/src/machines.rs`), `MachinePlatform` keeps a machine away from this computer, and `ochre-ui/src/machines.rs`
holds one `AppState` per machine. The sidebar lists the threads of all of them (`sidebar_list.rs`, `owner.rs`,
`machine_filter.rs`; branch `feat/merged-sidebar`, 2026-12-27). Pages and dialogs: `machines_ui.rs`. A browser client has none of it (`machines_stub.rs`).

Decisions:
- **The guard is the platform, not the caller.** A paired machine's window gets `MachinePlatform` around this
  computer's `Platform`. It refuses by default, so a place that forgets to ask does nothing. What the person
  picks is let through path by path (`user_chose`).
- **Every link of a host goes through `open_host_url`** (`host_links.rs`), and only from a click. Forge texts take
  `md::with_web_links`: rune's own right-click menu on a link would open it past the gate.
  `nothing_goes_around_the_gates` reads the source and fails on a new direct call.
- **Attachments of a machine are saved, not opened**: a file it named would otherwise run in a program here.
- **An MCP sign-in needs a second click** that shows the address, because the first one was on the machine's own text.
- **What holds for the whole program stays this computer's**: themes, language, time format, keys, the icon, the
  working shelf, dictation, SnapShots. `Client::show_on` gives a machine's client a handle to this computer's
  (`here()`, `device()`): it reads the device half of the settings there and writes it back there, and only the
  server half goes to the machine. The split is one exhaustive list in `ochre-wire/src/looks.rs`; a new field does not
  compile until it is on one side.
- **The page is swapped, the sidebar is merged.** `bring_forward` swaps the whole `AppState` with a parked one. Element keys keep focus, menus and
  terminals apart; the scroll position is restored by row (`TimelineFollow::go_away`), because the two timelines are the same
  element and heights of rows not drawn yet are guesses. A parked state is polled, never blocks,
  and only its threads are drawn, in the sidebar. The sidebar keeps its identity over a switch, or it would flash.
- **A row acts on its own machine.** rune gives every handler the state in front, so a row's handlers go through `Owner`,
  which finds the state of the row's machine and runs there. What that state needs of the window (a dialog, a menu, the page) it asks for with
  `tell_window`, or `in_window`, which brings it forward first. Two machines can hold equal thread and project ids
  (the same imported session), so a row's key, the selection, the order and the scope carry the machine; this computer's keys are as before.
- **The merged order is kept, not made per frame** (`Fleet.list`), and made again when a counter of one of the lists moves
  (`lists_changed`, `drafts_seq`, `finds_seq`). A new thing the order depends on has to move one of them. Without another machine
  nothing is kept and the old path runs.
- **A draft moves only when all of it can** (`draft_machine.rs`). A file belongs to the host it was saved on, so it is copied first, through this
  computer, and the draft stays where it was until the last one is there. What is typed or attached meanwhile comes along; leaving the draft or a lost
  connection ends the move and changes nothing. Send waits. A choice of model, permissions or workspace goes along only if the person made it, or that
  machine's own defaults would be lost; another model than the one shown is always told.
- **A balanced draft moves at three moments, as in T3** (`auto_balance.rs`): when it is open and the readings are in, when its machine went away, and when it is sent.
  In between it stays, or the window would change under someone's hands. By itself it never moves with files, onto a machine that has a draft of that project (two would become one, and Send
  would send both), or while a menu, a page, a dictation or another field is in use; that is asked again right before it leaves. A machine chosen by hand, or a branch only one machine has,
  ends the balancing of that draft, also when its launch fails.
- **What is on screen at Send is what runs.** A balanced move takes model, options, permissions, workspace mode and base branch along as if all of it was picked by hand (`exactly`), unlike a move
  someone chose. A machine that lacks any of it is no candidate. Whether the branch is there shows only after the move: without it nothing is sent, and the person is told.
- **Send of a balanced draft always waits**, for new readings and then for the move (`Sending`), 5 s each at most, and goes on by itself. The chip shows it; Escape, other words or another
  choice call it off. How it was sent (`SendAs`: the other key, in the background, what was already asked) goes along through every wait, so no flag is left behind on a machine.
- **Hosts are asked for their load only while a draft needs a machine or a Send waits.** A reading counts from when it came, not by the other machine's clock. A host leaves out
  a reading from before anyone watched; versions before 2026-12-27 send it, so one of those can be judged by an old reading until its next one, 5 s at most.
- **The preferences are in this computer's `auto-balance.json`, not in the settings**: those are sent to browsers and other machines. When it cannot be read, balancing stays off and the file is left alone.
- **One repository is one project** (`project_groups.rs`). Each host reads the remotes of its projects from `.git/config` and tells a
  normalised address, the folder inside the repository and an address to clone (`Slices.repositories`), with every login but `git` taken off. An older host tells nothing, so nothing
  merges. Rules of single projects are kept by project id, not by path as in T3: they are sent to browsers, and paths are not.
- **The other machine clones with its own login.** Only the address goes there; a clone that fails for want of one is its message in the dialog.
- **A message is sent by the state it was written in**, so nothing can move it to another machine afterwards.
- **An answer goes to who asked.** What rune hands back later (file dialogs, clipboard, `handle.update`) goes through
  `for_here`; `what_the_window_answers_later_goes_to_who_asked` reads the source and fails on a new one that does not.
- **A machine that can be away is treated as the browser treats its host** (`host_can_be_away`): a send waits 15 s, leaves
  once, or becomes a draft again. Coming back to the window tries all of them at once.
- **A name given in Settings > Connections is this computer's own**; the machine's name changes in its own General page.
- **"Also manage this computer" is off by default**, so a pairing gets no more rights than switching needs.
- **Closing the window asks for this computer's work only**, and shows it first: the other machines go on.
- **The token is sealed together with the address, the home id and whether HTTP was accepted.** The list is
  a plain file; changing it must not redirect the token.
- **`PROTOCOL` stayed.** What a host says about itself is optional, and older ones say nothing. The public
  address tells name and system only; version and kind come after pairing.

Traps:
- **The host in `ochre-ui` tests is a real engine in the same process.** "Open on the host" then means the
  computer the tests run on. With one guard switched off on purpose, a test of this branch opened real VS Code
  windows, with a network path as argument. So: tests of a machine use `Recorder` and `FakeHost`, never `NativePlatform`
  or an engine; `ochre-testdir` bars `ochre_os::editors::open` for the whole process; and `NativePlatform` does
  nothing visible under `cfg(test)`. A test program cannot be told by its folder: cargo's layout changed.
- **On Windows only asking whether `\\server\share` exists signs in to that server.** Compare such a path as text before
  any `exists`, `is_dir` or `metadata`. Under `cfg(test)` the reads panic when one gets that far.
- A path of a Linux host joined on Windows contains `\`. `HostFs` sends `/`; other places still have to.

- **A client that asks for its lists before it listens can lose the answer.** `open_parked` asks itself for both once it listens.
- **A fake host must not answer each `Subscribe` with a `Hello`**: the client subscribes at every hello.

Projects of one repository are one entry in the project filter also without other machines, as in T3 ("Keep separate" splits them). A remote on
`localhost` is no shared repository, and an SSH login other than `git` counts for a one-name path.

Not as in T3, with reasons: no map of environments; a machine that is away cannot be chosen for a draft, as nothing could be copied or sent there; "Add to another machine" clones and does not copy the files git ignores, as no host can list or send them yet; the palette's project choice for a draft still lists every checkout, because there it also chooses the machine; a remote is read from the repository's own config, without included files, `insteadOf` or SSH host aliases; thread groups, folders and the order of pinned threads stay within one machine,
because each host keeps its own, so a draft in a group is not balanced, nor one with repositories chosen for its worktree, as those are folders of one machine; Auto balance does not prefer machines that are always on, as no host tells, and has no notice that
some of its machines need an update, as one machine cannot update another here; its menu row has no icon, as rune's menus show none; Back and Forward go through the threads of the machine in front; the filter also shows each machine's
state and adds one, as there is no other place for it in the sidebar; the pull request state of folders is read for the machine in front only; a machine
is removed rather than switched off, as an idle one costs one connection; no several addresses per machine and no T3 Connect.

### Over SSH (branch `feat/ssh-machines`, 2026-12-27)
A machine can be reached with nothing but SSH (`ochre-client/src/ssh.rs` and `ssh/`, `ochre-ui/src/machines_ssh.rs`). One
system `ssh` per machine runs `ochre over-ssh` there (`ochre/src/over_ssh.rs`); its stdin and stdout carry a small tunnel
(`ssh/mux.rs`) between a loopback port of this window and the Ochre there. From there on it is a machine like any other.

- **One `ssh`, not T3's several commands and `-L`**: one sign-in per connection, it works where the server forbids
  forwarding, nobody else can take the port in between, and an Ochre that restarts there is found again.
- **The address is `ssh://[user@]host[:port]`**, in the list and sealed with the token. `Machines::remote` turns it into the port
  the tunnel has now, port 0 without one. The home id says whether it is the right machine.
- **`supervisor.rs` stays the only one that retries.** `Transport::ready` runs before each attempt and opens the tunnel again. An error
  that needs a person (`ssh::Error::needs_person`) is kept, and no `ssh` starts until `Tunnels::may_ask`, which only a
  press on Retry sets: retries in the background would lock an account, and nothing may ask by itself. A press is good for
  one attempt and a minute. An `ssh` that may not ask gets our `SSH_ASKPASS` too and is ended at its first question: `BatchMode` does not reach a jump host's, which would send empty passwords.
- **`ssh` asks through Ochre**: `SSH_ASKPASS` is this program, so `answer_ssh` is the first line of both `main`s. A new
  program that opens the window needs it too. Every question ends with `Told::Over`, which is what takes it off the screen.
- **An `ssh` ends with all it started** (`ochre_os::Family`: a job object, or its process group).
- **`ochre serve --while-used`** ends after two minutes without a user (`ochre_engine::in_use`) and without
  `work_in_progress` or `waits_for_later` (a thread armed for its usage limit or watching a pull request, an enabled scheduled task, a workflow with a trigger or a timer). `over-ssh` starts
  one, and so does `ochre mcp` when the owner it used has ended. A new way to use an owner has to hold an `in_use::User`, or
  it ends under its user. Nothing is ever stopped from the other side.
- **It has to outlive the connection**: Windows' SSH server ends the connection's job, so it is started outside of it. On
  Linux it goes into a systemd scope only where the user lingers: without that, the user's systemd ends its scopes
  at the last logout, while a plain process stays unless `KillUserProcesses` is on. It heeds logind's shutdown but no
  desktop's logout.
- **The tunnel leads to the host port** (`network_router`), as Tailscale and Cloudflare do, never to the owner's own.
- **`ssh/find.sh` is all that runs there**, in Base64, because the login shell may be bash, zsh, fish, csh or `cmd`. PowerShell
  as the default shell of a Windows SSH server is not supported.
- **Tests use `ochre-fake-ssh`** (`OCHRE_SSH_BIN`), which follows a JSON file. No test reads the real `~/.ssh`.

Not as in T3: nothing is installed there; `known_hosts` gives no suggestions; a password is not kept for the next connection;
picking a host fills the field and does not connect yet.

Open: no message is queued for longer than 15 s while a machine is away.
Hovering over a network path in a terminal beside the host still makes the host look at it, as before.

## Working section, tool names, subscription use, clips and thread links (branch `feat/eight-small`, 2026-12-25)
- **Working section at the top** (Settings > General, `working_on_top`): the shelf stands above pinned and active threads. Not in T3.
- **Tool names** come from `tool_names.rs`: Ochre's own tools have a written name, other MCP tools read "Execute code · UnityMCP". The full name stays in the row's details.
- **What is left of a subscription**: `usage_read` (`refresh`, at most once a minute) and `orchestrator_capabilities` (`usage` per provider), so an agent can pick where to send work. A provider without a known limit has no figure.
- **Clips** (`media_player.rs`) are compared with their file about once a second while drawn and at each press of Play. One that plays is left to finish.
- **Thread links** are `ochre-thread://<id>`; `t3-thread://` is still read. A bare one in a reply becomes a chip, in code it stays text.
- **A phone's keyboard** that was closed takes the focus from the message box (`layout.rs::keyboard_moved`), or the next touch would open it again.
