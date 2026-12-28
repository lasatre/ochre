# Testing later

Things that need a real account, provider, device or network service. One bullet each: what to try, what to expect.

## MCP Apps (needs a real Claude Code and a real app server)
- Capabilities: start a Claude Code thread with an MCP Apps server (for example an `@modelcontextprotocol/ext-apps` example
  server). Expect `system/init.capabilities` to list `mcp_tool_ui_meta_v1`, `mcp_read_resource_v1` and
  `mcp_call_result_not_for_model_v1`; with an older CLI the tool stays a plain row.
- `mcp_status` shape: expect `mcpServers[].tools[]._meta.ui.resourceUri` (or flat `ui/resourceUri`) and
  `annotations.readOnly`. If a tool has no app row, log the reply and compare with `parse_statuses`.
- `mcp_read_resource` mime: the app content should have `mimeType` `text/html;profile=mcp-app` (text or blob) with
  `_meta.ui.csp` / `permissions` on the content. A server that sends another profile string will show a plain row.
- `mcp_call` result shape: from the app, call a read-only tool; expect `content`, `structuredContent` and no model turn
  (`result_not_for_model`). Check `tool_use_result` in the user message of a model-driven call carries the raw MCP result
  (else the row's `result` is the text only).
- Deny rules: add a `deny` rule such as `mcp__server` (or any with `*`) in Claude settings; expect app calls to say
  "A Claude deny rule may cover ...". With an unparseable settings file expect "Claude's permission rules could not be read".
  Check that `list_permission_rules` is accepted by the CLI version in use.
- The `@modelcontextprotocol/ext-apps` SDK in WebView2 (a hand-written fixture speaking the protocol was verified in a real
  window 2026-12-10: initialize, tool-input, tool-result, size-changed, `tools/call` through the live session, fullscreen
  refused without a click). Try the SDK's own examples (map, chart, PDF viewer): its `window.parent` checks should pass with the
  stand-in, CSP `connect-src` should block undeclared hosts, blob frames should load, and an app asking for fullscreen after a
  real click should get it.
- Picture quality: a theme change (light/dark) re-rendering the picture, and an app taller than 2000 (the picture itself was seen in a real window at 1.0 scale).
- Full screen: click inside the app, then trigger the app's own full screen button; expect fullscreen. Without a click expect
  it to stay inline. A tool confirmation should return it to the card first.
- Links and downloads: a click on an app link should open per the Browser setting; `ui/download-file` should ask, then save to
  Downloads and toast. A link posted with no click should be refused.
- App-left-page: an app that sets `location.href` should show "left its page and was stopped".
- OAuth / late-connecting servers: a server needing sign-in or still connecting when its tool is first called may make
  `mcp_read_resource` fail inside the 20 s window; expect a plain row, and no app after the server connects (no retry yet).
- Real timing: a slow `resources/read` (several seconds) must not block the turn; the row appears when the read finishes.
- The live app dialog's requests go through the host (S29c): with a real window and a real Claude Code with an MCP app server, open the app and use something that calls a tool of its server: a read-only tool answers at once, another asks "Allow {server} to run {tool}?" first. Expect the same answers as before; the headless harness cannot load a web view, so only the host methods (`an_apps_requests_run_on_the_host_through_the_threads_session`) and `HostBackend` are tested.

## Attachments on question answers (needs a real Claude Code)
- Ask Claude a question (`AskUserQuestion`) in a real thread, attach a file and an image to the answer through the card's
  paperclip, and submit. Expect the agent's next message to quote `Attached file "<name>": "<path>"` and to be able to read
  the file at that path.

## Suggested next prompt (needs a real Claude Code 2.1.340 or newer)
- Turn on Settings > Labs > Suggest next prompt, start a thread (the setting applies to threads started afterwards, or on
  restart) and finish a turn. Expect a `prompt_suggestion` line on the stream-json output a moment after the `result`, and the
  empty composer to show it as its placeholder with the Tab key cap. If nothing arrives, the CLI may only send it in an
  interactive session; check the thread with `ochre trace` and the provider output.
- A restart-continuation turn and a delegated task must not show one.

## Background activity and provider updates (needs a laptop and a real Claude Code)
- Host power: on a laptop unplug it with the Battery saver profile (or turn on Pause on battery) and watch `ochre.log` /
  the Git panel: remote Git refreshes should stop within the host power interval (30 s active, 5 min idle for Balanced),
  and resume when plugged in. Windows Battery saver should pause Balanced (Pause on host low power). Lock the session
  (Win+L) for longer than the idle interval: Git fetches and provider health checks pause (the PowerShell query reads
  "locked" through `OpenInputDesktop`; if it never does on some Windows build, the lock rule is inert).
- A minimized or unfocused window: Balanced stops remote Git refreshes 45 s after the last key press; Performance does not.
- Update check: with an old Claude Code installed, Settings > Providers should show "Update available: install <version>"
  within the first health check, from `downloads.claude.ai/claude-code-releases/latest` (native install) or the npm
  registry (npm install). "Update now" should run `claude update` / `npm install -g @anthropic-ai/claude-code@latest` and
  the row should go away once `--version` shows the new version. Try with no network: Refresh should toast "Could not check
  provider updates".

## Outside-agent tools (needs a real Claude Code)
- `submit_output`: from an outside MCP client, `thread_send` with `output_schema` to a Claude thread; the agent should call
  `submit_output` once and `thread_wait` should return `output`. Check a wrong value is rejected with what did not fit and
  that the agent corrects it, and that it works in a plan-mode and a read-only (supervised) thread.
- `thread_fork` `merge_back`: fork a real thread, work in the fork, `merge_back` into the parent, then message the parent;
  the reply should show it knows what the fork did (the context block is sent as a message prefix).
- `tool_search` from a real agent (Claude Code defers MCP tools): the agent finds `thread_*` tools by name or purpose.

## Small batch 1 (2026-12-10)

### Open in (needs real editors installed)
- Details card: with VS Code, Cursor or Zed installed, open a thread, click "Open in {editor}". Expect the editor to open
  the thread's folder in a new window (VS Code and Cursor get `--new-window`), a toast "Opened in {editor}", and the editor
  to stay open after Ochre quits.
- The chevron lists the installed editors with the favorite checked; picking another changes the button's label without
  opening anything; restart Ochre and expect the same favorite. With none installed expect "No installed editors found" and a
  dimmed button.
- Ctrl+O (with a thread open) opens the same editor. In the file viewer, the icon button opens that file (VS Code: at the
  file; JetBrains: in the thread's project) and with File Manager chosen shows it selected in Explorer.
- JetBrains IDEs: with `idea` only reachable through Toolbox scripts or `C:\Program Files\JetBrains\...`, expect it to
  appear in the list. With both Zed Preview and Zed stable installed, expect stable to open.
- File Manager: with a replacement file manager (Files, Directory Opus) expect reveal to use it; with stock
  Explorer expect `/select` to highlight the file.

### Thread notifications (needs the real desktop session)
- Settings > Notifications: choose "Notifications with sound" and turn on "In-app notifications". Run two threads; while one
  finishes in the background expect T3's sound and, with Ochre focused on the other, a toast "Thread completed" with
  "Open thread". Click it and expect the thread to open and the toast to go.
- Minimize or switch away, let a thread finish or ask for approval: expect a Windows toast ("Thread completed" or "Approval
  needed", body the thread title), the sound, and a red count on the taskbar button ("9+" above nine). Click the toast:
  Ochre comes forward on that thread. Focusing the window clears the count.
- With the MSI installed the toast should carry Ochre's name and icon; from a dev build it says "Windows PowerShell".
- Do Not Disturb or Focus Assist: expect no toast, but sound and badge still work. Snooze a thread and let it finish:
  expect nothing. Stop a running turn: expect nothing.
- Sound with no output device, or a busy exclusive-mode device: expect silence without errors.

### `/goal` (needs the real Claude Code CLI)
- In a Claude thread send `/goal <criteria>`. Expect no "Goal set: ..." chat message, the banner "Goal set" or "Pursuing
  goal" with the objective, and the agent to keep working. If the CLI under `-p --output-format stream-json` does not print
  its synthetic "Goal set: " reply, the banner never appears: capture the stream and compare with `next_goal`.
- After an unmet check expect the banner to count "1 check" with the reason in the hover text; if the agent's work after a
  Stop hook feedback is missing from the chat, the CLI sends its `result` before continuing: the translator drops items that
  arrive with no turn open.
- When the goal is met expect "Goal complete". `/goal` shows it, `/goal clear` removes it (banner gone), Clear on the
  banner does the same. `/goal pause` should be refused with "Claude goals cannot be paused or resumed...".
- Send `/goal <new>` while the agent works: expect the turn to stop and the new goal to start (not to steer into it).

### Timeline minimap (needs a real mouse)
- Open a thread with a dozen messages in a wide window: expect a short rail of strips left of the messages, the strips for
  the turns on screen brighter. Move the pointer along it: expect the strip under it to lengthen with its neighbours
  tapering (fisheye) and a card with your message and the reply's first three lines beside it. Click a strip: the message
  should land about 24 px below the timeline's top. Scroll the chat and watch the lit strips follow without lag.
- Wheel over the rail should scroll the chat. Tab to the rail, then Up, Down, Home, End and Enter should move and jump.
- Hover just above or below the rail for the Previous turn and Next turn chevrons; Next should be missing at the end.
- Narrow the window (or open the details card) so the gutter is under 48 px: the rail should show only while hovered.

### Boring sidebar (needs a real mouse)
- Settings → Labs: turn on the boring sidebar. Expect project folders; hover a header for the compose button (and the count
  to hide), click it for a draft in that project; right-click for New thread, Copy path, Pin project, Project settings.
- Close a folder with threads that work or wait: the dot (blue working, amber needs you) and the count show; restart Ochre
  and expect the folder still closed. Keep a thread open in a closed folder: it stays listed.
- With seven or more threads: "Show N more" then "Show less". Turn on Two-line folder rows and compare with Appearance.

### Pull request and CI tools (needs a real GitHub account, `gh auth login`)
Use a scratch repository you own and a thread on it; `ochre pr ...` works from the CLI with `--thread` or `--project`.
- Stacks: open two stacked PRs on a repository that has GitHub's stacked pull requests, then `ochre pr merge --stack --head <sha>`
  on the top one. Expect both to merge (the merge-async poll ends "merged"); after changing the lower PR's head in between,
  expect "The stack changed. Refresh it before trying again." If the stacks endpoint answers 404 expect "is not in a stack this
  host can merge". With `--auto --stack` expect auto-merge armed on the top PR for every layer (`includeStack` is github.com only).
- Auto-merge: on a repository that allows it, a PR whose required checks still run: `pr merge --auto --head <sha>` should answer
  state `open` and GitHub should show "auto-merge enabled"; with the checks green already it should merge now. On a repository
  with a merge queue it should enqueue (state `open`). With auto-merge disabled in the repository settings expect "Auto-merge needs
  write access on this repository, and the repository has to allow it."
- Merge methods: `--method squash|rebase|merge` on repositories that allow only some; the refusal should read "This repository does not
  allow squash merges. Pick another method." `fast-forward` is refused on GitHub.
- Review threads: leave an inline comment as another account, then `pr read --include threads` should list it with its id;
  `pr respond --review-thread <id> --body ... --resolve` should post the reply and resolve it on GitHub, `--unresolve` reopens it.
  Try a thread id of another PR: expect "The named subject did not belong to the named pull request."
- Reviews: `pr review approve --head <sha>` on someone else's PR (you cannot approve your own: expect GitHub's refusal text);
  with a newer push in between expect "The head is now ..., not ...". Line comments `--comment path:12:text` and a range
  `path:10-12:text`, and `--side old` on a removed line; a line outside the diff should fail with "is not in this PR's diff".
- Listing: `pr browse --involvement reviewing|authored`, `--state merged`, a `--query` with quotes in it, and a repository with more
  than 100 PRs for `--cursor`. If GitHub's search index lags, a just-opened PR may be missing for a minute.
- Diff: a PR of more than 300 files (GitHub refuses the whole diff): expect the first page of files with a `next_cursor`.
- CI: `pr logs` on a PR with a failing Actions job (tail ends with the error), on an expired log (>90 days or deleted) and on a
  job that never started (billing block): expect the check run's output and annotations in `detail`. `pr rerun` with two failed
  jobs of one run should send one rerun-failed-jobs request; with a passing job in the selection, one job per run and the others
  told "GitHub re-runs one job of a run at a time."; external (non-Actions) checks say they cannot be re-run. With a watch on the
  thread, a re-run should keep the thread working until the checks run again.
- Rate limits: exhaust the GraphQL budget (many `pr browse` calls) and expect "GitHub API rate limit exceeded. Requests resume when
  the limit resets." rather than a raw error.
- Draft and labels: `pr create --draft --label bug`, then `pr update --ready`, `--draft`, `--add-label`, `--remove-label`,
  `--request-reviewer <login>` and `org/team`; an unknown reviewer should say "No reviewer named ... can be requested on this PR."
- `gh` itself: confirm the installed `gh api graphql -X POST --input -` reads the document from stdin and that `--hostname` with a
  Enterprise Server host works; there `isMergeQueueEnabled`, `includeStack` and the stacks endpoint may be missing (expect GitHub's text).

## Pull request page (needs a real GitHub account)

- List: open the page with several projects on GitHub (and one on GitHub Enterprise Server); expect one search per host with all
  its repositories, rows grouped Authored / Review requested / Others, label colours, +/- counts and the checks and review glyphs.
  Type `label:bug author:me review:required` and expect the host to narrow (and the typed words to override the Filters menu).
  "Load more pull requests" past 99 rows grows the page; a search past 1,000 matches says to narrow it.
- Detail: Summary, Timeline and Code of a PR with real bots, reviews with no body, outdated threads and a fork head. Mergeability
  is `unknown` right after a push (GitHub computes it later): "Resolve conflicts" must not show for it.
- Merge: Merge with each method the repository allows (the button label follows the pick; "Confirm merge?" expires after 3 s),
  Enable auto-merge on a PR with pending required checks, Disable auto-merge, and "Merge now" from the ... menu. A head that moved
  since the page loaded must refuse with "The head is now ..." and offer "Load new commits".
- Branch: "N behind" -> Update with merge commit / rebase (GraphQL `updatePullRequestBranch`); Delete branch on a merged PR;
  "Approve workflows to run" on a fork PR whose workflows wait for approval.
- Review: add line comments in Code, submit Comment / Approve / Request changes (own PR: only Comment); a review of a moved head
  is refused and keeps the draft. Viewed marks must show on github.com and a push after marking shows "Changed".
- Checkout: "In a separate worktree" for a same-repo PR and a fork PR (`pr-N-<branch>`), then again (reuses the worktree);
  "In this repository" with uncommitted tracked changes must refuse; "Resolve conflicts" opens a draft in the worktree with the prompt.
- Links: with Settings > Source control > "Open pull requests in Ochre" on, click a PR link in a chat message and a terminal; a
  `#issuecomment-` or `/files` link opens Timeline / Code; Ctrl-click opens the browser; a commit link of the thread's repository opens
  its diff. Turned off, every link opens the browser.

## Review guides, stacks and the page's second pass (needs real Claude Code and GitHub)

- Guides: turn on Settings > Commits & pull requests > Review guides, open a PR with a real checkout of its repository and press Write
  guide. Expect "Reading the change..." for minutes, a toast when it ends away from the tab, and stops whose excerpts sit inside real
  hunks. A real `claude` must accept `--tools Read,Grep,Glob,Bash --allowedTools ... --permission-mode dontAsk --setting-sources ""`
  together with `--json-schema` and `-p`; if it refuses a flag the run fails with "The review guide could not be written: ..." and
  the Failed state shows it. Check that a push to the PR makes the guide read "Written before the latest push." and Rewrite works,
  that a fork PR guide fetches `refs/pull/N/head`, and that no scratch worktree or `refs/ochre/review-guide/*` ref is left behind.
- Guides from an agent: `write_pull_request_guides` with two PRs, then `read_pull_request_guide` while running and after.
- Stack rebase: needs a real stacked PR chain (GitHub stacks API). "Rebase stack" pushes with `--force-with-lease` through your own
  git credentials: confirm the push works for an https remote with the credential manager and an ssh remote, that a fork layer is
  refused unless "Allow edits from maintainers" is on, that a conflict names the layer ("PR #N conflicts with the layer below it ...")
  and that nothing half-pushed is left beyond the layers already reported. Merge stack / Auto-merge stack / Cancel stack auto-merge
  share the engine path tested earlier; check the dialog text lists the right layers on a three-layer stack with one merged layer.
- Quick actions: hover a row and Merge / Close / Ready for review / Reopen on real PRs (Merge on a stacked PR must say to open it).
- Reactions: add and withdraw each of the eight on the description and a comment; counts and your own highlight must match github.com.
- Author search: "Search people..." in Filters > Author against a large organisation (GraphQL `assignableUsers`).
- `#diff-` links: a github.com `/files#diff-<hash>R12` link opens Code and scrolls to the file; check a renamed file and a path with
  spaces. Timeline anchors (`#issuecomment-`, `#discussion_r`) open the tab but do not scroll to the comment yet.
- Preview browser: a link that opens in a new window in a page shown in the Preview tab and names a PR of an open project must open
  the PR page, not a new tab (needs a real web view).
- Composer popover: Review button on the Code tab opens it under the button; Escape and an outside press close it; the draft survives.

## Small batch 4 (branch `feat/small-batch-4`)

### Managed policy (needs admin rights and a throwaway machine or VM)
- Write a policy file to `C:\Program Files\Ochre\policy.json` (e.g. `{"schemaVersion":1,"organization":"Example Corp",
  "settings":{"auto_titles":{"value":false,"locked":true}},"limits":{"maxRuntimeMode":"auto-accept-edits"}}`), start Ochre
  and expect: Settings > General > "Generate titles" dimmed with "Managed by Example Corp." on hover, Settings > About an
  Organization row, "Full access" refused for a new thread with "Example Corp limits threads to Auto-accept edits."
  `ochre policy show` should say the running owner loaded it (restart it after a change). Delete the file afterwards.
- Generate `ochre policy templates <dir>`, copy `windows\ochre.admx` and `windows\en-US\ochre.adml` to
  `C:\Windows\PolicyDefinitions`, open gpedit.msc > Computer Configuration > Administrative Templates > Ochre, set
  Organization and "Broadest permission mode", `gpupdate /target:computer /force`, then restart Ochre: the same limits
  should apply, and `ochre policy show` names `HKLM\SOFTWARE\Policies\Ochre\Ochre`. With a policy file too, Ochre must
  refuse to start (exit code 77, a message box from `ochre-app.exe`). Intune delivery is the same registry key.
- Only the registry reader is tested against the real HKLM (a read of a system key); every Group Policy shape is tested with
  an injected reader.

### Background service (needs a real logon)
- `ochre service install --home <dir>`, sign out and in: expect no window, an `ochre.exe` owner running
  (`ochre service status` shows the log under `<dir>\logs\boot-service.log`), and `ochre endpoint` answering. Kill the
  owner in Task Manager: it should be back within a minute. `ochre service uninstall` should end both and remove the task.
- The install, run, restart and uninstall of a throwaway task were run by the env-gated test
  (`OCHRE_TEST_SCHTASKS=1 cargo test -p ochre --test service_task`); the logon trigger itself was not.
- While the service owns the data directory the window refuses to start ("the Ochre background service owns ..."). Check
  that message appears in `ochre-app.log` when you double-click Ochre.

### Prompt links (needs a browser and the OS)
- `ochre scheme register` (or install the MSI), then open `ochre://new?prompt=Hello%20there` from the browser's address
  bar or a Markdown link: expect Ochre to start (or the open window to come to the front) with a draft "Hello there",
  the toast "Prompt added from a link", and nothing sent. Windows may ask once which app opens `ochre://` links.
- Add `&repo=owner/name` for a repository in one of your projects: the draft opens in that project. For one you do not
  have: the toast "You don't have owner/name" with Clone and "Use without project".
- A link with a zero-width space in the prompt: the persistent "This prompt had hidden characters" toast. A prompt over
  8,000 characters: "This prompt is longer than 8,000 characters, so Ochre did not open it."
- Start a headless owner (`ochre serve`) with no window and run `ochre "ochre://new?prompt=x"`: it should say no window is
  open. Click "Copy prompt link" on a sent message and in the palette and paste the link into the address bar.

## Multi-repo projects

- A real Claude Code turn in a worktree thread of a plain folder holding two repositories: it should read and edit both
  (the `--add-dir` grant), and `/add-dir`-style access prompts should not appear for the repositories outside its folder.
- A project whose `t3.json` has a real `worktreeLayout` (for example the submodule example in T3's doc) on a machine with
  `sh` or Git Bash: approve it in Settings > Projects, start a worktree thread, then delete the thread with cleanup on. The
  tests use `cmd`/`sh` one-liners only.
- A project folder on a drive other than the repositories it tracks: the thread gets worktrees for the reachable ones and
  the others are refused with T3's message.
- Windows without Developer Mode: a worktree thread of a plain folder with files links them as junctions and hard links;
  check that editing a linked file reaches the original and that deleting the thread leaves the originals.
- ACP agents (OpenCode, Kiro, ...) are not told about folders outside their folder: check whether they can reach the other
  repositories of a task folder when those sit beside the project folder.
- A plain project folder with one repository inside that has a real GitHub remote: commit, push and create a pull request
  from the Git button, then see its badge in the sidebar and its page. With two such repositories, do it from each one's
  section in the details card. The tests use a local remote and a fake `gh`.
- Group Policy `worktreeLayoutCommands = Disabled` on a real machine: a worktree thread of such a project says so.

## Codex (built against `ochre-fake-codex`, never run against a real account)
- Sign-in detection: with `codex` installed and signed out, Settings > Providers and Welcome should say "Codex CLI is not
  authenticated. Run `codex login` and try again." (with `CODEX_HOME` set in the instance's env, the message names it); after
  `codex login` in Welcome's terminal, Refresh should clear it. The check starts `codex app-server` and reads `account/read`.
- Real frames: start a thread with Codex and read a reply. Check the app-server accepts `initialize` (experimental API, the MCP
  app extension and `optOutNotificationMethods`), `thread/start` with our `config` keys (`tools.update_plan.enabled`,
  `shell_environment_policy.set.OCHRE_THREAD_ID`, `mcp_servers.ochre`), and `turn/start` with `collaborationMode`,
  `additionalContext`, `approvalPolicy` and `sandboxPolicy` objects. A schema rejection shows as the turn's failure message.
- Models: the picker should list `model/list`'s models with Reasoning and, where offered, Service Tier; a chosen effort and
  tier must reach `turn/start`. Names, defaults and `hidden` models may differ from what the fake offers.
- Approvals: in Supervised, ask for a command (card, Allow runs it, Deny gives the model a refusal and the turn goes on) and a
  file edit (card, then the diff in Changes); in Accept edits edits need no card; in Full access nothing asks; in Plan the plan
  arrives as a Proposed plan card and Implement works. A permissions request (`item/permissions/requestApproval`) and an MCP
  elicitation (a connector asking to use an app) show as cards; check the elicitation's accept answer is taken.
- Questions: a `request_user_input` question card with options and a free answer.
- Interrupt and steer: Stop ends the turn as interrupted with the thread usable after; a message sent while it runs joins it.
- Rollback and fork: roll back a thread two turns, send, and confirm Codex continues from the kept turn (it should not remember
  the reverted ones); fork from an earlier turn and check the branch. Needs a Codex that supports `thread/revert` and
  `thread/fork` with `lastTurnId`.
- Resume after restart: close Ochre mid-thread, reopen, send; the same Codex thread should resume. If Codex cannot resume it,
  the turn fails with "Codex could not resume this conversation" and the next message starts a new thread.
- Goals: `/goal <objective>` should start work, show a Goal row, continue on its own across turns (inside one Ochre turn) and
  end when Codex marks it complete; `/goal`, `/goal pause`, `/goal resume`, `/goal clear` per the replies; an objective over 4,000
  characters is refused with T3's text. The five second grace may be too short or long for a real continuation.
- Rate limits: after a turn, Usage > Limits should show Codex's session and weekly windows from the live updates (not only the
  ChatGPT endpoint); a real usage-limit stop should record the reset time and the "Codex" label on the thread.
- MCP apps: with an MCP server whose tool names a `ui://` app, the timeline should show the app picture, and the app's tool calls
  and resource reads should work through `mcpServer/tool/call` and `mcpServer/resource/read`.
- Prompt suggestions: once main's Labs switch is merged and wired, `thread/sample` should return a short predicted prompt.
- Ochre's own MCP server: a Codex thread should list the `ochre` tools (`mcp_servers.ochre` with the bearer header) and call
  them; `request_secret` waits up to an hour (`tool_timeout_sec`).
- Compaction: `/compact` runs `thread/compact/start` and the row should get its before and after sizes; Codex may count tokens
  before or after the completed item.
- Windows launch: `codex` installed by npm is `codex.cmd`; check it starts without a console window and that Settings'
  executable path accepts either file.
- `CODEX_INTERNAL_ORIGINATOR_OVERRIDE` is not set (T3 sets "T3 Code" to get its model catalog); check the catalog a plain
  client gets still lists the models you expect.

## Pi (built against `ochre-fake-pi`, never run against a real Pi)

Needs Pi 0.84.3+ and Node.js 22.19+ (`npm install -g --ignore-scripts @earendil-works/pi-coding-agent`), signed in (`pi`, then `/login`) or an API key.

- Status and models: Settings → Providers → Pi enabled, refresh. The picker should list your models (with the provider as
  sub-provider), "Pi default" first, Thinking levels per model (xhigh/max only for models that opt in) and a Service Tier where a
  provider extension advertises `serviceTiers`. Signed out should say "Pi has no usable models...".
- Does Ochre's extension load? `pi-ochre-extension.ts` is written to `<home>\pi` and passed with `--extension`; it is TypeScript run
  by Pi's own loader against `@earendil-works/pi-coding-agent` and `typebox` from the Pi install. Check no extension error appears
  in a thread, that Ochre's tools show up as `mcp__ochre__...` (ask Pi to list its tools), and that one works
  (`orchestrator_capabilities`).
- Permissions: Supervised asks before bash/edit/write (cards, Allow runs, Deny gives "bash was declined in Ochre."), reads never
  ask; Accept edits lets edit/write through; Full access asks nothing. Check the `tool_call` hook's `ctx.ui.confirm` really arrives
  as an `extension_ui_request` `confirm` with title `Allow <tool>?` (the cards depend on that title) and that the message is the
  tool input as JSON.
- Turn flow: a normal turn ends once (`agent_settled` then idle). Try a turn that ends on a provider error, an interrupt mid-tool, a
  steer mid-turn, `/compact` (does Pi answer `compact` after the compaction events, as the adapter expects?), and an extension
  command that starts no agent run (the `handled` disposition path).
- Resume, rollback, fork: close Ochre mid-thread, reopen, send (same session file, `--session`). Roll back two turns and fork from
  an earlier turn: Ochre writes a branched copy of the JSONL (header `parentSession`, entries root-to-leaf); confirm Pi accepts that
  file (the header shape is assumed from Pi's session format) and remembers only the kept turns. The turn cursor is `get_entries`'s
  `leafId`.
- Service tier and thinking: choose a tier on a model that has one; the extension sets `service_tier` on the request. A model
  switch resets thinking to the model's default.
- Windows launch: `pi` from npm is `pi.cmd`; check it starts with no console window and that stopping a session leaves no `node`
  process behind (Ochre runs `taskkill /T /F`).
- Usage: Usage page → Pi should read `~/.pi/agent/sessions` (or `PI_CODING_AGENT_SESSION_DIR` / `PI_CODING_AGENT_DIR` in Ochre's own
  environment, not the Pi instance's env).
- Untrusted project folder: Pi skips project extensions; the extension's notice should appear on the first turn.

## SnapShots (Windows; checked only against windows Ochre opens itself)

- Press both Shift keys with another app focused (Notepad, a browser, Explorer): the sound plays, the window flashes, Ochre comes to
  the front and the draft has a wide tile with the app name (no `.exe`) and title. Rolled Shifts while typing capital letters must
  not trigger it. A synthetic Shift press from a script must not either.
- Capture quality across apps: Chromium and Electron windows, UWP apps, a maximized or minimized window, a window on a second
  monitor, a DPI-scaled display, a game or video player (PrintWindow can return black for GPU-only surfaces: if so, Windows Graphics
  Capture is the next step).
- Accessibility text: open the data dialog on a capture of Notepad, a browser (large trees, the 2.5 second budget and the
  32,000-character cut) and an app that answers UI Automation slowly. Password fields must show no value.
- The agent gets T3's block: send a message with a capture to a real provider and ask what is on screen and which button is where.
- Change the shortcut to Ctrl + Ctrl, Alt + Alt, Super + Super; each should work with no restart. Turning the setting off must
  release the hook (no capture on Shift + Shift).
- Pressing the shortcut over Ochre itself does nothing; pressing it while a capture runs is ignored until it finishes.
- Sound: Whoosh, Click and Off in Settings; the first sound after launch may need the audio device a moment.

## Codex update check (2026-12-10)

- With a real Codex install older than the latest release (npm install and a standalone install under `~/.codex/packages/standalone`), open Settings, Providers and press Refresh: the Codex card shows "Update available" with the version. Update now should run `npm install -g @openai/codex@latest` or `codex update` and the version should move.

## Issue trackers (2026-12-10)

- Real GitHub issues: with `gh auth login` done and a project whose origin is a real repository, open Issues (sidebar or Ctrl+K "Open issues"). Rows, labels, assignee avatars and comment counts should match github.com; open one, change its state (Open / Completed / Not planned / Duplicate), comment, add a label and an assignee (needs triage access, else the refusal toast), edit the title and description. On github.com with issue statuses enabled the state menu lists the repository's statuses; on a GitHub Enterprise Server it lists the four plain states.
- Real Linear key: Settings, Source control, Issue trackers, Linear: paste a personal API key (https://linear.app/settings/account/security), Save: it should show "Connected as <handle>" and the workspace. Bind a project to a team; its issues list beside GitHub's. Change state (the team's own columns), comment, label, assign; an Linear issue URL pasted in a thread should open as a tab. Check a second account with Add account, and that Disconnect clears the bindings.
- Real Jira site: Site `yourteam.atlassian.net`, the account email and an API token (https://id.atlassian.com/manage-profile/security/api-tokens). Bind a project; list, read (description and comments come back as Markdown), comment, move along a transition, create. On a Service Management project the composer offers "Internal note" / "Reply to customer": check an internal note stays hidden from the portal. A description with attachments or panels must refuse an edit with "Edit it in Jira.".
- Agents against real trackers: `ochre issue list|read|create|comment|state|link` and an agent calling `link_issue`; the thread's sidebar row shows the "Linked issues" item and the details card lists the issue.
- Rate limits (GitHub 403, Linear RATELIMITED, Jira 429) should show the tracker's message with the page still usable.

## Voice input
- Real microphone: Settings > Voice > Record, speak, Play. Expect the bars to move, 10 s stop, playback of your voice. Unplug the microphone mid-recording: "Mic disconnected" capsule.
- Priority list with a USB or Bluetooth headset: plug in, Refresh; it lands below System default; move it up, it says "In use"; unplug, System default is used.
- Model download: Settings > Voice > Models > Download on Whisper Small (compact); expect a progress bar, "Verifying download...", then Use model. Cancel mid-way removes the partial file. Repeat with a model already in the Hugging Face cache (no network use) and with Use existing on a downloaded `ggml-*.bin`.
- Accuracy and speed: dictate English and another language with tiny, small and large-v3-turbo; Translate to English with small; Test model shows the raw words. The ignored test `crates/ochre-voice/tests/local_smoke.rs` does this with synthesized speech.
- Real cloud keys: OpenAI, xAI, OpenRouter (pick a model from the live catalog); expect text in the composer; a wrong key gives "rejected this API key" with a Settings button. Nothing was sent to the real APIs by the tests.
- Hotkey feel: Ctrl+Shift+D tap toggles, hold (over 300 ms) records while held in Auto and Hold, Toggle never ends on release; Esc discards; Send while recording sends the transcript.
- Transcript cleanup with a real model, and the correction cue ("scratch that").
- GPU: not built in; a build with `--features gpu` needs the Vulkan SDK.

## Workflows
- Real scripts: put `<home>\workflows\hello.ts` from `skills/ochre-workflows/SKILL.md` (the quick start), turn on Settings > Labs > Workflows, start it with `ochre workflow start dependency-report --key a --input "{}"` against a real project and a real Claude. Expect an `agent` thread (hidden from the sidebar, opened from the run's step), a "Needs you" question you answer on the page or with `ochre workflow signal '{"choice":"upgrade"}' --run R --wait approve-upgrade`, and a result that parses from the agent's final json block (try a `returns` schema with nested objects; a wrong shape should get two correction messages, then pause the run held).
- GitHub: with `gh auth login` done, an `issues.opened({ project })` and a `pullRequests.opened({ project })` trigger should start nothing for what exists at load and one run per new item within a minute; `pullRequests.wait` should end when checks settle or the PR merges; `issues.comment`, `pullRequests.act(..., "merge")` need a throwaway repository.
- A real webhook: `ochre workflow hooks` prints `/api/hooks/<workflow>.<name>/<secret>`; send `curl -X POST -H "X-GitHub-Delivery: 1" -d hi http://127.0.0.1:<mcp port><path>` twice: one run, then `duplicate`.
- Daily / every across a real clock and a restart: a run that sleeps for a day resumes after the app restarts; `daily("09:00")` fires within 10 minutes of the time only.
- Restart in the middle of a run (kill the owner while an agent step runs): the run replays and keeps watching the same thread.
- Window feel: the Workflows page with many runs, the Definitions editor on a large file (it blocks while saving), keyboard use.

## Remote control (Phase 7)
- The browser client in a real browser with a GPU: from an unpacked release zip run `ochre serve`, `ochre pair`, open the link in Chrome or Edge. Expect the WebGPU canvas (headless runs only saw the CPU canvas), math and Mermaid in a reply, and no console errors.
- The host socket from a second machine: pair it first (`ochre pair --url <address>`, then `POST /api/auth/pair` with the secret), `POST <address>/api/ws-ticket` with `Authorization: Bearer <that session's token>`, then a WebSocket client on `/rpc?ticket=...`. Expect `hello`, and after `{"type":"subscribe"}` a `snapshot` then `synchronized`; creating a project from the desktop window should arrive as an `events` message. The token in `endpoint.json` must get 401 there: it works on this machine only.
- A real long-running turn over the socket: subscribe to a thread (`subscribe-thread`) while a real Claude turn streams; expect `push` `text-delta` messages and then the recorded items as `events`. Only the fake provider and a missing Claude binary were used in tests.
- Terminal frames over a real socket under load (`yes` in the terminal): expect at most about 20 `push` `terminal` frames a second and a responsive socket; compare bytes per second with the T3 terminal stream.
- A slow or stalled client on a real network (pause a WebSocket client for a minute while threads run, then resume): expect a resume, or a fresh `snapshot` once 20,000 events have passed.
- Scrolling on a phone whose browser blocks WebGL (Cromite does by default): flick the thread list and a long chat up and down. Expect no
  slices of old rows, a solid composer instead of glass, and one hint about WebGL that leaves by itself. Then allow WebGL for the site and
  reload: the glass is back and scrolling is smoother. Headless runs only imitate the browser that drops a canvas copied onto itself.
- Pairing from a real phone: `ochre pair --label phone --url <reachable address>` (an address from `ochre network status`; never forward anything to the MCP port, which is the owner's), scan the QR, expect the `/pair` page to say "Paired" and `GET /api/auth/session` with the cookie to list the scopes; then Revoke in Settings > Sharing & access and expect the phone's socket to close within a second and its next ticket request to get 401.
- A real HTTPS proxy in front of the owner (Tailscale serve or cloudflared): pairing works and the cookie carries `Secure`; from a second machine straight to the port over HTTP, pairing is refused with the `ochre auth insecure` hint, and works after `ochre auth insecure on`.
- Scanning the QR drawn in Settings with a phone camera (the squares are 4 px; check it reads on a high-DPI and a normal screen, light and dark theme).
- Sleep/wake and a long idle: a paired session idle for more than 30 days must pair again (only unit-tested with a fake clock).

## Approvals, composer and timeline polish (batch A)
- "Always allow this session" on a real Claude Code turn (Supervised): ask for two Bash commands of one kind; pick `...` > Always allow this session on the first. Expect the second not to ask (the session rule is `destination: session`, so a new thread or a restart asks again, and nothing is written to `.claude/settings.local.json`).
- The same with a real Codex (command, file change, a permissions request and an MCP app elicitation that offers a session choice: expect acceptForSession; an elicitation without one shows no `...` menu), a real OpenCode (expect the agent's `allow_always` option, and that its saved rule matches what the card said), Kiro (no menu: its allow_always saves a workspace rule) and Pi (the identical confirmation, same tool and arguments, does not ask again; a different command does).
- Approval placeholder: with a Claude approval open, type a reason and Enter: the agent receives it as the decline reason. With a Codex or OpenCode approval open, the composer says "Send a message to decline and redirect the agent"; Enter declines and the text goes out as the next message.
- Ultrathink on real Claude: type the word in a prompt on a model that has it (Opus 4.7, Sonnet 5): the trigger reads Ultrathink and the Reasoning column is locked with the note; remove the word and it unlocks. Send "Ultrathink:\nfix it" and pick High: the prefix goes away. Check the real turn thinks harder.
- Context window on a real Claude Opus 4.6 / Sonnet 4.6: the trigger names 1M (the default); `/context` inside the session shows a 1M window; picking 200k restarts the session on `claude-opus-4-6` without the suffix. A custom model slug gets no suffix.
- A real turn that fails (for example a model the account cannot use) shows the red "Failed" status in the sidebar until the thread is opened, and the boring sidebar's folder shows the red dot.
- Settings > Voice: play a real recording and drag the position slider (while it plays, while paused, and after it ended): the audio follows when the drag ends and the clock agrees.
- Delete confirmation off (Settings > General): Delete thread (header menu, palette, sidebar) and a side chat's trash button delete at once; on again, they ask.

## Parity batch E (keybindings, settings, appearance)
- Send shortcut: in Settings > General pick "Ctrl + Enter always"; in the composer Enter adds a line, Ctrl+Enter sends, Ctrl+Shift+Enter does the opposite while a turn runs (queue vs steer). Pick "for multiline prompts": a one-line prompt sends on Enter, a prompt with a line break needs Ctrl+Enter. Check with an input method (IME) composing text that Enter confirming the composition never sends.
- Increase / decrease effort: bind keys to `composer.increaseEffort` / `decreaseEffort` in Settings > Keybindings, press them in a real Claude thread: the level steps and wraps; with "ultrathink" in the prompt body they do nothing; with a leading `Ultrathink:` the prefix goes.
- Maximized right panel: open a Browser tab (a real web view), press Ctrl+Alt+E: the native page fills the area beside the sidebar and follows the layout; again restores. Resize the window while maximized.
- Project action shortcut: in Settings > Keybindings click the pill of a Project row, press a new chord, Save; then press it in the thread: the action runs. Remove clears it on the action.
- Open VSX against the real registry: Add theme > search "Dracula": results with icons; Install one (both appearances arrive), install it again (asks to update), pick a theme with a variant and see it paired. Try with no network (an error line, nothing installed) and a very slow link (the dialog stays usable; closing it mid-install leaves the library untouched on failure).
- Installed fonts: Settings > Appearance > Typography, the chevron beside a font family lists the installed families (check a machine with several hundred); pick one, the preview line and the app follow; "System default" clears it.
- Resize the theme editor: drag the grip at its top-left corner; the colors list scrolls inside; the size is kept while the editor stays open.
- pnpm / bun / yarn / mise: with Claude Code or Codex installed through each tool, the Providers page shows "Update available" when the registry (or `mise latest`) is ahead, and Update now runs the tool's own command (watch the first pnpm run: it asks `pnpm --version` once).
- SnapShots icon: capture Notepad, a Store app, an elevated window and a window of a program with no icon; the strip shows the real icon or the letter.
- Diagnostics: Settings > Maintenance: the Host state card reads right on battery, on mains, with Battery saver, and after a minute without input (Idle · Ns); the CPU speed limit shows a value under 100% on a throttled laptop (Windows power mode "Best power efficiency"). "Retry monitor" appears only when the sampler is degraded or stopped, which is hard to cause: with the monitor's owner outside a job object the list note makes it appear (run the UI from a plain terminal and press it).
- Usage chart screen-reader table: with Narrator on, move over the chart on the Usage page and read the table (caption, columns, rows).
- Workflows editor: type in the Definitions field with the window narrow and wide; check the colours change with the theme, the caret and selection are visible, Tab and IME input behave like the file editor.
- Chat reflow: float a Browser tab (close the right panel with "Auto-show floating preview" on), drag the player left over the chat: the column narrows beside it while 640 points remain, then the player floats over the column and keeps off the composer.

## Parity batch H (subagents, lineage, mentions, import)
- Subagent waiting, real run: let a delegated task (Ochre's `delegate_task`) or a Claude subagent ask a question or need an approval while its parent idles. Expect the line above the parent's composer "Subagent needs input/approval" with an Open question/approval link (the headless fake resolved the wait on restart, so the banner itself was only unit-tested and seen as the side chat version), the approval card in the parent's composer area, the parent's sidebar row showing the need, and a snoozed parent waking early. Two children say "2 subagents need ..."; a side chat and a subagent together say "2 threads need ...".
- Elapsed labels in motion: start a delegated task that runs a minute; the timeline row's right end counts "12s", "1m 05s" once a second while the parent is idle, and the Lineage row (details card) shows "1m"; both stop counting when it finishes.
- Merge back with a real provider: fork a thread (Fork from latest turn), run a turn there, press the merge icon on the Lineage parent row; the source opens, and its next message carries the "Context handoff (merge_back ...)" block (seen with the fake). Before the fork has a finished run the button is dimmed with T3's hint.
- Stop and Disconnect with a real session: Stop on a running delegated task ends its turn (the parent gets the cancelled result); the Lineage "..." menu appears only while a provider session is live, "Disconnect agent session" stops the turn and the next message starts a fresh session (resumes the provider session id).
- Thread @-mention: type `@` and a few letters of another thread's title; pick the row, send, hover the chip in the sent message for the card, click it to open the thread; a side chat of the open thread opens as a tab. The composer's own pills show no hover card (rune has no hook).
- Multiple-model send: Shift-click a second model in the picker (the headless script could not synthesise a Shift press), then change the Reasoning level and speed in the open picker: the column stays and applies to the composer's own model; send and check the launched threads (the first has the chosen level, the others the defaults).
- Re-import: import a Claude Code session, keep using the same session in `claude` (or append lines to its `.jsonl`), import again: the Ochre thread gets the new messages (history replaced, turns recounted); continue the thread in Ochre and import after more `claude` activity: nothing changes. A transcript with a trailing non-message record much newer than its last message is re-read on every import (bounded by the import limits); look for slowness with many sessions.
## Browser, HTML replies and terminal links (gaps batch G)
- Terminal links: in a real PowerShell terminal print `at src\\a.rs:12:4`, `> src\\a.py(3)f()->None` and `(app)/page.tsx:3` (files must exist), and `cd` to a folder with a space in its name; hover rests 250 ms before the underline, a click opens the file at that line, and the prompt's folder is a link. Ctrl+/ and Ctrl+6 in Vim or nano do what they do in Windows Terminal.
- Selectors: ask an agent for `preview_click` with `locator: "#list >> text=Save"` and `selector: "li:has-text(\"Pay\") > button"` on a real page; expect one match each, and a strict-mode message when several match. A `role=` inside a chain answers an invalid-selector error.
- Launcher chevron: with a thread open and no tab, the Browser row shows a chevron; it lists Default and Incognito (and your profiles) and opens the tab in the one picked.
- Remove a profile with a tab open in it (Settings > Browser): the tab stays, its cookies are gone, and its folder under `<home>/browser/profiles` disappears after you close the tab.
- Floating preview: float tab A, drag and resize it, then float tab B from the More menu; B appears where A was with its width. Close, float again: it starts in the corner.
- Separate preview window: no taskbar button, still above other windows, page stays live.
- Device toolbar: lock the aspect ratio, type `500` in Width; Height changes with each digit, the page changes on Enter or blur.
- Recording: with a dark and a light theme, an agent recording shows the cursor and click rings in the theme's accent colour. An agent recording past 50 MiB ends with "The recording exceeds 50 MiB. Make a shorter recording."
- HTML replies: a page whose file has a second hard link is refused; an image `src` using `&sol;` or `&Aacute;` entities resolves; a web page that resolves to this PC's public address is blocked by the proxy; changing the interface or code font in Settings > Appearance re-fonts an open full-screen page.
- MCP Apps: leave a note from an app, run `/clear` and send a message; the agent no longer receives that note.

## Providers (gaps batch F)
- Codex subagents: in a real Codex thread ask it to spawn a subagent; expect a subagent row that opens a child thread with the child's commands and answer, and "Completed" when it ends. Approvals the child asks for are still refused (see HANDOFF).
- Codex wake turns: start a background command or subagent, let the turn end; when Codex continues alone expect a new turn of the thread (no message), checkpoints and a finish.
- Codex live output: run a long command; opening its row shows output while it runs, the whole output at the end.
- Codex image generation: ask for an image; expect a "image_gen.imagegen" row with the saved path; open the file.
- Codex `model_reasoning_summary`: set it in `config.toml` (e.g. `concise`) and check reasoning rows follow; Codex before 0.171: a compaction keeps the app's instructions (the agent still follows them).
- `codex exec` writer: pick a Codex model as the source control writer and write a commit message, a title and a branch name; review guide with a Codex model on a real PR (reading the scratch checkout, 20 minute limit); `ochre triage --agent codex` opens Codex on the playbook.
- Pi: an extension `editor` dialog opens with its text in the answer field; a dialog with a timeout closes by itself; usage with `--session-dir` in Pi's launch arguments; Pi as the writer model (a model the user's `models.json` defines; one from an extension is refused with a message).
- Devin: a turn that runs a shell command shows its output in the tool row (needs a Devin account); Antigravity: send an image, a PDF and a text file (agent sees them), ask for a multi-step task (plan row), type `/logout`, install on a nearly full disk (refused).
- Mistral Vibe: provoke a rate limit (retry notices, then a usage limit); GLM: the context meter shows tokens after a turn.

## Parity batch D (gaps/d)
- Toast replacement: in a release build, let one thread finish twice in a row while Ochre is in the background; expect one toast for it in Notification Center (the second replaced the first), clicking it focuses that thread, and no sound beyond Ochre's own.
- Prompt link with `pr=`: with a project whose remote is the repository and a real pull request, open `ochre://new?pr=owner/name%23N&prompt=hi`; expect "Check out" to make a worktree on the PR head, run the setup action and open a thread there with `hi` in the composer. With a thread already linked to that pull request, expect that thread to open instead.
- Auto clone: open a link naming a repository you do not have; "Clone" should clone under `<home>/projects` (needs network and git auth), then open the draft with the prompt.
- `worktree_handoff`: in a real Claude Code thread ask the agent to call it with a branch and a continuation prompt; expect the worktree, the move when the turn ends, the setup action, then the continuation turn in the worktree with the conversation resumed.
- Submodules: create a worktree of a repository with real (https/ssh) submodules; expect them checked out, and empty with `"worktreeSubmodules": "none"` in t3.json.


## Parity batch B (gaps/b)
- Diff panel: with test files among the changes (`*.test.ts`, `tests/`, `__snapshots__`), the flask toggle hides them ("N test files hidden" with "Show test files" when only tests remain) and the folder-tree toggle hides the file list; both survive a restart.
- Comments on a file under review: while a comment is open on line N, let a real agent insert lines above it; expect the comment to follow its code, not stay at N.
- Pull request page on a real repository: toggle a `- [ ]` item of your own description (the box saves and the PR changes on GitHub); react to a review and to a review-thread comment (GraphQL needs a token with `repo` scope); hover a reaction for "You, ana and 2 others reacted with thumbs up emoji".
- Revert: on a merged pull request, "Revert changes" asks twice, then GitHub opens a pull request that reverts it (needs write access).
- "Add to agent" on selected diff lines and guide-excerpt lines, and "Add to chat" on a comment: each opens a thread with the prompt in the composer; check the quoted lines and the pull request context.
- Hold Shift on the pull request list: every row shows its quick actions; release it and only the hovered row does. Check with the window focused by real input (the headless run cannot press Shift).
- Review guide: open a guide at stop 3, close the pull request tab, open it again: expect stop 3. Settings with a project picked: the review guide model and instructions can be overridden for that project and used by "Write guide".
- Worktree setup card: start a new thread with "Start from remote" on a real remote (Fetch base branch running, then Check out files) and on a multi-repository project (Check out files shows "name (n of m)").

## Muse Code (built against `ochre-fake-muse`, never run against a real Muse or a Meta account; 2026-12-11)
- Launch and handshake: with Muse installed and signed in (`muse login`), turn Muse Code on in Settings > Providers, press Refresh and start a
  thread. Expect `muse serve --trust-workspace` to start, `initialize` to answer (`schema.version` 1, `grantedCapabilities` listing
  `sessionMcp`), `model/list` to fill the picker, and a first reply. If `initialize` is refused, compare its reply with
  `apps/server/src/orchestration-v2/testkit/fixtures/muse_*/muse_transcript.ndjson`.
- Models and efforts: the picker should list Muse's catalog with a Reasoning column from each model's `variants` (a model with `variants:
  "unknown"` gets low to max). Pick a non-default model and effort and check the next turn uses them (`session/setModel` before
  `turn/start`). "Default" should be the catalog's `isDefault` model.
- Approvals: in Supervised mode ask for a shell command. Expect a Bash card; Allow, "Allow for this session" (only when Muse offers a
  session-scoped choice: look at `availableChoices` in the card's request) and Deny (Muse's `abort`, with your words as `feedback`).
  Check that Deny does not leave the turn hanging and that a file write asks as Write or Edit. Full access should start Muse with
  `--disable-sandbox`, `approvalMode: allowAll` and `:unrestricted`, and never ask.
- Questions: have Muse ask a question (`request_user_input`); a single and a multiple-choice card; answers by label, a typed answer as a
  note or free text (the 500 character limit).
- Steer, Stop, `/compact`: steer a running turn; Stop one (expect `turn/interrupt` and an Interrupted turn within a second or two; with
  none in 30 s the turn is ended and the process restarted); `/compact` (expect the compaction row; nothing to compact fails the turn with
  Muse's reason).
- Resume and fork: close Ochre, reopen, send on an old thread: `session/resume` with the saved id, then the mode set again. A fork or
  rewind should hand over the conversation as text (Muse has no native fork). Delete the session folder under `<museHome>/sessions` and
  send: expect "gone" once, then a fresh session.
- Ochre's MCP server: `session/start` and `session/resume` carry `config.mcpServers.ochre` (`streamableHttp`, `mode: optional`, a bearer
  header). Ask Muse to call an Ochre tool such as `thread_list`. With an old Muse that grants no `sessionMcp` the turn fails with "Update
  Muse Code to a version that supports session MCP servers."
- Subagents and workflows: have Muse spawn a subagent and run a workflow. Expect a subagent child thread with the prompt and the result
  (Muse 1.4 shows no child items) and one Workflow row listing its agents. A subagent still running when its turn ends stops recording.
  A turn Muse starts by itself (after a background agent finishes) should appear as a turn without a message.
- Child approvals: in Full access a workflow child's approval is answered by Ochre; in Supervised it shows as a card on the current turn.
- Retries: with a flaky model request expect one "Retrying" row per chain that becomes "Retried" once the model answers.
- Windows launcher: Muse installed as a `.cmd` shim (for example by mise or a package manager) should start through `cmd.exe /d /c`; a
  path with spaces or `&` should still work. Check `\\?\` workspace roots in turns on a real Windows Muse.
- API key: `META_API_KEY` in the environment of Ochre must not reach Muse (the process uses `muse login`); setting it in the provider's
  Environment must.
- Usage: after a few turns, Settings > Usage should show Muse Code (allow it first). The folder is what `initialize` reports as `museHome`;
  compare token counts with `<museHome>/sessions/**/session.jsonl` (`model_completed` events). The Session and Weekly windows should
  appear after Muse's first `usage/changed` and survive between runs; a quota failure (429) should say when it resets.
- Text generation: with a Muse model as the writer (Settings > Commits & pull requests), a commit message and a thread title should come
  back as JSON from a read-only host in an empty folder; check no session log is left behind unwantedly and that a signed-out Muse says
  "Muse Code is not signed in. Run `muse login`".
- Update check: with an older Muse, Providers should show "Update available" from `https://api.meta.ai/muse-code/channels/muse-stable`
  (`MUSE_CHANNEL=muse-canary` for canary). On Linux or macOS with Meta's launcher "Update now" runs it with `MUSE_SYNC_UPDATE=1` and the
  version should move; with mise it runs `mise upgrade muse`; on Windows there is no button. The channel manifest's shape
  (`{"version": "x.y.z-R<n>"}`) is T3's, never fetched here.
- Sign-in state: Muse has no signed-out signal; a signed-out Muse should show "Muse Code returned no models" (the catalog is empty) or fail
  on the first turn with Muse's own error. Check which happens and whether Welcome's "Sign in" (`muse login` in its terminal) should
  show earlier.

## Cursor (not built)
- Install Cursor's CLI (`cursor-agent` or `agent`) and run `<cli> --help`: look for a headless mode that streams JSON events (a
  `--print`/`-p` flag with `--output-format stream-json`, and a flag to take user input as stream-json too). If there is one, record a
  session with a tool call and an approval, write `ochre-fake-cursor` from it and an adapter modelled on `provider/claude.rs`; if the
  CLI only has an interactive TUI or an editor-bound agent, Cursor stays out. T3's own provider uses `@cursor/sdk` in a Node process
  (proprietary licence), which Ochre does not ship.
## Parity batch C
- GitHub issue reactions against a real repository: react on an issue and on a comment of an issue, then remove it; expect the counts and your highlighted pill to follow.
- Jira "Search people…" in the Assignees picker (a real site with more than one page of assignable users): type a name, press Enter, pick a person; expect the assignee to be added to the existing ones.
- Jira table writer: edit a Jira description that holds a Markdown table; expect a real table in Jira.
- Worktree setup card with a real remote: launch a worktree thread with "Start from remote" on a slow network and with a repository that has submodules; expect Fetch, Check out, Init submodules rows with elapsed times, then Cancel mid-fetch removes the worktree and keeps the message; Work locally sends it in the project folder.
- A project setup action that waits: expect the Run setup script row to run and fail the launch on a non-zero exit.
- Viewer-permission refusals on a repository where the account has read access only (labels, reviewers, close, merge).
- Review requests to an organization team (`org/team`) on a real repository.
## Chat audit fixes (batches 1 to 4)
- Message copy buttons: press Copy message on a user message and on an assistant reply (the last message of a turn), paste elsewhere; expect the text and the check mark for a second.
- Fork from this response: press the fork icon under an older assistant reply in a real Claude Code thread; expect a new thread that ends at that turn (a provider that cannot branch gets the digest, as the menu's "Fork from latest turn").
- Reply to this response: send a message with a reply pending against a real provider; expect the agent to see the quoted opening as an assistant quote and the sent message to show the chip.
- Code block "Run in terminal": a `bash` fence with one line (finished reply) runs in a new terminal of the thread; try a multi-line, a `\`-continued and an unfinished fence (no button).
- File link chips: right-click a file link and a path in inline code in a reply of a real thread; expect Open in {editor} (VS Code with the line), Reveal in File Explorer, Copy relative path and Copy full path. Ctrl-click opens the editor; a plain click opens the Files tab at the line.
- Web link menu: right-click an https link; expect Open in integrated browser (when a Browser tab can open), Open in system browser, Copy Link.
- Provider status banner: sign Claude Code out (or point its binary at nothing) with a thread open; expect the banner with Open provider setup, Refresh (and "Refreshing..." while it runs) and the dismiss button.
- Branch changed: check out another branch in a local-checkout thread's folder; expect "Branch changed from ..." with Restore branch; Restore checks the old branch out (blocked while a turn runs).
- `#` pull request menu with a real GitHub repository: type `#12` and `#fix`; expect rows with repository and title and a chip that sends `[#12 title](url)`.
- Attach button menu: press the paperclip; expect Files... and Folder... in a menu; pick a folder and drop one from Explorer; expect an `@folder` chip.
- Over-long prompt: paste more than 120,000 characters and send; expect the alert, nothing sent, and the alert following the text as it shrinks.
- Editing a queued message with a real running turn: press the pencil on a queued row; expect "Editing in the composer" and Cancel; send replaces the queued message, Cancel brings the old draft back.
- Model favorites: star a model, open the star tab in the rail; expect it listed with its provider icon; pick it from there across providers.
- Save to workspace: plan card menu > Save to workspace in a real plan-mode thread; expect the dialog with the last path, the file written under the thread's folder and the toast.
- `t3-thread://` links: have an agent with the Ochre MCP server mention a thread it launched (`<t3-thread://<id>>`); expect the title as the link and a click opening the thread.


## Reachability (7.5, branch feat/reach)
- LAN from a phone: first with plain HTTP refused (the default): Network access on, open `http://<address>/pair#x` on the phone and expect the page to say the link was not used. Then `ochre auth insecure on`, Settings > Sharing & access > Network access on, accept Windows Firewall's prompt for Ochre (private networks), create a link, pick "Local network" in Reach this machine via, open the URL from a phone on the same Wi-Fi. Expect the pairing page to load over http and the link to work once; an address on another subnet (guest Wi-Fi) must not answer if it is not private.
- Firewall prompt and choice: decline the prompt, then expect the phone to time out while "Reachable at" still shows (Ochre cannot see the firewall); allow it and retry.
- Adapter changes: with Network access on, plug in or disable an adapter (phone hotspot, VPN); within 15 s the address list should follow, and a pairing link made before keeps its address.
- Real Tailscale: install Tailscale, sign in, enable MagicDNS and HTTPS certificates in the admin console, switch Tailscale HTTPS on; expect the `https://<machine>.<tailnet>.ts.net/` row to turn into the URL after the certificate is made (can take a minute). Open it from another tailnet device. Switch it off and check `tailscale serve status` no longer lists it. Try with HTTPS certificates off (expect the admin console hint) and with another app on 443 (expect "Port 443 already serves another app", and that app's route untouched).
- Real cloudflared quick tunnel: install `cloudflared` (winget), switch Cloudflare tunnel on with Quick tunnel; expect a `*.trycloudflare.com` URL once Cloudflare answers (DNS can take 10 to 30 s). Open it from a phone on mobile data and pair. Kill the connector from Task Manager: expect it back within a few seconds, with a new address. Disconnect and reconnect Wi-Fi: expect "Connecting to Cloudflare…" then a restart within about 3 minutes (6 unready checks), sooner if the adapters changed.
- Real named tunnel: create a tunnel in Cloudflare Zero Trust, add a public hostname whose service is `http://localhost:<host port>` (shown in the dialog), paste the token, expect the hostname to appear as ready. With the wrong service the row should say it does not reach Ochre; with a bad token, "Cloudflare rejected the tunnel token".
- Pairing link brake: from a second machine, post 11 wrong secrets to `/api/auth/pair` quickly; expect a 429 with Retry-After, and that a good link pairs even then.
- The owner token stays here: through the real tunnel and the real Tailscale address, `curl -H "Authorization: Bearer <token from endpoint.json>" <address>/api/auth/session` must answer 401, before and after a Revoke; `ochre auth list` on the PC keeps working.
- Closing Ochre with Tailscale HTTPS on: `tailscale serve status` lists nothing on that port afterwards, and starting Ochre brings it back. Try the window's close button, Ctrl+C in `ochre serve`, and logging off (Windows gives about 5 s).
- A cookie and another port: pair a phone at the Tailscale name, publish a second program on another Serve port that prints its request headers, open it, and use the `ochre_session` it prints against Ochre: expect 401.
- A real browser's framing and policy: a page on another origin that frames `/` and `/pair` shows nothing; the app connects in Safari on iOS (its socket is allowed by name in the policy).
- Preview shortcuts with a real web view: Ctrl+L, Ctrl+R, Ctrl+J and Ctrl+K from a page work, docked and floating; `window.ipc.postMessage("key:mod+...")` from the page's console with a project action's shortcut does nothing.
- A share on another machine: from a paired client call `skill_text` with `\\\\<other pc>\\x` and watch the other machine: no connection arrives. (Tested with this machine's own loopback share only.)
- Proxies and the brake key: through a real tunnel, failures from one visitor must not lock out another (the client is read from `CF-Connecting-IP`).



## MCP audit fixes (real agents using the new tools)
- Claude Code: ask an agent to start a long background command (`Bash` with `run_in_background`), then `background_wait` with its task
  id before ending the turn. Expect the thread to stay Working, its follow-up text to land in the same turn once the command finishes,
  and Stop to end it. Check the task id the tool accepts is the one Claude Code reports in `task_started` (the fake claude does not
  emit one).
- Claude Code: `send_to_user` with a draft and a code block mid-turn; expect the Markdown to show as an assistant message in the timeline
  and the final reply not to repeat it. Check Claude loads the tool without ToolSearch (`anthropic/alwaysLoad`).
- Any agent: `thread_launch` with `workspace_strategy: {type: "worktree", base_ref: "origin/main", start_from_origin: true}`, then
  `thread_wait` in 45 s calls until `timed_out` is false; `thread_interrupt` with `stop: true` on a thread with a delegate and a PR watch.
- A delegated task whose own delegate is still running: `task_status` must say `waiting_for_children`, and the parent must not be woken
  until the grandchild result reached the child.
- `create_threads` from a thread in a worktree: the new threads must work in that same worktree.
- ACP agents (OpenCode, Kiro, Grok): switch a thread to Plan mode and check the agent answers with a plan and edits nothing; switch back
  and check the Default text arrives with the next prompt.
- `auto_pull` on a real repository: turn it on with `project_update`, push from elsewhere, and check the checkout fast-forwards after the
  next status refresh and is left alone with uncommitted changes or local commits.
- `project_update` with `workspace_root`: threads keep their own worktrees; check the project picker and Files tab follow the new folder.
- Settings audit: hold Ctrl+Q for 1.2 s in Hold mode (the pill shows, the app quits); tap twice in Double press; release early cancels.
- Screen reader (NVDA/Narrator): set Screen reader announcements to Status and messages and run a turn with tool calls between messages;
  expect "Working", each finished message, then "Done"; the window title leads with the status when that row is on.
- Source control hosts with a real `gh`: Switch account with two logins, save a token for a host and check `gh` calls use it, Rescan.
- Text generators with a real OpenAI-compatible endpoint and an Anthropic key: Connect lists models, pick one as the text generation
  model, create a thread and check its title comes from it; remove the generator and check titles fall back to Haiku.
- Secrets (needs 1Password CLI and `OCHRE_FEATURE_FLAGS=secretProviders`): add a provider, mark a provider variable sensitive with source
  the provider and `op://vault/item/field`, start the agent and check it sees the value.
- Fallback model: with the default agent's usage window used up (real account) a new draft starts on the fallback model.
- Proactive panels and Response streaming (paragraph mode) with a real agent turn; the Open source licenses page opens fast.
- Default merge method and Remove agent credits with a real GitHub PR (squash with a Co-Authored-By trailer).


## Other source-control hosts (part 1)
- Real `glab` on gitlab.com: sign in with `glab auth login`, add a project whose remote is a gitlab.com repository, and walk the pull request page (it reads "merge requests"): list, open one, read its pipeline jobs as checks, reply to and resolve a discussion, add a label, request a reviewer, mark Draft/Ready, merge with squash, auto-merge (merge when pipeline succeeds), rebase, revert. Check job traces and retry on a failed job.
- Self-hosted GitLab on a name without "gitlab" in it: after `glab auth login --hostname git.example.com`, expect the host to be recognized by its sign-in; otherwise set "Source control host" for the project in Settings. Check nested groups (`group/sub/project`) and SSH remotes with a port.
- GitHub Enterprise Server: `gh auth login --hostname ghe.example.com`, a project whose remote is on it; expect the pull request page, git actions and the PR watch to work (no github.com special case remains). Also a `*.ghe.com` data-residency host.
- GitLab issue tracker against a real project: list, filters, a comment, close and reopen, create with labels and an assignee, a closing merge request in the Linked items.
- Creating a merge request from Git actions (Commit, push & MR) on a real GitLab project with push rules or a protected default branch; the title and description come from the writer model.
- Merge request approvals and "merge when pipeline succeeds" on a project that requires them; merge methods the project forbids (fast-forward-only projects refuse a merge commit).

## Other source-control hosts (part 2)
- Real Forgejo or Gitea: `gt auth login` (or `fj auth add-token`) for codeberg.org or a self-hosted server, a project on it; walk the pull request page: list, open one, checks (commit statuses, required ones marked from branch protection), comment, request changes with a summary, merge styles, auto-merge (merge when checks succeed) and its cancel, update branch by merge and rebase, close and reopen. Expect no reply, resolve, draft or log controls. Check a server under a URL subpath and an `http://` remote with a port (the scheme comes from the remote). With `fj` only, expect OAuth renewal (`fj whoami`) to keep an expired token working.
- Forgejo issues against a real repository: list with filters, detail with timeline events, create with labels (org labels too), close and reopen.
- Real Azure DevOps: `az login`, `az extension add --name azure-devops`, a project whose remote is `dev.azure.com/org/project/_git/repo` (also SSH `v3/...` and a `*.visualstudio.com` legacy host); list, open, policies as checks, merge/squash, auto-complete, draft/ready, abandon/reactivate, reviewers by account, create with a multi-line description. On Windows with the MSI or ZIP CLI, expect the interpreter behind `az.cmd` to run directly (a description with quotes or line breaks must survive). The diff is built by git from the two branches: check a repository whose remote is not the checkout's origin.
- Azure work items: list in a project with a custom process (state categories decide open/closed), filters, a Bug (Repro Steps) edit, create (the first existing type among Issue, Bug, Task, User Story, Product Backlog Item), comments, state changes, linked pull requests.
- Real Bitbucket Cloud: an access token, then an Atlassian email with an API token, in Settings > Source control > Source control hosts (and the `OCHRE_BITBUCKET_*` variables); list, open, build statuses, inline comments with replies and resolve, approve and request changes, reviewers, merge strategies, decline. Expect a declined request to stay declined. Under rate limiting, expect the retry hint.
- Real GitCafe (`CAFE_TOKEN` or a Settings token), Cursor Origin (`origin auth login`) and TanStack Source (`OCHRE_FEATURE_FLAGS=tanstack_source`, `SRC_TOKEN` or a Settings token): list, open, checks, comments, review, merge, close. The mock servers follow T3's JSON shapes; real servers may differ in fields T3 reads leniently. GitCafe's `cafe` CLI credential and Origin's sign-in expiry are not covered by tests.
- Publishing a new repository to GitLab: the namespace picker lists your user and groups; create in a nested group; the remote and first push (SSH, then HTTPS fallback).

- Workspace audit: drag the right panel's left edge, the explorer's and the Changes list's, restart, and check the widths return; drag
  the terminal drawer taller than the window allows and check it stops at three quarters.
- Browser tab menu: play a video with sound in a tab, choose Mute tab and check the sound stops, Unmute tab brings it back; Duplicate
  opens the same page in a new tab of the same profile (WebView2 `SetIsMuted` cannot be driven headlessly).
- Tree row menu: Download saves a copy through the native dialog; Add to chat inserts the file chip; breadcrumb chevrons list the folder
  and drill into a subfolder.
- Checkout pull request: with a GitHub project and `gh`, type `#<number>` in the branch picker, pick the row, try Local (clean tree)
  and Worktree and check the draft thread starts on the PR's branch.
- Terminal in the panel: add it from the + menu, check typing, split and the shortcuts work there and the bottom drawer stays hidden.
- Narrow window: shrink the window below 980 points with the panel open and check it overlays the chat from the right edge.
- Shift-click two tabs, drag one: both move; right-click one: "Close selected tabs".


## Chat audit fixes 2 (gaps/chat2)
- Dropping a real folder on the sidebar (needs a real drag from Explorer): "Drop folders to add projects" shows, the folder becomes a project; dropping a file shows "Only folders can be added as projects".
- Ctrl+click and Shift+click on sidebar rows with a real mouse: rows shade, right-click on one opens the bulk menu; Snooze > Custom... applies to every selected thread; Delete (n) asks first.
- Link pull request to thread with a real GitHub remote and `gh` signed in: `#123` and a pull request URL link it (the headless run only checked the dialog's validation).
- Restart agent session on a thread with a live real Claude Code session: the session ends, and the next message starts a fresh one with the conversation kept.
- Mark unread from the thread menu on a finished thread: the row shows "Done" again.
- Settings > Source control > Source control hosts with a real `glab` login (gitlab.com and a self-managed host) and `az login`: the GitLab and Azure DevOps rows read "Authenticated as ..."; sign out and Scan again: they read the "not signed in" hint. A host with an expired token shows "Could not verify". The `glab auth status` text was written from memory of glab 1.4x; check it against the real output.

## Misc audit fixes
- Add to PATH on a real machine: run `ochre-app.exe` from a folder that is not on the PATH (a zip, not the MSI install); Welcome and Settings > About show the row; press it, open a new terminal from Explorer or Start, and `ochre --version` works. Remove the folder from the user PATH afterwards (System Properties > Environment Variables).
- Toast timers: leave a timed toast (for example "PR link copied") on screen, switch to another window for 10 seconds, come back: the toast is still there and then goes after its remaining time.
- Copy error on a real failure (for example a push rejected by a real remote): the toast shows Copy error; the long hook output is clamped with Show details.
- Use Ochre in another app (MCP): run the Claude Code and Codex commands shown on a machine with those CLIs; `ochre` appears in `claude mcp list` / `codex mcp list`.
- Dropping a real .json theme file on the Add theme dialog's dashed zone (needs a real drag from Explorer).
- A real VS Code theme extension from Open VSX (several variants): its card shows the variant pickers, and Remove themes asks which to remove.
- A scheduled task bound to an existing thread: run it now with a real agent; the run continues that conversation.
- Settings from two clients (Phase 7.3 S11): change a setting in two windows attached to one owner; the second save of a stale page should be refused with "The settings changed elsewhere" and the page should reload. Needs the ws link (S30) and two windows.
- Usage page across time zones (S13): a client in a different zone from the host cuts its window in the client's zone while the host buckets logs in its own; check the day columns line up when a laptop in another zone attaches to a desktop host.
- Model picker with a real OpenCode (and another ACP agent): open the picker in the window; the agent's models should appear within a few seconds after the first open (the client asks the host to probe, then the catalog slice is read again). Expect the same list as before this change; a provider that is not installed stays empty and does not retry in a loop.
- Provider sign-in through the Client with a real account (Claude Code or Codex): Settings > Providers > Sign in, finish it in the browser, and sign out; the status line should change on the end of the flow.
- Workspace project search, the project favicon picker and "Save plan to workspace" now go through `workspace_content_search`, `workspace_search` and `workspace_create`; no headless script covers them. Try: Ctrl+Shift+F finds a word in a project; Settings > Project > favicon lists images and filters by typing; saving a plan writes the file and a toast names its path. Expect the same as before the change.

## Phase 7.3 S20 (voice, Snap Shot, notifications through Platform)
- Cloud dictation with a real OpenAI, xAI or OpenRouter key: save the key in Settings > Voice, dictate into the composer. Expect the same words as before and no key in the window process (the host makes the request).
- Transcript cleanup (Settings > Voice > Cleanup on) with a real text-generation provider: expect the cleaned text through the host's `clean_transcript`.
- Snap Shot with the real both-Shift shortcut: capture, the image attaches, "Accessibility data" and "Copy snapshot" still work (they now read the sidecar and the image through the host's attachments).
- Real toast and sound on Windows after the move to `Platform`: finish a thread in the background, expect the toast, click opens the thread.
- The window when its owner goes away (Phase 7.3 S31): open a window on a home owned by `ochre serve` (or the service), stop the owner, and watch the band bottom-left: "Failed to connect. Reconnecting... Reason: ..." while the lists stay readable; start the owner again and the band should vanish and the open thread catch up without a restart. Then start an owner with another `OCHRE_*_BIN` and see the window refuse to attach with the CLI's message. The headless harness cannot kill an owner mid-script (its clock is virtual); only the first-connect and attached cases are checked there.
- A window and the Windows service (S31): with the service installed, open the window: it should attach to the service's owner instead of saying the service owns the home; Sharing and Network pages work only for a window that is the owner or on loopback with the owner token.

## Phase 7.3 S35/S36 (Platform finished, link matrix)
- A real LAN or Tailscale client: pair a second machine (Settings > Sharing & access), attach a window to the host with `OCHRE_UI_LINK=ws`, and use it for an hour. Expect the same pages as the host's window; Sharing and Network stay owner-only; Open in editor lists the HOST's editors (the new `editors_available` method) and opens them on the host; opening an attachment, "Copy snapshot" and the commit-link check still read this machine's folders and so misbehave on a remote window (HANDOFF 7.3 gaps).
- Sleep and wake of the ws link: attach a window, put the laptop to sleep for more than a minute (and once for more than 5 s with the owner stopped and restarted meanwhile), wake it. Expect the band bottom-left to say "Failed to connect. Reconnecting..." and vanish once the socket is back with the open thread, drafts and terminals intact; a window in `auto` mode whose owner died should take the home over after about 3 s.
- Real large homes: open a window on your own home with thousands of threads (`OCHRE_UI_TRACE=1` prints stage times); compare first view on the local link and the ws link with the numbers in HANDOFF 7.3 S33 (about 4 s local, 0.7 s ws; synthetic home only).
- Microphone and speakers through `Platform`: Settings > Voice > Microphone test: record 3 s, play back, pause, seek by dragging the slider, play to the end. Expect the same as before the move (rodio now opens the output through `Platform::audio_output`).
- Toasts, sound and PATH through `Platform`: finish a thread while the window is in the background (system toast, sound, click opens the thread); Settings > About > Add to PATH from a zip or build copy (not the installed one) adds its folder to the user PATH.
- Two windows on two machines against one host: the Preview and HTML capture roles are claimed by one window only; open a browser tab in one and check the other does not fight for it (browser roles are not re-claimed after a reconnect, see HANDOFF 7.3 gaps).

## Phase 7.4 browser client, files and offline (W10-W12)
- Files from a real desktop: in Chrome, Edge, Firefox and Safari pick, paste (a screenshot, and files copied in Explorer or Finder) and drop files on the page, a 40 MB one too, on a slow connection. Expect tiles or rows in the composer, the drop overlay while files are held over the page, and the page staying responsive during the upload. The smoke run only used a file chooser answered by the test and a synthetic drop.
- A photo from a phone (HEIC, or one with no extension): expect it attached; HEIC is not an image agents accept, so it arrives as a file.
- Notifications and sounds: Settings > Thread notifications on "Notifications with sound", send a message, answer the browser's question with Allow, switch to another tab. Expect a sound, a system notification that opens the thread, and "(1) Ochre" in the tab's title. Headless Chromium shows none of these.
- Offline over HTTPS (Tailscale Serve): open a thread, stop Ochre, reload. Expect the lists and the thread within about 4 s with "Showing what was last loaded". Then on Safari, which deletes a site's storage after 7 days without a visit: expect a normal load, not an error.
- Revoke a browser from the desktop (Settings > Sharing & access) while its laptop sleeps, wake it. Expect "This browser was signed out" and, in the developer tools, an empty `ochre` database.
- After updating Ochre with a tab open: expect "Ochre was updated" with Reload when the protocol changed, and the new version after one reload.
- A message sent while a laptop switches from Wi-Fi to a phone's hotspot: expect it to appear once.
- Plan and theme downloads and "Save file" from a page: Chrome asks where, Firefox and Safari download.

## The phone layout on a real phone (W13-W15, branch `feat/phone-layout`)
Set up once: on the PC build the page (`dev/web-build.sh`), run `ochre serve --web-dir <that folder>`, turn on Tailscale Serve in Settings > Network (HTTPS), make a link in Settings > Authorized clients and open it on the phone. Try iOS Safari and Android Chrome.
- **Size and safe areas:** the title is below the notch, the tab bar above the home bar, in portrait and on its side; text is readable without zooming; the status bar has the page's colour, light and dark.
- **Reading a running reply:** open a thread, send "list the files here", scroll up while it streams. Expect: it stays where you scrolled, "Scroll to end" brings you back, no stutter.
- **The soft keyboard (never tried on a real one):** tap the message field. Expect: the field stands right above the keyboard, the last messages stay in view, nothing jumps twice, and all goes back when the keyboard hides. Then a question with several options and the keyboard up: the options scroll, the field stays. iOS also moves the page itself: if a gap or a double shift shows, note the phone and `visualViewport` height.
- **Typing:** autocorrect, a suggestion, an emoji, dictation of the keyboard and an East Asian keyboard put the right text in the message field and in the terminal's line.
- **Back:** thread > panel > file, then swipe back (iOS edge, Android gesture) step by step to the list; open a dialog and swipe back: only the dialog closes. Reload in a thread: the same thread opens. From the home screen icon too, where iOS has no Back button.
- **Swipes:** scroll the list fast up and down with a slightly slanted finger: nothing settles. Swipe a row left a little (buttons), tap it (closes), swipe it all the way (settles), Undo within 5 seconds. A long press opens the row's menu (also Android with a long touch-and-hold setting).
- **One thumb:** approve, deny, answer, send and stop, held in one hand.
- **Terminal:** a line with Enter, an empty Enter, arrows in the history, Ctrl then c, ^C on a running command, tab, paste; a finger scrolls the output; a long press copies.
- **Install:** "Add to Home Screen" (iOS) and "Install app" (Android): the Ochre icon, no browser bars, the start screen, Back inside the app; then with the PC asleep the app still opens on the kept lists.
- **A new build:** leave the page open, install a new build on the PC, open Settings: the page reloads once and works.
- **A touch laptop** with a window under 720 points: the compact layout with small targets while a mouse is in use and big ones after a touch. Drag the window across 720 points with a thread, a panel and Settings open: nothing is lost.

## Phase 7.4 browser client (W5-W9)
- Real GPU rendering: `dev/web-build.sh`, `ochre serve --web-dir <folder>`, open the pairing link in desktop Chrome or Edge over `localhost`. Expect the same UI as the smoke screenshots, drawn by WebGPU after the first CPU frames, no flicker at the hand-over, smooth scrolling in a long thread and a smooth sidebar resize. The headless run never leaves rune's CPU canvas (SwiftShader is rejected), so the GPU path and the hand-over are untested.
- WebGL2 fallback: in Chrome open `chrome://flags`, disable "Unsafe WebGPU", reload the page over `http://localhost`. Expect the app to draw (rune's `webgl` feature) and the same screens as with WebGPU. Then the same from another machine over plain HTTP after `ochre auth insecure on` (degraded: no clipboard, no notifications).
- iOS Safari and Android Chrome over HTTPS (`ochre serve --tailscale-serve`, then `ochre pair --tailscale`): the loader, the pairing redirect, the canvas, the soft keyboard in the composer, touch scrolling with momentum, rotation. Expect the desktop layout squeezed into the width until W13-W15 (known: the phone-size screenshot in the smoke run shows it); Add to Home Screen needs the W15 manifest.
- Wake from sleep: open the page, lock the phone or sleep the laptop for a few minutes (and once with the host restarted meanwhile), wake it. Expect the connection band within a few seconds and a clean resume (visibilitychange and pageshow probe the socket; a socket that died silently is replaced after 3 s).
- Browser clipboard and external links from the page: Copy on a message and "Copy link" paste correctly in another app; a link in a message opens in a new tab from a tap (needs a user gesture, HTTPS or localhost).

## T3 delta E2/E3
- Claude in Chrome (needs the real extension and a real Claude turn): with Claude in Chrome installed in Chrome and "Agent browser access" on, start a new Claude thread and ask it to list your tabs; expect it to reach Chrome without `/chrome`. Turn the access off, or add `--no-chrome` to the Claude launch arguments, or switch "Enabled by default" off in `/chrome`: expect no Chrome connection. Tests only cover the decision (`claude_chrome.rs`) against fake profile folders.
- Pi next-prompt suggestion with a real Pi and model: turn on Settings > Labs > Suggest next prompt, finish a turn, expect a greyed prediction in the empty composer within a few seconds, with no tool calls in the thread and no extra messages in the Pi session file. Check the extra request reused the cache on a provider that reports cache reads.
- ACP next-prompt suggestion: only agents that implement `session.promptSuggestions` (an unstable ACP capability) send one; try one when you have it.
- `ochre mcp url` against your real Ochre (not covered by tests, which use a throwaway home): with the app running it prints `http://127.0.0.1:<port>/mcp`; with it closed it fails with the "No running Ochre server" line. Point a cloud-less MCP client at it with the token from `ochre endpoint`.
- `thread_force_stop` on a real wedged agent (a Claude Code that ignores Stop): call it from an outside MCP client with the run id from `thread_read`; expect the process gone and the next message starting a fresh session. A thread in the middle of a long tool call is the case to try.
- Scheduled-task gate scripts with real shells: on Windows a quoted gate such as `if exist "C:\some dir\ready.flag" (exit 0) else (exit 1)` and `git diff --quiet origin/main`; on Linux/macOS a script using `$HOME` and a pipe. Expect exit 0 to start the run and the others to skip it with no error text; a gate that hangs for over a minute should skip the slot with "Gate script timed out after 60 seconds." and leave no stray process (`cmd.exe` children included). Needs the Add/Edit dialog field (UI not done) or `ochre` host `scheduled_task_upsert` with `gate_script`.
- "Steer or start" with a real long-running agent (Claude Code in one long turn): create a task bound to that thread with `send_mode: auto` (MCP `schedule_task` from an outside client, or the host method), wait for it to fire while the agent works; expect the prompt to appear as a steer in the running turn, not as a queued message, and the task to read Running until that turn ends. While an approval card is open expect it to queue instead.
- Restart recovery of a task cut off mid-dispatch cannot be forced from a script: kill Ochre while a gate script runs and while a worktree task is creating its thread, restart, and check the task shows "Run was interrupted by a server restart." with a next run on its old cadence (interval) or the same day's slot if it was still on time (fixed time).
- Quiet runs on a real agent: a scheduled "check if the build is red, say nothing if it is green" run on a continuing thread; expect the thread to settle with no notification when it says nothing and to stay put (with the usual alert) when it replies.
- Automatic CLI updates against the real release channels (needs a day of waiting and a real older install): set `auto_update_providers: true` in settings.json, install an older `claude` (native or npm), and leave Ochre idle. Expect no change until the newest release has been the latest for a day, then one install with the version moving, none while any agent works, and a second try a day after a failure.
- (T3 delta U1) Ctrl+Tab on a real keyboard and a real window: Ctrl+Tab then release flips to the previous thread, holding Ctrl for 200 ms shows "Recent threads", Tab / Shift+Tab move, Esc cancels, Alt-Tab away while it is open cancels it. Headless runs press the keys through rune's script events, so the OS taking Ctrl+Tab for itself (some Windows shells) is not covered.
- (T3 delta U1) Escape stops a running turn in a real window while a pop-up menu, the model picker or a dialog is open: it must close that first and not interrupt. The headless script checks the composer case and the palette.
## T3 delta V1/V2 (voice, read aloud)
- Real speakers: enable Settings > Voice > Read aloud > System voices, press the speaker beside Copy on a finished reply. Expect speech, the word lit in step (within a word or so), the paragraph tinted, the player above the composer; Pause, Resume, Stop, and 1.25x (restarts at the sentence). Leave the thread: reading stops.
- System voices: Settings lists the installed Windows voices; picking one changes the voice. Try a language pack voice with a reply in that language.
- Grok TTS, OpenRouter, ElevenLabs with a real key (never done here): Manage key, pick a model and voice, Play preview. Expect audio, and for ElevenLabs the lit word exactly on the spoken one; Grok and OpenRouter estimate. At 1.5x OpenRouter and ElevenLabs should sound faster without a higher pitch. A wrong key says it was rejected; a missing key points at Settings.
- Dictation spacing in a real draft: dictate after a word in Russian, Korean, Hindi, Arabic and French with a guillemet before the caret; no run-together words.
- A Bluetooth headset on its 8 kHz call profile: dictation records instead of failing.
- A recording longer than five minutes is transcribed whole (local and cloud).
- Settings > Voice > Advanced > Model memory: Unload now frees the model after a dictation; the row says no model is loaded.
## T3 delta U2
- U2 `:skill-name` against a real remote host: type `:` and a local skill name in a browser or phone window attached to another machine; expect its SKILL.md text (without front matter) in the draft. Also check a real Claude Code `api_retry` (a flaky network) shows "Retrying provider (n/5)" and then "Provider recovered".
## R0 and R1 (branch `fix/r0-r1`)
- (R0) Pull request from a deleted fork with a real host: check one out "here" from the pull request page on GitHub, GitLab and Forgejo. Expect a branch `pr-<n>-<branch>` and an unmoved local `main`.
- (R0) Git actions on a branch that was never pushed and has commits: the button offers Push or Create PR instead of a disabled "No local commits to push".
- (R1) Real Claude Code, self-started turn: ask it to run a 30 s command in the background and end its turn. Expect a second turn without a message when the command finishes. Repeat with a cron job ("every minute say hi"), and with a background agent that needs a permission in Supervised.
- (R1) Real Claude Code, stop with an unread steer: start a long `sleep` command, send a steer, press Stop before it is read. Expect the thread to go idle, no later reply to the steer, and the next message to work.
- (R1) Claude Code installed with npm (JavaScript and native versions), with pnpm and with WinGet, on a machine without the native install: start a thread, and check titles and the slash command list. Only launcher files copied from their formats were tested here.
- (R1) Delete a thread's transcript under `~/.claude/projects` (a copy of a test account), restart Ochre and send a message: it fails once with "Claude Code no longer has this conversation", and the next one continues with the history.
- (R1) A real safeguard fallback or organization model restriction: the thread's model changes and a "Model changed" notice appears.
- (R1) Edit an MCP server in Settings with a Claude thread open: the next message uses it, and `/goal` and the conversation are still there.
- (R1) "Resume after usage limits" on a real limit: after a refused resume the banner shows a time about 2 minutes ahead.

## T3 delta U4, engine half (thread groups, moving a thread)
- Moving a thread that has a real Claude conversation: `thread_move_workspace` to another project, then send. Claude keeps sessions per folder, so expect either a native resume or "Recovered context" with the earlier turns, never an empty conversation. (Only the fake agent was run.)
- An agent asked to "group my related threads" with Labs, Thread groups on: expect `thread_list` with `all_projects`, then `thread_group` with one UUID, a short name and a fitting icon for each group, and no thread moved out of a group it had.
- A project on a removable or network drive that is unplugged: expect the warning only when Windows says the path does not exist; a drive that is "not ready" must not pause sending.

## R5 and R8 (branch `fix/r5-r8`)
- (R5) Real GitLab: a review comment on an added, a removed and an unchanged line of a renamed file. Each lands on its line. Then a merge request whose optional job was cancelled: its checks are not red.
- (R5) Real GitHub: a review with two comments on the same line posts one comment with both texts.
- (R5) Real Forgejo 17: add and remove an organization label on a pull request; open an issue with more than 50 comments and load older ones; a branch protected with `ci/{build,lint}`.
- (R5) A `git clone --single-branch` checkout: commit on a new branch, then "Commit, push & create PR".
- (R5) Linear or Jira: `link_issue` with a lower-case key (`eng-7`), then the same issue from the issue page. Expect one link.
- (R8) Import a Claude session where you typed while Claude was working (use a copied `~/.claude` folder): those messages are in the thread.
- (R8) macOS or Linux: an agent with a stdio MCP server that opens a port. Servers does not list it, but still lists a dev server the agent starts.
- (R8) macOS with Apple's Git: regular expression search in the Files panel still works (the `-E` fallback).

## R6 and R7 (branch `fix/r6-r7`)
- (R6) Plan mode with real ACP agents (OpenCode, Copilot, Kimi, Gemini): start a thread in Plan mode with "/some/path crashes, fix it". Expect a plan and no edits, and for an agent with a plan mode of its own, that mode. Press Implement: the agent leaves it and edits.
- (R6) A model a real ACP agent refuses (one your plan does not include): the thread shows the model it goes on with.
- (R6) Kill a real ACP agent's process between two messages: the next message still knows the conversation. Delete its stored session: one message fails with "no longer has this conversation", the next goes on.
- (R6) A real form with a minimum of two choices: Submit stays off with one pick and there is no text field. The card was only compiled and unit tested, not looked at.
- (R6) Settings > Usage on real logs: a model LiteLLM lists only as `alias_of`, archived Codex sessions, and a projects folder behind a junction are counted once; Cache savings reads "(partial)" when a model has no cache price.
- (R6) Pi: an extension that notifies after the turn shows it in that turn; "Pi default" offers the active model's thinking levels; a skill typed with a full-width dollar sign is loaded (only the pattern was run, in Node.js).
- (R7) Close Ochre while a new task's first run is starting, then open it: the next run posts in the same thread.
- (R7) A daily task or workflow over a real clock change (last Sunday of March or October in Europe) runs at the same wall time.
- (R7) A workflow with an "issue opened" trigger on a repository with more than 50 open issues: commenting on an old issue starts nothing.

## N1, R2 and R3 (branch `fix/r2-r3`)
- (N1) Opus 5.6 and Sonnet 5.6 with a real account: pick each, send a message, and check Claude Code accepts the id and the effort levels, and the context meter counts against 1M.
- (N1) A real Claude Code thread that writes a long file: the row names the file while it is still being written, and ends as one row.
- (N1) Bitbucket with a real token: a pull request with a failed pipeline. `ci_logs` shows the failed step's last lines; `ci_rerun` starts it again. Without the pipeline scopes the reply names the scope that is missing.
- (N1) `ochre usage limits` on a machine with allowed agents: accounts, remaining percent and reset times match the Usage page.
- (R2) Commit selected files with a real formatter hook (husky with lint-staged): the checkout is clean afterwards and other staged files are still staged.
- (R3) Delete a thread with its worktree while an editor or a dev server runs in the folder: it is refused, and the folder, `git status` in it and `git worktree list` are as before. After closing the program it works.
- (R3) Cleanup of a merged pull request from a fork that was squash-merged, on a real host, with "on merge" on.

## T3 delta U3 and U4, the UI (branch `t3delta/u3-u4-ui`)
Needs a real mouse, real agents or real accounts; everything else was looked at headless with fakes.
- Force stop: a real agent that hangs (a tool that ignores Ctrl+C). Press Stop, wait 10 seconds: "Force stop" appears, ends the process, and the next message starts a new session.
- Thread groups with a real mouse: drag a thread onto a heading, out of a group, and a pinned heading between pinned rows. The gap opens where it will land and Escape cancels. Autoscroll while dragging in a long list.
- Drop a thread on a project folder in the boring sidebar: the move dialog opens for that project.
- Drop files from Explorer on a thread row that is not open: the thread opens with the files attached.
- MCP import with your real configs (Claude Code, Codex, Cursor and others): the servers are listed, no secret is shown, the files keep their time stamps, and an added server works after you fill in its values.
- "Only when a thread needs you": a finished turn stays silent and a question notifies.
- Usage limits, folded and counted from used, with real accounts.

## Chat, Git and composer batch (R9, N2)
- Copy a real API key (one you can revoke) from a provider's page and paste it in the composer with Ctrl+V: expect a chip, nothing in the text field, and "Secure key". Then Ctrl+Shift+V: the key goes in as text. Only scripted pastes were run.
- Secure a key and ask a real Claude and a real Codex to use it in a command (for example `curl` with the file's content as a header): expect the command to read the file and the key not to appear in the reply. In Supervised and with Codex's sandbox, check the agent may read `<home>/secrets/files`.
- The day after, `<home>/secrets/files` no longer holds that file.
- An agent that asks for a secret (its card open): paste one key in the composer. Expect it in the card's hidden field, not saved until you press Save securely.
- Steer a real Claude and Codex turn in the middle of its work: the steer stays below what was already there, and after the turn the later work folds under "Continued for".
- Notifications on, "Only when a thread needs you" on, window in the background: a finished turn makes no sound or notice; an approval, a question and a failure do.
- On GitHub, approve a pull request of a repository you can only read: "Review submitted", and the note under the form while Approve is chosen.
- In the pull request list, hold Shift: Close and Merge show on every row; let go outside the window and come back: a click on a row must not merge.

## R4 and Codex: turns, steers and delegated tasks (2026-12-22)
- Codex steers: with a real Codex 0.166 or later, steer a running turn and look in the frames (`OCHRE_CODEX_BIN` wrapper, or a trace) for a `userMessage` item whose `clientId` is the steer's `clientUserMessageId`. Steer right as the turn ends: the message should be answered once, in the same turn or in one of its own. If Codex names the prompt but not steers, every steer would be answered twice; report that at once.
- Codex goal counters: set a `/goal`, let it work, and look at the thread's `goal` in the event log (`tokens_used`, `time_used_seconds` should grow), or at the banner once it shows them.
- Claude steers and Stop: from one thread have an agent `thread_send` into a busy thread, then press Stop there at once. The sender should get "Your steer to thread ... may not have been delivered".
- A secret card: while an agent waits on `request_secret`, steer it. The card should close and the agent should act on the message, not on the closed card first.
- `delegate_task` with `role` and a task like `/code-review`: a real Claude should run the command.
- A delegated task that fails with a follow-up queued: the parent should hear of the failure, and of the follow-up after "Resume" in the task's thread.
- `pull_request_merge` by an agent on a pull request it watches: no wake about the merge.

## Model list download (branch `feat/model-manifest`)
- Leave Ochre open until T3 publishes a new Claude model. Within about an hour, or on opening the model picker, it is listed without a restart, in a browser client too, and `<home>/model-manifest.json` has the new `updatedAt`. A thread that is open keeps its model.
- With a real Claude Code older than a listed model needs: the model is missing from the picker, the notice names the version, and after "Update now" the model appears.
- A real Codex older than 0.177.3: the picker says GPT-6.3 Astra needs an update, and older GPT models are under "Show more".

## Token use (about ten minutes on Haiku 5.5, a few cents or a sliver of the 5-hour window)
Needs a real Claude Code. Keep the gaps under five minutes, or the cache expires and every number below is wrong.
1. Make a throwaway repository with two text files of about 60 KB each (`big1.txt`, `big2.txt`) and add it as a project. In PowerShell define the reader; it prints one line per request of the newest conversation:
   ```powershell
   function tok { $f = gci "$HOME\.claude\projects" -r -filter *.jsonl | sort LastWriteTime | select -last 1
     gc $f.FullName | % { $_ | ConvertFrom-Json } | ? { $_.message.usage } | group { $_.message.id } | % { $m = $_.Group[-1].message; $u = $m.usage
       "{0}  read {1}  written {2}  fresh {3}  out {4}" -f $m.model, $u.cache_read_input_tokens, $u.cache_creation_input_tokens, $u.input_tokens, $u.output_tokens } }
   ```
2. **Baseline.** New thread, Haiku 5.5, Supervised: "Read big1.txt and big2.txt completely, then reply OK." Then "Reply OK." twice. `tok`: on the last two lines *read* is nearly the whole context (30,000 or more) and *written* a few hundred. Call that whole context C.
3. **Restart.** Quit Ochre, start it, open the thread, "Reply OK." Expect *read* near C and *written* under about 2,000. *Written* near C means a resumed conversation loses its cache: look in the .jsonl for a "disconnected" note (the MCP servers) and tell what the first differing thing is.
4. **Live changes.** Idle, pick Auto-accept edits, "Reply OK.": *read* near C, and Task Manager still shows the same `claude.exe` process id. Then pick effort Low, "Reply OK.": the same process. *Written* may be up to C here (the API can key the conversation on effort); note which it is, nothing in Ochre changes it. In a terminal `/effort` is not needed: the output of this turn should just be small.
5. **During a turn.** "Count to 300 in words, one per line." While it runs, pick effort High: the text goes on, no "The session stopped." Then pick Full access: a message says "Stop the current turn to change the runtime mode." and the control still shows the old mode.
6. **Full access** while idle, then "Reply OK.": a new process id, *read* near C again.
7. **Stop.** "Delegate a task that counts to 500 in words with delegate_task, and wait for it." Once the child runs, press Stop on the parent (once from a phone, if one is paired). Both stop, and after a minute the parent has no new turn.
8. **Effort as shown.** Two new threads with "Write a function that parses ISO dates, with tests.", one with the effort untouched, one with Medium picked by hand. `tok` after each: the *out* totals are of the same size (within what two runs of one prompt differ by).
9. **Hooks.** Add a `Stop` hook to `~/.claude/settings.json` that appends a line to a file, start a thread with "hi", count the lines: one, for the turn, none for its title. Remove the hook. For the review's finding 7, compare the console's request count before and after such a thread: turn plus title is two; a third request is Claude Code naming the session itself.
10. **Muse**, if signed in: four short messages. The context meter grows by the message and answer only from the second one on (it used to grow by about 1,300 tokens more each time).
Also worth a look: change to Plan and back while a background command runs (`run_in_background` "sleep 300"): the command must survive. The refusal of Full access in a running session, and the note Claude Code prints after a model change, were only ever seen from the fake.

## Codex gaps (branch `feat/codex-gaps`)
- A real Codex in Supervised: "spawn one subagent that runs `echo hi > x.txt`". Expect the approval on the thread itself, naming the subagent, and the file only after Allow.
- "Spawn a subagent that sleeps two minutes, do not wait for it, and end your turn." Expect the subagent's row to stay running, and a turn with "Subagent ... finished" when it is done, once. If Codex now also starts a turn by itself, the thread is told twice: then drop `subagent_news`.
- The same, then Stop on the idle thread: the subagent ends, and nothing wakes the thread.
- Restart Ochre after a subagent finished and ask Codex to send that subagent more work: its thread gets a second turn.
- A real Codex model that asks without waiting (a question card appears while it goes on): answer it while it works, and after the turn ended. Each time Codex gets the answer once, as a message.
- A real OAuth MCP server in Codex's `config.toml` that is not signed in (`codex mcp logout <name>`): the row appears, Sign in opens the page, and after approving the row says "Signed in" and the agent has the tools.
- Codex import on a copy of a real `~/.codex` (point the Codex provider's `CODEX_HOME` at the copy): Settings or Welcome > Find my projects. Expect the folders with both agents' icons, renamed sessions under their names, a rewound session once, no subagents and no archived sessions; then send a message in an imported thread and Codex remembers the conversation.
- "Start the dev server in the background and end your turn" with a real Codex: the row keeps running, output streams in the opened row, the banner over the composer has Stop, and Stop ends the server. Then a short background command: the thread wakes once when it ends. If a finished command stays "Running in the background.", look at what `thread/backgroundTerminals/list` answers.
- Labs > Background compaction with a real Codex 0.163 or later and a long thread: no warning about unstable features, and the turn does not stop for a compaction.
- Usage on Codex logs from before `thread_settings_applied` with a thread run in Ochre on the Fast tier: its cost counts as fast.
- (UI) Codex's goal banner on a real `/goal`, and the MCP sign-in row's button: neither was clicked in a window, only rendered.

## Leftovers (branch `feat/leftovers`)
- Labs > Broadcast mode on, then share the screen for real: walk through chat, diff, a terminal with `git log`, Settings > Providers and Sharing & access. No address, key or amount shows. Web pages and pictures are not covered. Open popout windows and a Windows notification say only "Ochre".
- Delete a thread of a project with several repositories while its agent has just answered, with an editor open in one checkout: the folder stays with a message. Close the editor and use the cleanup: it goes.
- A real MCP server that signs in with OAuth and does not let agents register (Google's): add it with Manual, a client id and secret, and sign in from Claude Code and from Codex.
- Turn off a server that is in your own Claude or Codex config: a new thread in Ochre does not list it, `claude mcp list` in a terminal still does, and the config file keeps its time stamp.
- A page with sound in the preview browser: switch to another thread and it is silent; back, and it sounds again. A page with unsaved input: closing its tab shows WebView2's "Leave site?".
- Publish a new repository to a real GitLab group; with no Bitbucket token, Bitbucket's pull requests name what is missing.
- Approve a pull request from the header with a real GitHub account, and open the Artifacts tab of one with a CI report.
- From a second PC attached over the network, attach a file of 20 to 50 MB.

## T3 delta 3, batch V4
- Rich editor typing: ask an agent to `preview_type` into the second paragraph of a real editor (Notion-like, ProseMirror, Lexical) in the Preview tab while the caret is in the first; the text lands at the end of the second.
- `html_preview` in a real thread: a page with `console.log("%c hi", "color:red")`, `console.count("a")` and `throw "boom"` reports ` hi`, `a: 1` and `Uncaught boom`.
- Dictation with custom words "GitHub" and "GitHub Actions": say "GitHub Actions" with a real microphone; the two-word term is used.

## Files, git and pull requests (branch `t3delta3/v3`)
- Open a file in the panel, ask a real agent to change that file, and type in it at the same moment. Expect the question over the editor and both texts kept: Save writes yours, "Load the file and drop my changes" shows the agent's. The same from the web client on a phone, once with its connection cut while you type.
- Azure DevOps, a branch whose policy limits merge types: only the allowed ones are offered. Merge one with Rebase, and arm auto-complete with Rebase: the pull request on the site shows "Rebase" (or "Semi-linear" when only that is allowed) and keeps "delete source branch" if it was set.
- Watch a pull request that Codex reviews: no turn for "Review running", one when it finishes or finds something.
- Generate a guide for a pull request that was merged with a merge commit: it lists the changed files.
- Add an ACP registry agent that needs `uv` on a PC without it: it is in the list, and adding it says that uv is missing.

## Claude's process (branch `t3delta3/v1`)
- **VPN or Wi-Fi change.** With a real Claude Code (then Codex): send "hi" and wait for the answer. Connect a VPN, send "hi" again: it answers within the usual few seconds, not after minutes, and the log says "the network changed; starting claude again" once. Disconnect the VPN and repeat; then switch from Wi-Fi to a phone's hotspot and repeat. No Windows firewall question appears at any time. Plug a network cable in while Wi-Fi stays on: no restart.
- The same while `sleep 600` runs in Claude's background: the process stays and the command survives. That one message may take minutes.
- **A steer during a command.** Ask a real Claude "Run `sleep 120` in the foreground, then say done." and steer "Say hello first." while it runs: it says hello within seconds, the command's row ends with "manually backgrounded by user", and no extra subagent shows. Ask who moved the command: it says Ochre. A second turn starts when the command is over.
- The same with a foreground subagent, and with "write a file slowly with a command and read it in the same step": the second stays in the foreground until it is done.
- Another thread's `thread_send` into a running command: it moves only after the command ran for three seconds.
- **Messages between Claude sessions**: have a session in another permission mode message a thread's session. The thread shows "Message from another session" with who sent it, and another line when it expires.
- **Delegated tasks**: `/context` in a delegated Claude task lists no Artifact tools; the parent still has them.

## Chat, composer and search (V5)
- Steer a real Claude or Codex turn and press Stop before it reads the message: the message says "Steer · Cancelled". Send to a thread whose agent cannot start: "Not sent".
- A real reasoning model: while it thinks, the newest heading of the thought shows above the live row and changes as it goes on.
- A real Codex reply that ends in a `:::question_for_user` block: no `:::` lines, the question reads as normal text.
- With a Russian or Greek keyboard layout in a real window: J and K move on the Workflows page, and B, T, D, F, A, S open surfaces from the empty panel.
- A real GitHub, GitLab or Forgejo pull request with `:rocket:` in its text shows the emoji; ticking a checkbox in such a description still ticks the right box.

## Turns, waits and updates (branch `t3delta3/v2`)
- **Scheduled runs beside a conversation.** With a real Claude Code (then Codex): tell a thread "remember 7319", bind a task to it that starts a new session for each run, and run it twice. Ask "what was the number?": it knows, and knows nothing of the runs' work. Again with Ochre closed in between, with the question queued while a run works, and after switching to the other provider. `/clear`, one more run, then ask: it no longer knows.
- A thread from before this change whose last turn is such a run: the next message shows "Recovered context" and the agent knows the earlier conversation.
- Revert and fork that thread at a turn before and after a run: the agent's memory matches what the timeline still shows.
- **Waiting on a queued message**: let one agent `thread_send` with `mode=queue` to a busy thread and `thread_wait` on the run; press "Send now" on the message. The wait returns the running turn's answer.
- **Auto-settle**: merge a thread's pull request while a real agent's background command runs: the thread stays, and settles within five minutes of the command's report, or half an hour after the last activity.
- **Provider updates**: turn automatic updates on with an old Claude Code, close Ochre each evening: it is updated on the second day. With Codex turned off, Settings > Providers offers no update for it.
- Machine load in the thread details during a build: it follows Task Manager's average, without dropping to near zero between compiler starts.

## Asking before the window closes
In a real window that owns its engine (no background service, no `ochre serve`), with an agent at work unless it says otherwise:
- The X, Alt+F4, and Close in the taskbar's menu and on its preview: each asks "Close Ochre?" and names the thread. Enter and Escape keep the window open, "Close anyway" closes it and the agent's processes are gone from Task Manager.
- Minimize the window and close it from the taskbar: it comes back to the front with the question. Again with a browser page popped out: the main window comes forward, not the popout. Closing the popout itself never asks.
- Press X again, and Alt+F4, while the question shows: nothing closes.
- With a browser page shown in the panel and the keyboard in it: the question is not hidden behind the page, and Enter goes to the question.
- Ctrl+Q in each mode of the quit shortcut: the question at once, one time. Keep Ctrl+Q held: nothing closes. With nothing running, the hold or second press works as before.
- Terminals: an idle PowerShell and an idle Git Bash do not ask; `ping -t 127.0.0.1` or a dev server in one does.
- Let the agent finish while the question shows: within about a second it says that the work has finished.
- With the background service installed and running: closing never asks, and the agent goes on.
- **Shut down, restart and sign out of Windows** while an agent works, also with the question on screen: Windows never lists Ochre as an app that prevents it, and never waits for it.
- Install a newer MSI over a running Ochre with an agent at work: when the installer closes Ochre, no question holds it up.

## Release packages with the browser client (W17)
- Push a `v*` tag on a fork or test copy: the release workflow should build on a clean runner and attach a zip, an MSI and SHA256SUMS. Never run yet.
- Install the MSI, open `ochre pair`'s link and use the page; then install a higher version over it (expect only the new `web` files, nothing of the old), then uninstall (expect no `Programs\\Ochre` folder left).
- Keep a page open in a phone while the PC updates to a higher version: expect "Ochre was updated" with Reload, and the new page after it.

## The new icon and logos
- **On Windows**: install or unzip a new build and look at the taskbar, Alt+Tab, Explorer, the Start menu, Installed apps and a notification's header: the O on an ochre tile everywhere, readable at the smallest size on a light and a dark taskbar. Explorer can keep showing a cached old icon until it rebuilds its cache.
- **An installed phone page** may keep its old home-screen icon: remove it and add it again.
- **On the repository page**: the README header in the light and the dark theme.

## Run for real on 2026-12-24 (Claude Code 2.1.357 with Haiku 5.5, gh 2.104.0, a private GitHub repository)
Seen working, from the command line and in headless pictures of the pull request page:
- Turns, memory across an engine restart (84 tokens written to the cache, the rest read), supervised approval and refusal, a question answered with an attached file, `/clear`, `/compact`, `/goal`, a model and an effort change.
- Stop (the running command ended with it), a steer into a running command, background commands that report back, queued messages, `submit_output`, `delegate_task`, fork, rollback in a worktree, a scheduled task run by hand.
- Commit with a generated message, one-step commit, push and pull request, labels, draft to ready, a watch that woke the agent on a failed check, job logs, a review with a line comment, replying to and resolving a thread, the refusal of a stale head, squash merge, settling after the merge, a stacked pull request, a review guide.

Still open from those sections: a pull request from a fork, another person's reviews and approvals, GitHub's own stacks, auto-merge where the repository allows it, merge queues, rate limits, and everything that needs a mouse or a real window.
- A thread's linked pull request keeps the state "open" after a merge when nothing watches it (`ochre pr list`); the page itself reads it fresh.
- `ochre pr create` on a branch without commits of its own says only "head: invalid".

## Pull requests from a fork (branch `fix/git-gaps`)
- GitHub, a clone of a fork with the original as the remote `upstream`: commit, push and open a pull request. Expect the branch on the fork and the request in the original, from `<you>:<branch>`, and the thread's pull request badge. After `gh repo set-default <fork>` a new one opens inside the fork.
- GitLab, the same with a forked project. Expect the merge request in the original project.
- Push in a repository whose remote branch was deleted after a merge: it is published again.

## The window's own title bar (branch `feat/window-frame`)
Checked on a real window by asking Windows, without input: what each point of the top band, the edges and the corners is (hit tests), that a maximized window fills the work area exactly, both icons, and that the close command ends the window. These need a hand on the mouse:
- Drag the window by the empty part of the top bar over the chat, the sidebar, Settings, Usage, Pull requests, Issues, Workflows, Welcome and the empty "Open a surface" panel. Double-click there: it maximizes, and again restores. Drag a maximized window down: it comes off the top at its old size.
- The buttons in those bars (sidebar, back and forward, thread actions, the panel buttons, a page's own close) and the right panel's tabs still take their clicks, and a tab still drags to another place.
- Hover minimize, maximize and close: a wash in the theme's colour, red under close with a white cross. Press one, slide off and let go: nothing happens.
- Windows 11: rest the pointer on maximize. Expect the snap layouts. Also Win+Z, Win+arrows, and dragging to an edge or a corner of the screen.
- Resize from all four edges and corners, the top edge included. The smallest window is 420 by 400: no bar's button may sit under the window's.
- Right-click the top bar and press Alt+Space: the window menu, and each of its items.
- Close with work running, by the button, Alt+F4, the window menu and the taskbar's preview: the same question each time.
- Click another window: the three symbols fade, and come back with the window. With a contrast theme on they do not fade.
- Themes: light, dark, a coloured one, and a change of theme while the window is open.
- Displays at 125 %, 150 % and 200 %, and a window dragged between two of them: sharp symbols, a bar of the same height. An auto-hidden taskbar still comes up over a maximized window.
- Icon: the taskbar, Alt+Tab, the taskbar's preview and Task Manager. Installed from the MSI and pinned: the window lights up the pinned button instead of adding a second one, and a notification shows Ochre's icon.
- Narrator on the three buttons: "Minimize", "Maximize" or "Restore", "Close", also in German.
- A browser tab in a window of its own (More menu): one bar with the page's title and a close button, drag and resize work, the page starts under the bar, and closing brings the page back to the tab.
- With a dialog open the window cannot be dragged by its bar (as in T3); Alt+Space, Move still can.

## Pictures, video and links in replies (branch `fix/media`)
- In a real window with sound: a reply with a video and an audio file. Play, pause, seek, mute, the full-screen view; scroll the playing clip out of sight: it pauses. MP4 (H.264), WebM, MP3, M4A and WAV; a format Windows has no codec for reads "Video unavailable" and a press opens it in the system's player.
- Right-click a picture in a reply: Copy image and paste it elsewhere, Save image, Copy full path. The same on a web picture and on a tool's screenshot.
- A reply with a picture from the web, online: it loads; offline: "Image unavailable".
- The browser client, paired from another device: pictures of the project show, one outside every project reads "Image unavailable", a video is a card whose press saves it.
- A real Claude Code thread that reads a screenshot and one that uses a browser tool: thumbnails under the group while it runs and after.
- A long thread with fifty screenshots: scroll through it twice and watch the memory in Task Manager.
## Text boxes, pictures in messages, sidebar (branch `fix/side`)
- Paste a screenshot from Win+Shift+S between two words, then a second one: each lands at the caret. Ctrl+Z takes one back, and cut and paste moves it. Send: Claude Code and Codex describe the pictures in the order of the text.
- Click a thread and type at once, also after Ctrl+K, back and forward, and a Windows notification: the words land in the message box. With the caret in a terminal, a click on another thread follows T3's rule.
- A thread whose Codex or Claude Code subagents still run after its own turn: "Waiting" with a running time in both sidebar modes, then "Done" once they are over.
- On a phone: a tall and a wide picture in a sent message, the full-screen view (tap to zoom, the arrows to page), and every field in Settings.
## The benchmark against T3 Code (branch `feat/bench`)
Tested without a window: the made-up data, the process sampler, the local API with the real `claude`, the change detector on drawn frames, the runner and report on stand-in programs. Needs a quiet PC, both apps installed and closed, and a plain terminal:
- `bench.py smoke --windows`: each app starts once in its own folder. Expect no line about the registry's PATH, no new folder of either app in the profile, no process left, and every process in a sensible group.
- The `map.json` of each app names settings, search, panel, diff, files, file, composer and a dozen threads, and the rectangles lie on those controls. Look at 100 % and 150 % display scale.
- T3 Code opens the made-up database: 40 threads, the long one readable to its start.
- Clicks and letters sent as window messages arrive in both apps. Escape leaves the settings in both.
- One round with and one without `--real-input`: the times agree within the noise floor.
- Window capture: no yellow frame, more than 60 pictures a second on a faster display, and the "done" times agree with a screen recording.
- Ten agents: ten threads in view in both apps, and the report has no line about unequal work.
- A 4-hour run that is stopped with Ctrl+C in the middle goes on with the same command.
## The chat (branch `fix/chat`)
Checked with scripted agents and headless pictures. These need a real agent or a hand on the mouse:
- Claude Code: ask for a long command in the background and end the turn. Expect one line above the composer with its description, the time and Stop. Stop ends the command (look in Task Manager), the line goes, and the next message continues the same conversation.
- The same with `background_wait`, a monitor, a subagent moved to the background, and two delegated tasks at once. Ask one to do something that needs approval: its row says "Open approval" and opens it.
- A delegated task that finishes, one that fails and one that asks something: each shows one row in the parent with the task's name, how it ended and the time, never a message bubble. A press opens the child, the arrow shows the full text. The same in a thread from before this change.
- `background_wait` with `needs_user_action` (a sign-in in the browser): "Waiting on you", until it is done.
- Codex: a command it leaves running shows its output under Details.
- Scroll up in a thread, a subagent's thread and a side chat while text streams in, with a wheel, a trackpad (slowly, less than a line at a time), the scrollbar and by touch: the text stays where it is until "Scroll to end" or the end is reached by hand.
- The wheel over an opened long output scrolls the output, and at its end the chat.
- A large imported thread opened while another one streams, from the window and from a phone.
## Settings and Usage as popups (branch `fix/popups`)
- Open Settings and Usage over a thread with a web page in the browser panel, an HTML page and an MCP app: each hides behind the popup and is back, where it was, once it closes.
- Open Settings while an answer streams: the text goes on behind the backdrop, and the scroll position is the same after closing.
- Close, maximize and minimize the window with its own buttons while Settings is open.
## The brand theme and the themed icon (branch `feat/brand-theme`)
The icon was only drawn to pictures and sent to a window that is never shown:
- Pick each theme, and switch between light and dark, with the window open: the taskbar button and Alt+Tab change at once, on a light and on a dark taskbar. With Ochre the icon is the shipped one again.
- The same started from a shortcut pinned to the taskbar, and started with nothing pinned. Windows may show the pinned shortcut's icon instead of the window's: note which it does.
- 100, 125, 150 and 200 % display scale, and moving the window between displays of different scales: the icon stays sharp.
- "Match the app icon to the theme" off: the shipped icon is back at once, and after a restart.
- An installed Ochre (Start menu shortcut) with another theme: its taskbar button and its Start menu entry change within about two seconds, also when it is pinned, and are right from the start after a restart. On Linux the dock icon of the AppImage, at the latest after signing in again.
- Start with a theme other than Ochre: no delay before the first frame, and at most a short moment with the shipped icon.
- The browser client: the tab's icon and, on a phone, the color of the browser's bar follow the theme.

## Open in (branch `feat/open-in`)
The choice of handler, verb and argument is tested with made-up registries; no real window was opened. On a real desktop:
- Stock Windows: "Open in Explorer" on a project folder shows one Explorer window; on a file it opens the folder with the file selected. The same for "Reveal in File Explorer" of a screenshot and of `settings.json`.
- With a replacement file manager set as the default for folders (for example rustyfiles 1.0.9 or later): a folder opens in it at once, with no Explorer window flashing up first. A file is selected in it (`/select,"path"`). With one Ochre does not know, the file's folder opens.
- A folder and a file with a space, a comma, an apostrophe and Japanese letters, one on a network share, and the root of a drive.
- Close Ochre while a file manager it opened is still up: the file manager stays.
- A project folder that was deleted: a message, and no window of another folder.
- The menu and buttons name the replacement file manager and show its icon; after switching back to Explorer, both are Explorer's again.
- Settings > Appearance > Open in: add a program with Browse, once with no arguments and once with `{path}:{line}`. A folder and a file with spaces open in it, a console program gets a window of its own, and it stays open after Ochre quits. Move or delete its file: it is dimmed as not found, and works again once the file is back.
- From a paired device without permission to change settings: the group is dimmed and says why.

## Pop-up menus (branch `feat/themed-menus`)
- With a web page in the browser panel, open a menu that lies over it (the panel's More button, a tab's right click): the page steps aside while the menu is open and is back, where it was, after it closes. A menu that does not touch the page leaves it alone.
- Open a menu, then switch to another app: it closes.
- Open menus with a finger in the browser client on a phone: they stay inside the screen, rows are easy to hit, and a tap outside closes them without pressing what is under it.
- Listen to a menu with Narrator: it says menu, each item's name, and whether it is checked.

## Linux

### The window (checked on Xvfb with openbox and in a nested weston, always on the CPU renderer)
- Real desktops: GNOME, KDE Plasma, Sway and Hyprland. Expect Ochre's own bar and no second one from the desktop; drag, double
  click, resize from every edge and corner, and Super+arrow tiling (a tiled side has no resize edge and no outline).
- KDE and Cinnamon: move the window buttons to the left in the desktop's settings. Expect Ochre's to follow, at once on GNOME
  and at the next change of the file elsewhere.
- Right click on the bar: expect the desktop's window menu where it has one.
- `OCHRE_SYSTEM_FRAME=1`: expect the desktop's frame instead of Ochre's.
- A real graphics card (Mesa and NVIDIA): expect no "stays on the CPU renderer" line, and close to no CPU while idle.
- Two screens with different scales, and 125 % and 150 %: expect sharp text after moving the window between them.
- GNOME's Large Text on Wayland: expect the whole window to grow at once. On X11 it comes with the font DPI.
- The themed icon: on Wayland the taskbar shows the `.desktop` file's icon, so a changed theme may not show there.
- The browser's popped out window: keeping it on top is up to the desktop on Wayland.

### Input
- IBus and Fcitx5: type Chinese or Japanese in the composer and in a terminal. Expect the candidates beside the caret.
- A touchpad: two-finger scrolling should be smooth and keep going after the fingers lift.
- Hold Escape during a run: expect one press. Press it twice: expect the run to stop.

### Files
- KDE's and GNOME's own portals: attach files and a folder, save a picture, choose a project folder.
- Without a portal: expect `zenity` or `kdialog` to ask, and a notice naming what to install when neither is there.
- Drag files from Nautilus and Dolphin on Wayland, and paste a copied file and a screenshot.

### Processes, terminals and limits (checked in WSL, Ubuntu 22.04)
- Keeping the computer awake on a desktop with logind: start a long turn, `systemd-inhibit --list` names Ochre, the computer does not sleep, and the entry is gone when the turn ends.
- Ending Ochre with `kill -9` while a real Claude Code or Codex turn runs with an MCP server: nothing of theirs is left after about three seconds, and an editor opened from Ochre stays.
- Terminals with zsh, and with fish 4.1 or later: the prompt comes at once, and closing the terminal ends what ran in front while a `nohup` job stays.
- Ochre in a container or a systemd service with `MemoryMax=` and `CPUQuota=`: the machine card shows the limits, not the whole machine.
- Servers list: `npm run dev &` started by an agent shows under its thread after the agent's shell has gone, and Stop ends it.
- A real cloudflared tunnel stops with Ochre, also after `kill -9`.

### Sound, SnapShots and recordings
- Sound: a real microphone and speakers (USB, Bluetooth, built in) on a PipeWire and a PulseAudio desktop. The microphone list has one readable name per device, no "Monitor of" entries; pulling the microphone out during dictation either moves to the next one or ends with an error; a notification sound still plays after the speakers changed. Only tested with virtual devices.
- Sound without a sound server: a machine with only ALSA and a real card. Never tested.
- Dictation with "Hold" on X11: hold the shortcut, speak, let go. On Wayland only the toggle is offered.
- SnapShots on X11 with a compositor (KDE or Xfce): both Shift keys, right window, flash outline, the app's text for a GTK, a Qt and an Electron app.
- SnapShots on Wayland (GNOME 48 or later, KDE Plasma 6): Settings asks the desktop for its shortcut, shows the keys the desktop chose, and a press takes a picture. Only tested against a stand-in for the portal. On a desktop without both portals the page says that it does not let apps capture windows.
- Read aloud: voices are listed when espeak-ng is installed, and stop works; without it Settings names the package.
- Recording a browser tab on a machine without ffmpeg and GStreamer: the first recording downloads Cisco's OpenH264 and works; without a network it says why it cannot record.

### The system
- The service on a real login: `ochre service install`, log out and in, reboot. Expect `ochre service status` without a
  problem and `ochre endpoint` answering. With `loginctl enable-linger` it should run before the first login.
- The service on a system without systemd (Devuan, Void, Artix): expect an autostart entry, and one owner after a login.
- An AppImage as the service, mounted and with `APPIMAGE_EXTRACT_AND_RUN=1`: a restart should leave no process and no mount.
- Second start on GNOME and KDE under Wayland from the dock and the menu: the open window should come to the front, not
  only ask for attention. The same for a click on a notification and an `ochre://` link in a browser.
- The AppImage's window opened once: expect Ochre with its icon in the menus and on the dock, and links that open it.
  After moving the file and opening it again the entry should start the new place.
- Log out and shut down with a turn running, on GNOME, KDE and Xfce: expect no "is not responding" and a clean next start.
- Notifications on GNOME, KDE, dunst and mako: a second one of a thread replaces the first, opening the thread closes it.
  Ubuntu's dock and KDE's task bar should count the unread ones.
- "Open in" with real editors: a flatpak, a snap, JetBrains Toolbox, Zed as `zeditor`; "Show in file manager" with
  Nautilus, Dolphin, Thunar and Nemo selects the file; each installed terminal opens in the folder.
- A laptop: battery and mains, and that the screen going off is noticed on GNOME, KDE and Sway.

### The AppImage
- **The AppImage on real desktops** (checked only in unpacked distributions on a virtual X screen with a software renderer): start it
  by double click on Ubuntu, Fedora, Arch and openSUSE with GNOME and KDE, on an NVIDIA, an AMD and an Intel card. Expect the window
  within a few seconds, the ochre icon in the dock and Alt+Tab once a desktop entry exists (Gear Lever or AppImageLauncher makes one).
- **Updating**: after two releases, run AppImageUpdate or Gear Lever on the older file. Expect it to find the newer one and fetch only
  the parts that differ.
- **The release workflow**: push a `v*` tag on a fork. Expect both systems to build and one release with the zip, the MSI, the AppImage,
  its `.zsync` file and one SHA256SUMS. Never run yet.
- **A processor without AVX2**: local voice input should say the processor has no AVX2, and Ochre should keep running.

### Agents and their programs
- Started from the desktop's menu (not a terminal) with Claude Code or Codex installed by nvm, fnm, mise, volta, bun or
  Homebrew: Settings, Providers finds each of them, and its version is right. The first start may show them a moment later.
- A profile that takes longer than 20 s, on a real slow machine: the usual tool folders are used meanwhile, and the
  provider list corrects itself when the shell answers (it is asked again every 30 s).
- "Update now" for a real Homebrew, Volta and native install. For an npm global that belongs to root, Ochre names the
  `sudo npm install -g ...` command and runs nothing.
- An ACP registry agent that ships as `.zip` for Linux: it installs and starts.
- A `git push` over SSH with a key in the desktop's agent, Ochre started from the menu: no password question.
- `tailscale serve` as a user who is not the operator: the Network page names the `sudo tailscale set --operator` command.
- Sign-in terminals of the real CLIs (`claude auth login`, `codex login`): the browser opens and the sign-in completes.

### The browser (checked on Xvfb with Chrome for Testing 159, the headless shell and the whole Chrome)
- With the distribution's own Chromium, Chrome, Edge, Brave and Vivaldi: a page loads, scrolls and types. A snap is passed over
  (it cannot use a profile in a hidden folder); with only a snap installed expect the Download button.
- Ubuntu 23.10 or later, where AppArmor limits user namespaces: the downloaded browser says in the tab that it may not use its
  sandbox, and a Chrome from a `.deb` works.
- A real graphics card: a video and an animated page stay smooth, and a still page costs no CPU.
- 125 %, 150 % and 200 %, and moving the window to a screen with another scale: text in the page is sharp at once.
- Sound of a page, and muting its tab.
- IBus and Fcitx5 in a page's text field: the text being composed shows in the field; the candidates open where it was clicked.
- GNOME, KDE and Sway on Wayland: scrolling with a touchpad, the separate preview window, copy and paste with other programs.
- Dragging a file from the file manager onto a page does nothing (not built); its file button works.

### The test screens, the browser client and CI
- The headless screens and the browser client's smoke run used Mesa's software Vulkan and a headless Chromium. On a computer with
  a graphics card (Intel, AMD, NVIDIA) open the chat, Settings and a diff: expect the same look as in the pictures, and no
  high processor use while nothing moves.
- `run-all.sh --record`, then `--check`, on a Linux desktop with editors and agents installed: expect every tree `SAME` and none of
  this computer's programs in "Open in".
- The browser client from a phone or a second computer against a Linux host over HTTPS: pair, open a thread, send a message.
- The `linux` workflow (`.github/workflows/linux.yml`) has not run on GitHub yet. Start it by hand once. If the disk fills up or the
  time limit is reached, split clippy and the tests into two jobs.

## Goals and forks (branch `fix/side-chat-goal`; needs a real Claude Code and Codex)
- Claude Code: set a goal that stays unmet (`/goal the file done.txt exists`), open a side chat while it is active and ask something.
  Expect one answer, no "Goal cleared" row, no goal banner and no further work in the side chat, while the parent's goal goes on. The
  same with an ordinary fork, with `/goal ...` as the side chat's first message (that goal is then the side chat's), and after
  restarting Ochre between opening the side chat and its first message.
- Restart Ochre after the side chat's first answer and send another message: the resumed session must not bring the goal back. The
  recordings show the goal cleared only within one process.
- Press Stop within the first second of a side chat's first message, then send another: expect a normal answer.
- Codex: the same with a paused or active goal; `thread/goal/clear` after `thread/fork` must be accepted.

## Other machines (branch `feat/machines`; needs two computers)
- The whole way once: on computer B turn on Tailscale HTTPS and create a pairing link; on A, Settings > Connections > Add environment,
  paste it. Expect B's threads in A's sidebar with a computer icon, and a reply to a message sent there.
- Work in a thread of B for an hour, switching to A and back: drafts, scroll place, open terminals and the right panel are as you left them.
- Let an agent on B ask for approval while A is in front: a notification that names B, B's row says it waits, and the taskbar counts it; clicking the notification opens that thread.
- Dictate and take a SnapShot with B in front: text and picture land in B's draft, and B's Settings > Voice shows A's microphones only.
- Pull B's network cable while a message is being sent: it arrives once, or is back in the message box after 15 seconds.
- Start A with B off: A opens as fast as before; B's last threads are dimmed in the sidebar and their actions do nothing.
- Settle, snooze, rename and delete a thread of B from its row with A in front: the page does not change, and B's own window shows it.
- Import the same session on A and B: both rows are there, and each opens and settles its own.
- Clocks of A and B that differ by minutes: the order of the list follows each computer's own times. Look whether that disturbs.
- Select threads of A and B with Ctrl and settle them together; then drag a thread of B: it moves only among B's.
- End A's session on B: A shows "not paired any more", B's threads are gone from A, and "Pair again" brings them back.
- A Windows window with a Linux host, and the reverse: name, system and kind are right in the list. Try a laptop, a desktop and a
  virtual machine. "Machine name" in Settings changes what the other computer shows; empty brings the computer's own name back.
- Pair over Tailscale HTTPS, over a tunnel, and over plain HTTP in the home network: the last must ask first. A link with a wrong or
  used code says so.
- Put one of the two to sleep and wake it: the window connects again without a new code.
- Remove a machine while it is on: its session is gone from that computer's list. Remove one while it is off: it goes from this
  list, and the session can be ended there.
- Windows: restart, then change the Windows password in Settings: the machine stays signed in. After a password reset by an
  administrator Windows cannot read the token any more: expect a request to pair again, not an error at every start.
- Linux: the token file is `-rw-------`, its folder `drwx------`.
- On a window of another machine: click a link to `http://localhost:3000`, a file path in the terminal, an attachment, "Open in" and an
  MCP sign-in. Nothing opens here except a web address you clicked.
- New thread, Ctrl+Shift+H, the other computer, with a 20 MB picture attached over a slow link: "Moving to ..." shows, typing goes on, and the picture is there
  afterwards. The same with the network cut half way: the draft stays here with its picture and a notice says why.

- Load balancing on, a project on A and B, and a long build on A: a new thread opens on B, also while you type at once. Start a build on B and send: it runs on the freer one. Attach a
  file first: it stays where it is. Leave the draft open for minutes: it does not move, and A is not asked for readings. Press Escape right after Send: "Sending…" goes and the draft stays. With the draft on A, pick a base
  branch that was never pushed, put a build on A and choose "Auto balance" again: the draft moves to B and a notice says that B does not have the branch.
- A private repository on A only: new thread, the machine's name, "Add to another machine", over SSH and over HTTPS. B clones with its own
  login and the draft opens there; without a login on B the dialog shows git's reason. Then choose the project beside the search: threads of A and B are listed.

## A machine over SSH (branch `feat/ssh-machines`; needs a second computer with an SSH server)
- Windows window to a Linux laptop, Ochre there as an AppImage in `~/Applications`, not running: Add environment > SSH, pick the host.
  Expect the key question for a new host, then the password if there is no key, then its threads. No console window may flash.
- The same with Ochre's window open on the laptop: it stays open and shows the same threads; `pgrep -a ochre` lists no second server.
- Close the window here. Two to three minutes later `pgrep -a ochre` on the laptop lists no `serve --while-used`. Again with an agent at
  work there: it stays until the agent is done.
- Sleep and wake either computer, and pull the network for a minute: it connects again without a question when a key signs in. With a
  password it says "Sign-in needed" and asks only after Retry now.
- A passphrase from an agent, a hardware key, a second factor, a `ProxyJump`, and an existing `ControlMaster` connection.
- Reinstall or change the host key: refused, with the line of `known_hosts`.
- A Windows computer with OpenSSH Server and `cmd` as its shell: found and paired. An Ochre it started, with an agent at
  work, goes on after the window here is closed (`tasklist` there), and ends some minutes after the agent is done.
- A Linux host: start Ochre over SSH, then log in and out at its GNOME screen: it goes on. With `KillUserProcesses=yes` and
  `loginctl enable-linger`, `systemctl --user list-units --type=scope` shows it, and it outlives the connection.
- A hardware key: the touch notice comes, goes away after the touch, and Cancel gives up. A PIN before it is asked for.
- Pull the network while `ssh` waits for a jump host: a minute later no `ssh` is left here.
- A Linux window, a macOS host, fish as login shell. A Windows 10 with its old OpenSSH 8.1: does it ask in the window?

## A browser looks like its desktop (branch `feat/browser-looks`)

- Pair a real phone or browser with read rights, one with operate rights and one with full access. Expect the desktop's theme,
  fonts, sizes, language and time format in the very first frame, with no flash of the default look.
- Change the theme and the text size on the desktop: each browser follows without a reload.
- With operate rights change the text size in the browser: only that browser changes, it survives a reload, and the reset arrow
  and "Use the computer's settings" bring the desktop's value back.
- Widen the right panel in a browser: the desktop's panel keeps its width.
- Pick a font on the desktop that the phone does not have: the text stays readable in a fallback font.

## Subscription use for agents, thread links (branch `feat/eight-small`)
- Ask a real agent to use up what is left of another subscription "where possible": it should read the figures with `usage_read` or `orchestrator_capabilities` and delegate to that provider.
- Ask a real agent to name another thread: the reply shows a chip that opens it.
