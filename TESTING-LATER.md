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
