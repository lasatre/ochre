<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/ochre-lockup-on-dark.svg">
    <img src="docs/brand/ochre-lockup-on-light.svg" height="64" alt="Ochre">
  </picture>
</h1>

A native Windows desktop app for running coding agents such as Claude Code and Codex, written in
Rust. It is an unofficial port of the desktop app of [T3 Code](https://github.com/pingdotgg/t3code).

![A thread in Ochre with the agent's reply on the left and the diff of its changes on the right](docs/images/thread-diff.png)

> **Unofficial.** Ochre is not affiliated with, endorsed by or maintained by T3 Tools, Inc.
> "T3 Code" is their name and is used here only to say what Ochre is ported from.

## Status

Early. Expect rough edges.

- **Windows only** (x64).
- **No releases yet.** You build it from source.
- **Mostly tested against stand-ins.** Much of Ochre has only run against scripted fakes of the
  agents and code hosts, not real accounts. [TESTING-LATER.md](TESTING-LATER.md) lists what is
  still to be tried.
- **Largely written by AI coding agents.** Read the code before you trust it with something that
  matters.

The pictures on this page come from a throwaway data folder with made-up projects and a scripted
agent.

## Why

T3 Code's desktop app is built on Electron and Node.js. Ochre follows its behavior and look, but is
a Rust program that draws its own window with [rune](https://github.com/anomalyco/rune), with no
Electron and no bundled Node.js. Web pages (the preview browser and HTML replies) use the WebView2
runtime that Windows provides. Agents you install may have requirements of their own.

## What it does

- **Threads.** Projects, approvals and questions, plan mode, queued and steering messages,
  attachments, forks, side chats and delegated subagents.
- **Changes.** A diff per turn or per branch, undo of a turn (files and conversation), comments on
  lines, and a git worktree per thread if you want one.
- **Workspace.** Terminals, a file tree and editor, project actions, a preview browser.
- **Git hosts and issues.** A pull request page, CI and review tools. GitHub, GitLab, Forgejo,
  Azure DevOps and Bitbucket; issues from GitHub, GitLab, Linear, Jira and others.
- **Automation.** An MCP server and the `ochre` CLI so other agents can drive it (see
  [skills/ochre](skills/ochre/SKILL.md)), scheduled tasks and workflows.
- **More.** A usage page, themes, keybindings, voice input, import from T3 Code, and English plus
  ten translations.

Some things T3 Code does are left out, among them its cloud relay, hosted web app, mobile apps and
telemetry. [HANDOFF.md](HANDOFF.md) records the gaps.

## Agents

You install and sign in to each agent yourself. Ochre runs it on your machine.

| Agent | How Ochre talks to it | Status |
| --- | --- | --- |
| Claude Code | its stream-JSON protocol | The first and most complete. Tested mainly with a scripted stand-in. |
| OpenCode | Agent Client Protocol (ACP) | Basic turns and approvals were tried live early on; much has changed since. |
| Codex | `codex app-server` | Never run against a real account. |
| Pi | `pi --mode rpc` | Never run against a real Pi. |
| Muse Code | `muse serve` | Never run against a real Muse. |
| Kiro, Grok, fx, Antigravity | ACP | Tested mainly with stand-ins. |
| Other ACP agents | ACP Registry or a local command | Varies by agent; GitHub Copilot was tried live once. |
| Cursor | | Not supported. |

<p align="center">
  <img src="docs/images/pull-request.png" width="100%" alt="The pull request page in the light theme: a list of pull requests beside the description of one">
</p>

![The usage page with daily token counts per model](docs/images/usage.png)

## Build from source

There is no installer to download. You need:

- Windows 10 or 11, x64
- [Git](https://git-scm.com/)
- A recent stable [Rust](https://rustup.rs/) with the MSVC toolchain
- Visual Studio Build Tools (C++), [CMake](https://cmake.org/) and [LLVM](https://llvm.org/)
  (for libclang), which the local speech-to-text library needs

```powershell
git clone https://github.com/lasatre/ochre
cd ochre
cargo build --release -p ochre
.\target\release\ochre-app.exe      # the window
.\target\release\ochre.exe --help   # the command line
```

The first build takes a while. Ochre keeps its data in `%APPDATA%\ochre`; set `OCHRE_HOME` to use
another folder, for example to try it out.

To make a zip of a release build:

```powershell
powershell -ExecutionPolicy Bypass -File packaging/package.ps1
```

The package includes the browser client, so it also needs the three web tools named under
"Use it from a browser or phone"; `-NoWeb` leaves it out.

`-Msi` also builds a per-user installer (needs the WiX v5 command-line tool).

## Use it from a browser or phone

Other devices cannot reach Ochre until you turn that on. The browser client is a WebAssembly
build of the same interface. A packaged zip or MSI carries it in a `web` folder beside
`ochre.exe`, so there is nothing else to build.

<p align="center">
  <img src="docs/images/phone.png" width="480" alt="The phone layout: the list of threads beside an open thread">
</p>

(The phone layout, drawn headlessly at phone size.)

1. In Ochre, turn on Tailscale HTTPS or a Cloudflare tunnel in Settings > Sharing & access
   ([Tailscale](https://tailscale.com/) on both machines is the simple route).
2. Create a pairing link in Settings > Sharing & access, or run `ochre pair --tailscale`.
3. Open the link or scan the QR code on the phone or other computer.

If you run Ochre from your own `cargo build`, build the browser client once from Git Bash and
start Ochre serving it (needs Python 3.11 or newer, the `wasm32-unknown-unknown` Rust target and
`wasm-bindgen-cli`; the script names the version to install):

```sh
rustup target add wasm32-unknown-unknown
dev/web-build.sh
./target/release/ochre.exe serve --web-dir ./target/ochre-web
```

HTTPS (Tailscale Serve or a Cloudflare tunnel) is the supported route. Plain HTTP from another
machine is refused unless you allow it. `ochre network --help` shows the other options. The preview
browser and live HTML views are desktop only. This has not yet been tried on a real phone.

## Layout

| Path | What |
| --- | --- |
| `crates/ochre-core` | Domain types, commands, events |
| `crates/ochre-engine` | Store, agent adapters, the service layer |
| `crates/ochre-ui` | The window |
| `crates/ochre` | The `ochre` command and `ochre-app` |
| `crates/ochre-host`, `ochre-wire`, `ochre-client`, `ochre-web` | Remote access and the browser client |
| `crates/ochre-mcp` | The MCP server |
| `dev` | Build and test scripts |

The full crate list is in [MAP.md](MAP.md).

## More

- [MAP.md](MAP.md): what is done, [ROADMAP.md](ROADMAP.md): what is next
- [DECISIONS.md](DECISIONS.md): why it is built this way, [GLOSSARY.md](GLOSSARY.md): terms
- [CONTRIBUTING.md](CONTRIBUTING.md) and [SECURITY.md](SECURITY.md)

Paths such as `apps/server/src/...` in the docs and code comments refer to the T3 Code source, the
reference for behavior.

## License and credits

[MIT](LICENSE). See also [NOTICE](NOTICE).

Ochre is a port of [T3 Code](https://github.com/pingdotgg/t3code) by T3 Tools, Inc., whose source
is MIT licensed, and reuses its logic, wording, translations and sounds. T3 Code's trademarks and
branding are not covered by that license. The window is drawn with
[rune](https://github.com/anomalyco/rune), and the icons are from [Lucide](https://lucide.dev/).
Licenses of the libraries are listed in the app's settings. Agent names and marks belong to their
owners.
