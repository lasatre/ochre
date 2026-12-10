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
- File Manager: with a replacement file manager (Files, Directory Opus) expect reveal to use it (PowerShell path); with stock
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
