# Handoff

Read [MAP.md](MAP.md) first, then [DECISIONS.md](DECISIONS.md) (ADR-016 and ADR-017 are the
newest). Codex is deferred.

## Where it stands (2026-12-03)
- Waves 0-3, Phase 4 (4.1-4.9) and Phase 5 are done except Codex (deferred). Phase 5: 5.8 is done;
  5.1-5.7 (PDF, Office, audio/video, notebooks, fonts, archives, SQLite viewers) are not planned.
  Next is Phase 6, and only on purpose.
- Providers: Claude Code (stream-json + control protocol; rollback and fork via
  `--resume-session-at` / `--fork-session`) and OpenCode over ACP (permission modes enforced via
  `OPENCODE_CONFIG_CONTENT`).
- `cargo clippy --workspace --all-targets -D warnings` and `cargo test --workspace` pass.
- UI is checked headlessly (`ochre ui --script dev/ui-scripts/<x>.json --snap out.png --at mark:end`,
  throwaway `OCHRE_HOME`); never with injected cursor or key events. Synthetic SetCursorPos input
  produced a false "settings won't scroll" report; `settings_body_scrolls_with_the_wheel` covers it.
- Release: `packaging/package.ps1` -> `dist/ochre-<version>-windows-x64.zip`; `-Msi` also builds the MSI and `SHA256SUMS`.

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
  compaction failed/stopped rows; Claude `contextWindow` and Ultrathink options not offered.
- Tool visibility "hide all" hides every tool call; T3 hides only command, file, search and
  dynamic tools.
- Snooze wakes only on a new request; T3 also wakes on a fresh run failure.
- Auto-settle days fixed at 7 and view-derived (T3: 1-90 days or never, server-side, PR merge).
- Diff panel: no "Hide test files" / "Hide file tree" toggles and no incomplete-diff status lines.
- `t3.json` `runOnSettle`, `stopOnSettle`, `async`, `previewUrl` and the length limits are dropped.
- Usage-limit banner lacks "Snooze until reset" / "Wake now"; failure text is the fixed fallback.
- Rollback always restores files (no "Revert and keep changes", no shared-workspace refusal).
- Missing keybindings: Ctrl+Shift+N/C/E/H/K/T/[/], Ctrl+Alt+N/B, Ctrl+U, F6, Alt+Up (queue edit).
- Composer: approval/send placeholders and the stash empty state text are not T3's.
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
notice (no telemetry); the Codex setup card and the Codex / Pi history sources (Codex deferred, Pi
unsupported); the "Still connecting" / settings-read recovery screen (settings are local and
synchronous); the route-leave blocker (the buttons are disabled while importing instead);
managed-policy filtering; "Start without a project" in the empty home (built in 4.7);
Settings search terms (Ochre's settings have no search); the CLI "Add to PATH" row (not evaluated;
packaging is 4.9); the broken-CLI "Update" action (no compatibility advisory in Ochre);
Antigravity's "Installed · Sign-in not checked" (Ochre's check is definitive); "This connection
cannot control terminals / manage agents" (Ochre is local only). Known differences: the setup
terminal refreshes the agent after 2 s of quiet output instead of on process exit (Ochre cannot
observe the command's child process), and has no MCP / CLI. The Claude check relies on `claude auth
status --json` `loggedIn`; the signed-out output shape was not observed against a real CLI, so
verify it. Session import: no "N earlier messages were not imported" notice (no system-notice item
kind); a changed transcript is not re-imported into its existing thread; the 100,000-record cap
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
  Processes and Resource History sections, the Retry monitor action, the CPU speed limit stat and
  the Desktop and Monitor overhead cards. Battery is sampled every 5 s (no safe battery API). The
  inner table scrolls and has no horizontal min-width scroll (columns shrink instead).
- Processes: Windows listing comes from the owner's job object (1024-pid cap; a process that
  escapes the job is not shown; with no job only the owner), and Windows INT terminates, like T3.
- Traces: no exclusion of closed subscriptions (Ochre has no RPC streams), no OTLP export or URL
  credential redaction, no crash-safe rotation journal (rotation is skipped while a reader holds
  the file on Windows), no sampling of routine spans, byte-order tie-break for equal-count span
  names (T3 uses `localeCompare`).
- Keep-awake: uses T3's PowerShell hold on Windows; the macOS, Linux and WSL spawns are untested
  here and the Linux `tail` child may linger; the BackgroundActivitySettingsRow (profile selector)
  is not ported; settings are UI-only (no MCP or CLI).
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
- Side chats: the refusal while
  a worktree is pending; subagents as panel tabs; the subagent roll-up, the "Subagent waiting"
  banner and the snooze interactions; Lineage workflow groups, merge-back, stop and disconnect;
  general thread @-mentions and the thread chip hover card; the confirm-delete setting; the
  details card's densities (no measured height, so the layout does not adapt to content).
- Multi-model: the server-outdated gate and the worktree-layout approval gate (Ochre has
  neither); "Draft changed while preparing" (no async preparation); the Ultrathink prompt prefix
  (not offered); per-model traits for the extra models (the Reasoning column and speed/Ultracode
  hide while several are selected; the first model keeps the options chosen before, the others
  use defaults); Shift+Enter toggles the first listed model, since Ochre's list has no
  highlighted row.
- Triage: the Codex agent; OpenCode `--model`; T3-only paths. The repo `lasatre/ochre` does not
  exist yet: `ls-remote` falls back to `main` and the clone fails until it does;
  `OCHRE_TRIAGE_REPO` overrides it. The "Starting triage..." toast is untested headlessly.

**4.8 (provider switch with portable context handoff) is done**, in three commits (97d632e and
c06ad2b engine, 5e90906 UI and CLI, 97874bd other uses of the handoff). Core `handoff.rs` builds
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
- The locked state while a turn runs is not snapped when the turn ends mid-pick; the picker
  reopens unlocked.
- Delegated threads' first turn has no selection, so no divider is drawn before it.
- The picker footer shows the current Claude model on another provider's tab.
- Queued messages record the selection at send time, not at delivery.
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
expression is edited as text, with T3's validation and unknown-condition warning), editing a
project action's shortcut from this page (Ochre keeps it on the action: shown read-only with a
Project badge), macOS glyph labels, physical-key matching for other keyboard layouts and Option
glyphs, the web-only browser-shortcut notice, `composerRequiresModifier`, and commands for
features Ochre lacks (preview.*, composer.host / cycleHost / dictation / increaseEffort /
decreaseEffort, chat.newWithoutProject, editor.openFavorite, rightPanel.toggleMaximized), which
can be bound but do nothing.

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
custom CSS, Inspect app colors and background images (no CSS in rune), Open VSX theme search,
collections and their multi-remove dialog, resizing the editor panel, "Show where used", the
editor's eyedropper, HTML preview width, environment identification and the row layout's
Environment and Linked issues items (one environment, no issue links), glass on native popup
menus, font smoothing (macOS), an installed-font picker, and Mermaid's render-error text (rune
falls back to the code block).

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
provider (Ochre reads one account each), and the chart's screen-reader table.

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

Dirty buffers: unsaved text stays and is not touched by a reread (autosave usually lands within
0.5 s, as in T3). A clean buffer takes the new text; the caret stays at its byte offset, clamped
to the new length; scroll is rune's own. Missing files show "'path' does not exist."; other
failures the engine's text, or "Workspace query failed." for a task failure.

**Not ported / caveats**
- The Files tab's refresh also rereads every open file (T3 rereads only the selected one).
- The file explorer beside an open file has no refresh button of its own.
- A tool call that changes files outside the thread folder still counts as a mutation; a
  read-only Bash command also counts (T3 does too: commands may mutate).
- Comment gaps are not remapped when the agent changes a file under open comments.
- The refresh icon does not spin (no continuously repainting animations).

## 4.9 i18n and packaging (done 2026-12-03)
Commits: f559897, b8608b1, 7932834, 7090392, 759e808, fc59e18, 98bf504, fdee079, 9fec967,
5d570cf (i18n); d436d54 (packaging, was a17ecec before a history rewrite).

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
- The message timestamp tooltip, the long date and the elapsed labels are not ported.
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
- Packaging: the MSI is unsigned (SmartScreen warns); the ARP DisplayIcon is not set; the
  AppUserModelID is only on the Start-menu shortcut; a prerelease suffix is dropped from the MSI
  version (MSI versions are numeric); the release workflow has not run (it needs the
  `lasatre/ochre` repository); the winget manifest needs a real release URL and SHA256.

## Phase 6 step 2: the Browser tab (2026-12-04)
`crates/ochre-webview` is the only code that touches `wry` (WebView2 child windows, safe API, a fake
for tests). Engine: `preview.rs` (T3's address-bar rules, per-project history in
`<home>/browser/history.json`, the per-thread tab registry behind `Ochre::preview_*` so step 3's agent
tools can use it); the browser profile is `<home>/browser/default`; CDP goes through WebView2's COM API, no
debugging port (ADR-021). UI: `browser_ui.rs` (views, events,
airspace), `browser_view.rs` (toolbar, empty state, unreachable and download pages).
Choices: pages stay alive per tab, six at most (least recently shown closed, reloaded from the registry
on return, back history lost); a page hides whenever any rune overlay or toast is open, the panel is
hidden or another tab shows (no rect test: overlays have no readable rect); the loading bar is stepped
(a third asked, two thirds titled), the stop cross replaces T3's spinning arrow; page failures are read
from Chromium's error page text; `previewFocus` is "browser tab showing and no other field focused";
pages hand over the keys of `FORWARDED_COMMANDS` (page script posts them, the key rules resolve them).
Not ported: favicons are recorded but not drawn; the `browserLinkTarget`/search-engine settings, zoom,
find, annotate, capture, float and the More menu (2b and later); terminal links (Ochre has none);
configured `previewUrl` servers in the empty state; incognito/profiles; the tab strip has no
per-surface duplicate; Download reveals the saved file's folder rather than re-downloading.

## Phase 6 step 2b: browser tools (2026-12-04)
`fix(preview)` d7a... first: `previewFocus` is the page's own focus report (page script posts focus
and blur) or a `browser-*` toolbar key; every overlay builder is tracked (`Browser::track`): modals
hide the page, other overlay roots report their rects and hide it only when one intersects the page
rect (a root as large as the window is a dismiss layer and does not count; unmeasured counts).
Then: `ochre-webview` has a CDP connection per page (`cdp.rs`, over COM, ADR-021; emulated media, device metrics override, hard reload, clear cookies and cache),
wry zoom and DevTools. `browser_tools.rs`/`browser_tools_view.rs`: native More menu, zoom (T3's
levels), appearance, find bar (page script, count by text nodes), device toolbar with T3's presets
and viewport layout math (the page's native window is letterboxed and the override is told the CSS
size times the zoom). `browser_settings.rs`: Settings > Browser (agent access, link target,
floating preview, search engine + custom URL, default size/zoom/appearance). `browser_float.rs`:
the floating player (header drag, top-left resize, Open in right panel, close; closing the panel
floats the tab when Auto-show floating preview is on). Favicons are fetched once per origin
(`<home>/browser/favicons`) and drawn in tabs and cards; project-script `previewUrl`s order and
address the empty state's servers.
Debug-only dev hooks: `OCHRE_DEBUG_OPEN_BROWSER`, `OCHRE_DEBUG_BROWSER_SETUP`
(`zoom=1.5;device=iphone-se;appearance=dark`), `OCHRE_DEBUG_BROWSER_LOG`, `OCHRE_FAKE_WEBVIEW`.
Not ported: browser profiles (Default/Incognito, add/remove/clear, default profile; one profile
folder only), `browserArtifactsAfterDays` and the Recordings section (with recording), cookie import
and passkeys, the per-project agent-access override has an engine field but no UI row, the separate
preview window ("Open separate preview window"), annotate/capture buttons, the device toolbar's
aspect lock and drag-resize rails, the floating player's obstacle avoidance and snapping (it is
placed above the composer once and can be dragged), the find bar sits under the toolbar instead of
floating over the page (a native window covers rune), the Zoom row of the More menu is three items
(native menus have no inline buttons) and Appearance is a flat radio list, `browserLinkTarget` is
saved but chat and terminal links are not intercepted (rune opens markdown links itself, Ochre has no
terminal links), configured `previewUrl`s are not probed when no server listens there.

## Phase 6 step 3: T3's agent browser tools (2026-12-04)
`refactor(webview)` first: CDP goes through WebView2's COM API, no debugging port (ADR-021; unsafe is
allowed in `ochre-webview` only). Then `crates/ochre-engine/src/automation/`: plain async Rust over a
`PageLink` (CDP, usable from any thread) and a `PreviewHost` (open, attach, navigate, close, resize,
appearance, reveal, `is_shown`); `ochre-ui`'s `browser_agent.rs` is the window's side (a request travels
to the UI thread as a `BrowserJob` and answers through a oneshot; page events go back through a
broadcast channel; a page evicted by the six-page limit is made again for the next call). `snapshot.rs`
builds T3's `ariaSnapshot({mode:"ai", boxes:true})` text from `Accessibility.getFullAXTree` (iframes
merged in via `DOM.describeNode` + `frameId`) and `DOMSnapshot.captureSnapshot` (boxes, `cursor=pointer`,
link targets); refs are `ochre-<generation>-eN` (T3's `t3-` prefix is agent-facing, so it is Ochre's) and
die on a new snapshot, a frame navigation, a dialog closing or control changing hands. `control.rs` is
`SessionControl`: tabs belong to the thread whose agent opened them (a user's tab is unclaimed); a
person's own trusted input in the page (the page script posts `input`) takes control for 5 s, which moves
the generation and interrupts an action in flight; the agent's own CDP input is ignored for a short echo
window. Limits: 8 tabs per agent, 32 overall. `ochre-mcp/src/preview_tools.rs` has the twelve tools with
T3's schemas and descriptions (golden test names the few edits); gated at call time by Settings > Browser
"Agent browser access" or the project's override (T3 reads it when the agent session starts).
Verified in a real window: open, snapshot, type, select, click by ref, evaluate, wait_for, a confirm()
dialog (click returns when it opens, `preview_status` shows it, `preview_dialog`), upload through an
intercepted file chooser, hover, press, scroll, drag, background tab (`open:false`) with a screenshot, an
iframe, `save:true` PNG, resize, appearance, a failed navigation, close; no port listens but Ochre's own
MCP one. `OCHRE_DEBUG_AX_DUMP=<file>` (debug builds) writes the raw AX and DOM snapshots; the fake
Claude's `mcp-script:<file>` prompt runs a JSON list of tool calls and writes `<file>.out.json`.
Not ported: `preview_recording_start`/`stop` (the recording step); browser profiles (`profileId`, `profiles`
in status); HTTP sign-in challenges (WebView2 shows its own prompt; `authChallengeId` is never set);
T3's idle-tab reclaim (30 min) and the 5 s grace on closing; Playwright's selector engines beyond
`aria-ref`, CSS, `css=`, `xpath=`, `text=` and `role=name[...]` (no `>>` chains or `:has-text`);
cross-process iframes (their content is not in the tree and their elements cannot be targeted); native
HTML5 drag and drop (drag sends mouse events only); `[cursor=pointer]` and `box` come from one DOM
snapshot per capture, a generic wrapper without text, focus or a hand cursor is left out of the tree;
the file chooser status has no `accept` list; T3's `toolIcon` on results; keeping the agent's tab shown
between tool calls of a running turn (`PreviewAgentActivity`: the tab is revealed when it opens only);
a human has no "Take control" button, as T3's desktop has none: the page's own input does it.

## Phase 6 step 4: T3's Annotate tool (2026-12-04)
The Browser toolbar's Annotate button (MousePointerClick, T3's tooltips and labels) starts T3's overlay
in the page: `crates/ochre-ui/src/annotate/overlay.js` is `PickPreload.ts` as plain JS (tools Select/Region/
Draw/Erase, marquee up to 20 elements, comment box, style editor with `styleChanges`, Attach, Ctrl+Enter
sends, "Capturing…"), `overlay.css` is T3's generated Tailwind sheet (`--t3-` renamed `--ochre-`), the host
carries `data-ochre-annotation-ui`. `page_world.js` is react-grab's `getElementContext` (selector finder,
html preview, computed styles, component name, fiber stack). `browser_annotate.rs` drives it over the
page's CDP link: `Page.createIsolatedWorld` + `Runtime.evaluate(awaitPromise)` (the promise settles on
submit or cancel), the element handoff to the page world is a composed CustomEvent whose detail is a JSON
string, then `Page.captureScreenshot`, `annotation::crop_png` (T3's `cropAnnotationScreenshot` math), and the
overlay is taken down. `annotation.rs` is the wire: T3's `preview-annotation` record, the `<context>`
element and `[Preview annotation: <label>; ref=<id>]` marker (the chip carries the element as its id, as
review comments do; `review.rs` `ChipKind::Preview`/`Element` read it back), clamps (8000 comment, 4000
html/styles), the English target summary and its localized plural form. The crop is a pending image
`preview-annotation-<id>.png`; Ctrl+Enter sends the composer. A sent message shows T3's card
(`annotation_card.rs`): screenshot, page, comment, localized summary, style change count, elements.
`parse_wire` now tolerates attachment links after the envelope. Esc and the button cancel; a navigation or
leaving the tab ends it. Debug builds: `OCHRE_DEBUG_ANNOTATE=<json>` drives the overlay with CDP input
(`dev/annotate/`, README there). Verified in a real window: two elements (one inside an open shadow
root), a style change, a region, a drawing, Attach and Ctrl+Enter; a React 19 dev page gives
`component: Button`.
Not ported: voice input in the overlay (Phase 6 voice); react-grab's bippy hook, `Xt` component frames and
source-map symbolication (T3 sends only `stack[0]`, a host frame with no file, so the wire is the same);
the overlay's key isolation runs from pick start, so a page listener registered earlier sees keys typed
in the overlay first; the "page didn't load" reason is the button's tooltip (disabled button), as in T3,
not a toast; the sent bubble still shows the screenshot's link under the card; the screenshot's
`image` context record (Ochre's images are attachment links, so `screenshot: ref=` names an id with no
envelope entry); a bare `element` pick has no producer (T3 has none either; it only reads back).

## Phase 6 step 5: screenshot and recording (2026-12-04)
The Browser toolbar's camera button (between Annotate and Float, T3's tooltip "Screenshot · Shift-click to
record", "Stop recording" while recording) and `preview_recording_start` / `preview_recording_stop`.
`crates/ochre-video` encodes H.264 into MP4 with Windows Media Foundation's sink writer (the OS encoder: no
codec shipped, no licence, no C dependency; BGRA is converted to NV12 in Rust). It is the second crate allowed
`unsafe` (same lint pattern as `ochre-webview`), safe API only. `crates/ochre-engine/src/recording/`:
`session.rs` runs CDP `Page.startScreencast` (JPEG q90, acked at once; a `captureScreenshot` first and last so
a still or hidden page still makes a video) plus a page script (`input.js`, `Runtime.addBinding`) reporting the
person's pointer and keys; a worker thread decodes and feeds `timeline.rs`, which writes one frame per
`1/fps` (30 or 60) holding the latest picture (T3's compositor timer does the same), letterboxes a resized page
into the first frame's even size and draws `overlay.rs` (mouse-press ring, key badge, the person's cursor;
the agent's cursor and click ring are already drawn into the page by its input). Files:
`<home>/browser/artifacts/browser-recording-<ms36>-<8>.mp4` and `browser-screenshot-<site>-<ms36>-<8>.png`
(`preview_snapshot save:true` uses the same names and folder). `Settings.browser_artifacts_after_days`
(Maintenance > "Artifacts and logs") is applied by the cleanup sweep (hourly, on a change, "Delete now").
Agent recordings stop themselves just under 50 MiB (the file is kept), stop returns T3's artifact record
`{id, tabId, path, mimeType, sizeBytes, createdAt}` after moving the file into `<home>/attachments` as
`<thread>-<uuid>-mp4.mp4`; stop's deadline is 120 s. Settings > Browser > Recordings has the frame rate, key
and mouse press switches. Debug builds: `OCHRE_DEBUG_BROWSER_CAPTURE=screenshot|record:<secs>` presses the
camera on the first loaded page.
Verified in a real window with ffprobe: a 5 s recording of a CSS-animated page is H.264, 560x716, 151 frames at
30 fps (the square moves between frames), 71 KB; an agent recording (open, start, click, stop) is a 99 frame
mp4 in the attachments showing the click.
Not ported: T3's pulsing recording dot (a static red dot: no continuous animation); hardware encoding (the
software MFT is used); WebM / VP9 fallback (MP4 only); keeping a recorded tab painting while hidden (a hidden
page gives only its first and last picture); T3 refuses a recording over 50 MiB where Ochre truncates it;
person recordings have no size cap; the cursor and badge colours do not follow the theme; the toast has no
disabled state for "Copied!" (it reads "Copied!" for two seconds); the recording indicator for a tab started
by an agent only refreshes when the tab registry moves (it does on start and stop); T3's "Storage" page row for
rotated logs (Ochre has none).

## Phase 6 step 6: profiles, separate window, project access, links (2026-12-04)
Commits: 4e90ad2 (ADR-021 amended: unsafe in `ochre-webview` and `ochre-video` only), fb6d0c5 (profiles),
c0ec302 (separate window), 2fb9aa0 (project access), and 58f4c4f (links, with this note).

**Browser profiles.** `ochre-engine/src/browser_profile.rs` is T3's `browserProfile.ts` (built-in Default and
Incognito, 24 profiles, 48-char names, ids and names from `preview_open`), `BrowserSettings.profiles` and
`default_profile_id`. One WebView2 environment per profile folder `<home>/browser/profiles/<id>` (`WryFactory`
keeps one `WebContext` per folder; the old `<home>/browser/default` is moved there at start); Incognito is
WebView2's InPrivate mode and its folder is deleted at start. Settings > Browser > Browser profiles (`browser_profiles.rs`:
Add profile > Blank profile, rename, Set as default, Clear cookies and cache, Remove profile and data with
a confirmation); the tab's profile is a badge in the toolbar (when it is not the default) and "Profile: {name}"
in the More menu; the add menu's Browser entry has a profile list; Incognito visits stay out of Recently used;
"Reopen closed tab" keeps the profile. `preview_open` takes `profileId` (id or name, T3's schema and unknown-profile
error), `preview_status` lists `profiles`, `defaultProfileId` and each tab's `profileId`. Clear cookies and cache
runs in a live page of the profile or, when none is open, in a hidden page made for it. Checked in a real
window through the agent tools (`scratchpad/pr-prof.json`): a cookie set in Default is not in Work, both persist
across closing the tab, an Incognito cookie is gone after its tab closes.
Not ported: "Import from" (cookies from other browsers) and passkeys (T3's desktop-only heavy features); T3's
open tabs of a removed profile stay open, Ochre closes them (a folder in use cannot be deleted); the empty-panel
launcher list has no profile chevron (the add menu does); Incognito tabs share one private session until the
last of them closes.

**Separate preview window** (`browser_popout.rs`). The More menu's Open/Close separate preview window moves the
tab's live web view (`View::move_to`, wry `reparent`) into a second rune window (`rune::open_window`, always on
top) that fills it; the panel shows a note and "Close separate preview window". T3 mirrors screencast frames into
a window you cannot use; Ochre's stays interactive and keeps painting. Closing the window or the tab, or quitting,
puts the page back. Debug builds: `OCHRE_DEBUG_BROWSER_POPOUT=<seconds>`. Not ported: the window title does not
follow the page's later titles; no "skip taskbar".

**Per-project agent browser access.** Settings > Browser follows the "Applying settings for" picker; the Agent
browser access row is a `scoped_row` (Overridden for this project / Inherited from all projects, reset). The other
rows are inert in project scope (device settings), as T3.

**Links.** `links_ui.rs`: `open_link` is T3's `useOpenLink`: with "Open links in" on Ochre, an http(s) link in the
chat (every Markdown view) opens in a Browser tab of the open thread; Ctrl or the command key forces the system
browser; anything else goes to the system. Terminals: `ochre-engine/src/terminal_links.rs` finds T3's URLs and file
paths (with `:line:col`, the shorter reading when the whole text is no file, quoted paths); hovering one underlines
it with a hand cursor, a click opens it: a URL as a chat link, a path in the Files tab when it is a file of the
workspace (at its line), else in the system's program. A path is a link only when it exists. Not ported: links
across wrapped lines (the screen has no wrap flag), T3's compiler-format refinements (`.NET :line N`, pdb frames,
Maven `:[l,c]`), paths relative to the terminal's own cwd (the workspace folder is used), the 250 ms hover delay.

