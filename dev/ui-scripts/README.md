# Headless UI scripts

rune runs the app with no window on a virtual clock (debug builds). Use a throwaway data dir.

```sh
cargo build -p ochre
$env:OCHRE_HOME = "$env:TEMP\ochre-ui-check"
./target/debug/ochre ui --snap out.png --settle --size 1280x800          # render
./target/debug/ochre ui --tree tree.json --settle                         # element tree
./target/debug/ochre ui --script dev/ui-scripts/model-picker.json --snap out.png --at mark:end
```

Scripts tap elements by `key`, send keys (`{"type": "key", "cmd": true, "name": "k"}`) and mark
times for `--at mark:<name>`. The app draws its own menus: tap an item as `menu-item-<id>` and a
submenu as `menu-sub-<its place in the menu>`. Only the text fields' Cut / Copy / Paste menu is the
system's (`{"type": "menu-pick", "id": "..."}`).
`app-menus.json` opens a menu in the chat (`chat`, `submenu`, `open-in`), at the window's bottom edge
(`bottom`) and in Settings (`settings`); the run has it in the light and the dark theme.
`find.json` taps `THREAD_KEY`: replace it with `thread-<id>` of a thread with replies.
`shelves.json` expands the Snoozed and Settled shelves and settles the open thread (seed
shelves first with `ochre thread shelve`).
`sidebar-drag.json` drags `THREAD_KEY` up 83 points (seed two pinned threads above it); the
`mid` mark shows the Pinned / Active drop markers.
`branch-toolbar.json` opens a draft (seed a git project first), shows the workspace menu, the
picker as a worktree base with Start from remote on (`base`), then types a new ref name (`end`).
Git calls run in real time while the script's clock runs faster, so snap a picked branch on a
later run.
`diff-sources.json` opens the diff panel on `THREAD_KEY` (a thread in a git project on a
branch with commits and uncommitted edits): Changes (`changes`), the Commits submenu
(`commits`), Uncommitted with whitespace edits shown (`uncommitted`) and split view (`split`).
Leave a second or more between opening a menu and tapping its rows: a menu takes presses only
once it has opened.
`terminals.json` opens the terminal drawer on `THREAD_KEY` (`one`), adds a terminal and splits
it (`split`: the list with Single and Side by side groups), then asks to close Terminal 1
(`confirm`). Delete `<home>/terminal-state.json` first for a clean start; histories in
`<home>/logs/terminals` replay above new shells.
`terminal-menu.json` types in a terminal on `THREAD_KEY`, drags across the first lines
(`selected`; the coordinates fit `--size 1400x800`), right-clicks (`menu`) and picks Add to chat (`added`).
`actions.json` needs a `t3.json` with scripts in `THREAD_KEY`'s project: it opens the actions
menu (`menu`), imports the first script (`imported`), runs it (`ran`) and opens its editor
with a captured shortcut (`editor`). Imports persist in the home, so reseed between runs.
`files.json` opens the Files tab on `THREAD_KEY`, opens `main.rs` from the tree (`file`), then
`todo.md` and the Diff (`tabs`). `quick-open.json` types `ma` in Ctrl+P (`search`) and opens it
(`opened`). `mentions.json` types `@ma` in the composer (`menu`) and picks it (`inserted`). They
need a project with `main.rs` and `todo.md`, as the 2.2 seeding has.
`browser.json` opens a Browser tab on `THREAD_KEY` (`recent`), types `localhost:3000/app` and presses Enter (`after`).
The headless stand-in for the web view answers a load as `OCHRE_FAKE_WEBVIEW=ok|refused|download` says; in a real
window (debug builds) `OCHRE_DEBUG_OPEN_BROWSER=<url>` opens that address in a tab once a thread shows.
`html-rows.json` and `mcp-app.json` run in `run-all.sh` against a sixth home (`seed/`: a thread whose replayed tool calls are an `html_render` and an MCP app, `fix_app.py` unwraps the app output the engine would otherwise demote); with the headless stand-in for the web view the rows show "Unable to load ..." and the full screen dialog opens, so these trees cover the row, its open button and the dialog's frame, not a live page (a real window is needed for that, see HANDOFF "MCP Apps").
Agent browser tools (a real window, no input injection): start the UI on a throwaway home, then
`ochre thread send <thread> "mcp-script:<file.json>"` with `OCHRE_CLAUDE_BIN` set to `ochre-fake-claude`; the fake
runs the file's list of `{"name", "arguments"}` tool calls (and `{"sleep_ms"}`) on the thread's MCP server and writes
every answer to `<file>.out.json`. An argument written `aria-ref=@text` becomes the ref of the line of the last
`preview_snapshot` tree that contains `text`.
`approval.json`, `revert.json`, `fork.json` and `side-chat.json` run in `run-all.sh` against a seventh home (a thread whose first write was allowed and that has a second turn, and a supervised thread the script asks for a write): an approval card and its Allow, "Edit from here" with Revert and keep changes (`edit-from-here`), a fork (`FORK_KEY` is found in a first run) and a side chat that is opened, answered and deleted. A pending request would not survive the owner's restart, so the approval script creates its own.
`queue.json`, `shelves.json`, `sidebar-drag.json`, `plan-ready.json`, `prompt-suggestion.json`, `question-attachments.json` and `attachments.json` run in `run-all.sh` against an eighth home (a target thread, two pinned, one snoozed, one settled, and a plan thread that is ready; `queue` runs with `follow_up: queue`, `prompt-suggestion` with `prompt_suggestions: true`; the attach scripts pick `FILES_DIR/notes.txt` and `image.png`, and the lightbox is tapped by position because the stored image name is new on every run).
`thread-switch.json` (open, switch, back, history), `stream-turn.json` (`stream:300:1` streams 300 deltas a millisecond apart, `bulk:60` shows 60 tool calls in one turn), `new-thread.json` (a draft becomes a thread in the sidebar), `project-add.json` (palette, Local folder, a typed path) and `project-remove.json` (Settings, Projects, Remove) run against the eighth home, each mark from a fresh copy.
`task-rows.json`, `subagent-rows.json` and `family-approval.json` run against a ninth home (a thread that delegated a task, one that ran a provider subagent, a supervised thread the script asks to delegate a write): the parent rows, the opened child with its parent link, the details relations and the child approval shown in the parent (`TASK_ITEM` and `SUB_ITEM` are found in a first run). `thread-menu.json` (the header menu, the Tools dialog and a skill switch) and `diff-turns.json` (the sidebar line, the panel and the Latest turn source) run against the seventh home.
`work-log.json` (unfolds a finished turn's work: `rows`, an opened `thought`, a long `output` in its box) and `background-work.json` (two delegated tasks, a command and a monitor that outlive the turn: the `line` above the composer, its `details`, and nothing after Stop, `stopped`) run in `run-all.sh` on a home of their own; `seed/work_rows.py` finds the ids of the rows. `replay-tools` files take `{task, name, input}` (work that goes on), `{end_task}`, `{mcp, arguments}` (a real call of Ochre's MCP server) and `{sleep_ms}` for such threads.
`scroll-up.json` scrolls up while a reply streams (`STREAMING_FILE` is `seed/streaming.json`): `up`, and `held` seconds later must show the reader's place and "Scroll to end". How far the reply is differs per run, so it is one to look at, not to compare. `big-thread.json` opens a thread of a `synth_home` home (below; for example `synth_home <dir> 2 6 4000`), its `end` and `earlier`; `OCHRE_UI_LINK=ws` with `ochre serve` running shows it arrive from another process.
`open-in.json` (the details card's button, its `menu`, the `file` header), `open-in-buttons.json` (a button for each program) and `open-in-settings.json` (Settings > Appearance > Open in: `search`, `list`, moved and switched off as `changed`, `add` with an error, `edit`, `remove`) run in `run-all.sh` on copies of the main home that `seed/open_in.py` gives programs every Windows has and one that is gone.
`clear-compact.json` picks `/clear`, sends a message, then sends `/compact` (open a thread first).
`schedules.json` and `workflows.json` run in `run-all.sh` against a second home (`seed/`: Workflows on, `greet.ts`, a run that asks a question, three scheduled tasks with fixed ids); the harness takes one tree per mark (`name@mark`).
`page-popup.json` opens Settings and Usage over `THREAD_KEY` (`settings`, `usage`), closing them with Escape and a press on the
backdrop, goes to Issues and Back (`issues`), then has Usage over the Pull requests page (`over-page`).
`settings-scroll.json` needs a short window (`--size 1280x500`) so the Providers page overflows.
`run-all.sh` empties `OCHRE_RUN_DIR` of what it seeds before it starts, so a folder can be used again; it stops with a list of PIDs when a process of an earlier run still holds something there.
`add-project.json` adds the first project of an empty home through the folder picker (`typed`, `tabbed`: Tab completes the folder, `end`). `palette-views.json` goes from the project filter to Add project and back to a new thread.
`forge-forgejo.json` and `forge-azure.json` open a pull request of codeberg.org and of dev.azure.com, answered by the fake `gt` and `az` from `seed/forgejo-gt.json` and `seed/azure-az.json`; Git's HTTP goes to a closed local port, so the real hosts are never asked.
`theme-search.json` searches the registry `seed/open_vsx.py` serves on 127.0.0.1.
`thread-groups.json` (list, fold, edit, add, pin), `group-drag.json`, `folder-drop.json` (a row onto a project folder of the boring sidebar), `move-thread.json`, `missing-folder.json` and `force-stop.json` (the fake's prompt `deaf` ignores Stop) run against an eleventh home: a group across two projects, loose and pinned threads, and a project whose folder is gone.
`close-work.json` asks the window to close (`{"close_request": true}`, what X, Alt+F4 and the taskbar send) while nothing runs (`idle`) and while a turn does (`asks`, `again` after a second request and Ctrl+Q, `kept`, `shortcut`, `escaped`); `close-ended.json` waits with the question open until the turn is over (`ended`). Both run against the eighth home, and not over the WebSocket, where closing stops nothing.
`start-screen.json` (several projects, one with a long name and one whose folder is gone: `start`, all of them in the palette, a draft), `start-import.json` (no project; T3 Code's threads come in) and `start-sessions.json` (one project; the sessions found, and the draft after they came in) run on homes without a thread, with a profile made by `seed/newcomer.py`: a T3 Code database and Claude Code sessions, all made up, never this machine's.
`recent-searches.json` and `mcp-import.json` run against the eighth home; `mcp-import` with a profile made of `seed/agent-claude.json` and `seed/agent-kiro.json`, never this machine's. `schedule-examples.json` needs a home without tasks.
`network-access.json` listens on 127.0.0.2 and 127.0.0.3 only: debug builds drop every address in `OCHRE_REACH_ADDRESSES` that is not a loopback one, and the script is skipped with a release build, which does not know the variable. Its `link` mark is left out of the run: the QR code of a new secret is different every time (look at it with `--snap`).
Clocks: `OCHRE_UI_SNOOZE_NOW` pins the snooze menu, and `OCHRE_UI_SAME_DAY=1` reads messages of the last 12 hours as today's, so a run may cross midnight.

Opening: `OCHRE_OPEN_DRY_RUN=1` prints what "Open in" would open and opens nothing, and `OCHRE_FOLDER_HANDLER` stands in for the registry's file manager (`explorer`, or a command line as registered on `Folder`).
`OCHRE_SNAP=1` with `run-all.sh` also draws every tree to `<run dir>/out/<tag>.png`.
Synthetic Win32 input (SetCursorPos, mouse_event) once made a scrolling page look broken;
prefer this over driving a real window: it needs no focus, no cursor and is repeatable.

## Seeding threads without a model

Point Claude Code at the scripted fake before the first command that touches the home, and keep
it set for every later command: the CLI starts a background `ochre serve` on first use, and that
owner keeps the binaries it started with. The CLI refuses an owner whose `OCHRE_CLAUDE_BIN`
differs from its own, so a forgotten variable fails instead of spending model usage.

```sh
export OCHRE_HOME="$(cygpath -w "$TEMP/ochre-ui-check")"
export OCHRE_CLAUDE_BIN="$(cygpath -w "$PWD/target/debug/ochre-fake-claude.exe")"
ochre thread launch --project <id> --worktree --wait "fix the login timeout"
```

The fake echoes prompts, titles every thread "Fake Generated Title" and names a worktree branch
`ochre/fake-<first three words>`. Stop the background owner (pid in `endpoint.json`) before a
headless `ochre ui` run on the same home.
`provider-switch.json` (OCHRE_CLAUDE_BIN and OCHRE_OPENCODE_BIN set to the fakes; `THREAD_KEY` as above, with one exchange in it) picks the OpenCode "Big" model (`pending`: the "Context handoff pending" row), sends (`sent`: the "Context handoff" divider), then switches back to Claude and sends again (`final`).
`question-attachments.json` sends `ask2` (ochre-fake-claude asks two questions) and attaches two files to the open question through the composer paperclip (`files`).
`prompt-suggestion.json` needs `prompt_suggestions: true` in `<home>/settings.json` and ochre-fake-claude: after a send the empty composer shows the predicted next message with a Tab key cap (`hint`), and Tab puts it in the draft (`taken`).
`background-activity.json` shows Providers with an "Update available" row (`providers`; needs the Claude provider environment `OCHRE_CLAUDE_INSTALL=native`, `OCHRE_CLAUDE_LATEST_URL=<a URL that answers 99.0.0>` and `OCHRE_FAKE_CLAUDE_VERSION_FILE=<a file>` with ochre-fake-claude), then Maintenance (`maint`) and the Advanced Background Activity dialog (`dialog`).
`repositories-draft.json` opens a draft in a project whose folder holds repositories (a plain folder with two Git folders inside), picks New worktree and opens the repositories menu (`menu`). `repositories-details.json` opens `THREAD_KEY` (a worktree thread of such a project) and expands its first repository section (`open`). `repositories-settings.json` opens Settings > Projects for `PROJECT_KEY`: Repositories and, with a `worktreeLayout` in its t3.json, Worktree layout (`page`).
`branch-repositories.json` (project `shop`, below) shows the branch controls of a folder with several repositories: the button (`strip`), the picker with its repository row (`branches`), the repositories (`repositories`), another one picked (`other`) and a branch made in it (`switched`). `nested-repository.json` does the same in a plain folder whose only repository is three folders down (project `desk`), which names no repository (`card`, `strip`, `branches`, `switched`). `run-all.sh` runs both.
`sharing-access.json` opens Settings > Sharing & access (`page`; seed links and a session first with `ochre pair` and a `curl` to `/api/auth/pair`, and a project so the Welcome page is skipped), the Create pairing link dialog (`dialog`) and the link with its QR (`link`).
`theme-search.json` searches Open VSX from Settings > Appearance > Add theme (`results`) and installs the first hit (`installed`); point `OCHRE_OPEN_VSX_URL` at a local mock registry (never the real one). `maximized-panel.json` opens the Diff tab on `THREAD_KEY` (`panel`) and maximizes it with Ctrl+Alt+E (`maximized`). `diagnostics-host.json` shows Settings > Maintenance > Diagnostics with the Host & collection section (`host`).
`muse.json` (OCHRE_MUSE_BIN set to `ochre-fake-muse`, Muse Code turned on in `<home>/settings.json` as `{"providers":{"muse":{"enabled":true}}}`; `THREAD_KEY` a Muse thread, started with `--provider muse`) sends `cmd:cargo test --workspace` so the thread waits on a Bash approval (`approval`), shows the picker's Muse tab (`picker`) and Settings > Providers (`providers`).
`steer.json` (`THREAD_KEY` as above, ochre-fake-claude) sends a message while a call of the turn runs: it stands in the chat in the frame after Enter (`frame`, `soon`) and has not moved once the host has it (`taken`). Hold the home's database locked while it runs to see a slow host. It is not in `run-all.sh`, as the rows show the time.
`replay-tools:<file>` (ochre-fake-claude) shows a JSON list of `{name, input, output, is_error}` calls on the thread as tool calls, to check how the timeline words and groups them (for example `mcp__ochre__pull_request_create`); expand the "Worked for" row to see the group's summary. `output` may be a list of content blocks (a picture) or be left out (the call goes on), `{"say": "..."}` is a reply and `{"sleep_ms": n}` waits.
`reply-media.json` (`reply`: pictures in a reply, one that is gone, the source of the look; `full`: the full-screen view), `viewed-images.json` (`strip`: the pictures a group of calls read, `full`: one of them full screen, `open`: the group opened) and `file-links.json` (links out of the workspace: a `picture` full screen, `text` and a `folder` in the panel) run against a twelfth home made by `seed/media.py`, which also writes lists for clips (`clips`), pictures that cannot be shown (`failed`) and a group that goes on (`live`).
`network-access.json` walks Settings > Sharing & access: the Network access confirmation (`confirm`), on with the address list (`on`, `list`), the Tailscale dialog and row
(`tailscale-dialog`, `tailscale`), the Cloudflare tunnel dialog (`tunnel-dialog`, `tunnel-named`) and row (`tunnel`), and a pairing link with the route picker (`link`). `run-all.sh` runs it with
`OCHRE_TAILSCALE_BIN` and `OCHRE_CLOUDFLARED_BIN` set to copies of `ochre-fake-tailscale` / `ochre-fake-cloudflared`, `OCHRE_REACH_TRUST_ROUTES=1` and
`OCHRE_REACH_ADDRESSES=127.0.0.2,127.0.0.3` (debug builds), so nothing real is started and no firewall prompt appears.
`settings-parity.json` walks the settings pages the T3 parity audit changed (`general`, `threads`,
`diffs`, `source-control`, `providers`, `archive`, `about`, `licenses`, `license-open`); snap a tall
window (`--size 1280x2600`) so a long page shows whole. Seed an archived thread for `archive`.

## Equivalence run (Phase 7.3)

`run-all.sh --record` runs every script that needs no extra seeding (about 23) against a throwaway
home with one project and one thread, and writes normalized element trees to the git-ignored
`dev/ui-scripts/baseline/`; `run-all.sh --check` runs again and diffs. Run `--record` on the commit
before a change and `--check` after it: any difference in structure, keys or text is a regression
(fractional layout values, clock times, ids and amounts are masked). Scripts that name ids of other
seeding are skipped, as are `diagnostics-host` and `sharing-access` (pids, timings, secrets).
`dev/boundary/ratchet.txt` and `cargo test -p ochre-ui --test boundary_ratchet` count, per file,
the facade calls and `ochre_engine::` paths that still tie `ochre-ui` to the engine; they may only
fall (`OCHRE_RATCHET_UPDATE=1` rewrites the file).
`run-all.sh` runs `repositories-*` and `actions` (one tree per mark, each from a fresh copy of the seeded home) against a fourth home: project `shop` (a plain folder with Git folders `api` and `web`, a `t3.json` with a `test` script and a never-approved `worktreeLayout`) and a worktree thread of it. `branch-toolbar` runs per mark on the main home.
`run-all.sh` waits for what the host answers in the background before it takes a tree (`seed/await_keys.py`; the key list is there; `attachments`, `clear-compact`, `new-thread` and `prompt-suggestion` also run with `OCHRE_UI_SETTLE_MARKS=1`, which keys the latest turn's empty changed-files row as `diff-settled` so the script can wait for the row and its diff) and runs in `D:/ochre-run` when D: has `ochre-target`. `parity.sh` runs the whole set on both links (`OCHRE_PARITY=ws` is the second one: the window attaches to an `ochre serve` on the same home); the baselines are shared, so a tree that differs between the links is a bug on one of them.
`parity.sh` runs every script on both links; `failover.sh` kills the owner under a window (auto takes the home over, ws reconnects when the owner returns, ws without an owner shows the band) on a scratch home of its own.

## On Linux

The scripts run in Git Bash on Windows and in bash on Linux; `dev/platform.sh` holds what differs (paths, program names,
stopping an owner by its PID after a look at `/proc/<pid>/exe`). Baselines belong to one platform: fonts, shortcut
labels and program names differ, so record on Linux before you check there. On Linux:
- The run folder is `$TMPDIR/ochre-run` (`/tmp` without `TMPDIR`), or `OCHRE_RUN_DIR`. A script that finds a process of an earlier run in it lists the process and stops.
- The programs get a PATH of links to plain tools (`<run dir>/tools`), so this machine's editors and agents never show, and no screen or message bus.
- Without a graphics card Mesa draws every frame in software, a second or more each. Runs that want only trees therefore load a
  Vulkan layer that drops the draws (`dev/no-draw.c`; needs `cc` and `libvulkan-dev`). `OCHRE_SNAP=1` draws, so take pictures of a few scripts at a time.
- On a busy machine build with
  `--config profile.dev.opt-level=1 --target-dir target/fast` and set `OCHRE_TARGET=target/fast/debug`: still a debug build, with a faster window.
- `run-parts.sh --record | --check` is a full `run-all.sh` in seven parts at once. Do not cut the list elsewhere: the scripts on the main home build on each other.
- On a slow or busy disk put the run folder in memory: `OCHRE_RUN_DIR=/dev/shm/o`. Keep its path as short as these: it shows in some
  screens, where a longer one wraps and moves what a script taps by position. Check with the run folder you recorded with.

## Link matrix, failover, traces and big homes (Phase 7.3)

The window reaches the engine over one of two links: the in-process one (`OCHRE_UI_LINK=local`, the window owns the home) or the `/rpc` WebSocket of an owner that runs on the same home
(`OCHRE_UI_LINK=ws`, the window is a client; with no owner running it starts one in its own process first). `auto` is the default: ws when an owner answers, otherwise local.
- `run-all.sh [--record|--check]` runs the trees on the in-process link (`OCHRE_PARITY=ws` runs them over the socket: it starts `ochre serve` on each tree's home and attaches). Its baselines
  are git-ignored and shared by both links. Give it about 2400 s; a busy machine can take far longer, and the trees that depend on async git summaries (`repositories-details@open`,
  `actions@card`) may rarely differ under load while being SAME when the machine is quiet.
- `parity.sh` runs `run-all.sh --check` once per link and fails if either differs (about 20 minutes per link on a quiet machine). A tree that differs only on one link is a bug of that link, not of the baseline.
- `failover.sh` runs on a scratch home of its own and kills real owners: (A) `auto` window takes the home over after its owner is killed, (B) a `ws` window reconnects when `ochre serve` comes back,
  (C) a `ws` window with no owner holds the connection band. It stops only PIDs it started.
- `OCHRE_UI_TRACE=1` prints stage times (`start`, `link`, `refreshed`, `synced`, `state-ready`, `first-view`, connection changes), resident bytes and bytes received by message kind
  (as JSON on stderr). Counters are `ochre_client::trace`.
- `dev/synth-home/measure.sh` builds a synthetic home with the `synth_home` example of `ochre-engine` (for example `synth_home <dir> 40 2000 100`: 40 projects, 2,000 threads, 100 items each) and measures start-up on both links. Never point it at a real home.
- Isolation, as always: homes and config dirs are scratch ones, the forge CLIs and providers are fakes, and the runs bind loopback only.

## The compact layout

`run-narrow.sh` takes `run-all.sh`'s options and homes (`OCHRE_SUITE`) and runs `narrow/*.json` at a
phone's size, on its side, with the keyboard up, on a small phone in German and in a narrow desktop
window (`narrow/suite.sh`); its baselines are in `baseline-narrow/`, not committed, like the others.
These are the desktop build at a phone's size; the page itself is checked by `dev/web/smoke.sh`
(see `dev/web/README.md`), whose `smoke.mjs` also runs an unpacked release package (`OCHRE_SMOKE_EXE` its `ochre.exe`,
`OCHRE_SMOKE_BIN` a folder with the fakes, no `OCHRE_SMOKE_WEB`).
`OCHRE_UI_PHONE="touch insets=47,0,34,0 keyboard=336"` is what makes a headless window a phone. Its `touch`
drops the window's own title bar, which every other headless window on Windows draws (`rune-caption`).
`machines-ssh.json` is run by hand: it needs a scratch `~/.ssh/config` whose first host is picked, and `OCHRE_SSH_BIN` set to a copy of `ochre-fake-ssh` with a plan beside it that asks for a new key and then for the password `right`.
`machines-add.json`, `machines-switch.json` and `machines-away.json` run in `run-all.sh` against two homes with made-up names on loopback (`PAIR_ADDRESS` and `PAIR_LINK` are filled in by the run): pairing in Settings, the other machine's threads in the sidebar and the filter for them, and the same machine when it is off (`FAR_KEY` is the row of one of its threads). The `balanced` marks of `machines-auto-balance.json` are for looking only: where the draft goes depends on how busy the computer is.
