<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/ochre-lockup-on-dark.svg">
    <img src="docs/brand/ochre-lockup-on-light.svg" height="64" alt="Ochre">
  </picture>
</h1>

A native desktop app for Windows and Linux for running coding agents such as Claude Code and Codex, written in
Rust. It is an unofficial port of the desktop app of [T3 Code](https://github.com/pingdotgg/t3code).

![A thread in Ochre with the agent's reply on the left and the diff of its changes on the right](docs/images/thread-diff.png)

> **Unofficial.** Ochre is not affiliated with, endorsed by or maintained by T3 Tools, Inc.
> "T3 Code" is their name and is used here only to say what Ochre is ported from.

## Status

Early. Expect rough edges.

- **Windows and Linux** (x64). Linux support is new and has run on few desktops so far.
- **Prereleases only.** Get them from [Releases](https://github.com/lasatre/ochre/releases), or
  [build Ochre from source](#build-from-source). The files are not signed, so Windows warns before
  it runs the installer.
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
Electron and no bundled Node.js. On Windows, web pages (the preview browser and HTML replies) use
the WebView2 runtime that Windows provides. Agents you install may have requirements of their own.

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

## Measured against T3 Code

Ochre 0.1.0-beta.4 against T3 Code 0.1.19-nightly.20261228.6911, on Windows 11 with a Ryzen 7 7800X3D,
a GeForce RTX 3070 and 64 GB of memory. Both apps opened the same made-up projects and got the same
clicks and keys. The agents were the real Claude Code CLI talking to a scripted local server, so no
model was involved. The numbers are medians. A difference counts only if it is larger than the app's
own spread between runs.

**Where Ochre is worse:**

| | T3 Code | Ochre |
| --- | ---: | ---: |
| GPU memory at rest | **31 MB** | 74 MB |
| Wake-ups at rest, window in front | **92 /s** | 100 /s |
| Wake-ups at rest, minimized | **85 /s** | 97 /s |
| CPU of helper programs at rest, window in front | **0.4 ms/s** | 1.1 ms/s |

A window with nothing in it, made with the same UI library, takes as much GPU memory as all of Ochre.

**Where Ochre is better:**

| | T3 Code | Ochre |
| --- | ---: | ---: |
| Start until the window shows a picture | 717 ms | **463 ms** |
| Start until the thread list is still | 2,082 ms | **463 ms** |
| Start until the whole window is still | 2,501 ms | **534 ms** |
| Open a short thread until its conversation is still, first visit | 126 ms | **43 ms** |
| The same, second visit | 74 ms | **42 ms** |
| Open a short thread until the whole window is still, first visit | 131 ms | **62 ms** |
| The same, second visit | 75 ms | **52 ms** |
| Open a long thread until its conversation is still, first visit | 108 ms | **50 ms** |
| The same, second visit | 75 ms | **44 ms** |
| Open a long thread until the whole window is still, first visit | 108 ms | **60 ms** |
| The same, second visit | 75 ms | **54 ms** |
| Open a diff of 40 files | 255 ms | **140 ms** |
| Open a file | 202 ms | **35 ms** |
| Open the settings | 384 ms | **170 ms** |
| Search the threads | 64 ms | **46 ms** |
| Memory at rest | 705 MB | **190 MB** |
| Memory after opening every thread in view | 764 MB | **227 MB** |
| Memory with 1, 4 and 8 agents | 871, 955, 1,083 MB | **221, 232, 240 MB** |
| CPU of the app, minimized | 2.5 ms/s | **0.9 ms/s** |
| CPU of the app with 1, 4 and 8 agents | 257, 349, 412 ms/s | **47, 66, 86 ms/s** |
| CPU of helper programs such as Git, with 1, 4 and 8 agents | 14, 59, 91 ms/s | **7, 21, 35 ms/s** |
| CPU of everything together with 1, 4 and 8 agents | 292, 510, 690 ms/s | **72, 157, 248 ms/s** |
| Size of the installed program | 987 MB | **378 MB** |
| Size of the data after the first start | 14.6 MB | **13.5 MB** |

**No clear difference:** scrolling a long thread (99.2 of the screen's 100 pictures per second, longest
wait 40 ms, in both), typing (20 ms in both), typing while an agent writes, the app's own CPU at rest with
the window in front, and the CPU of helper programs while minimized (almost none in both).

"ms/s" is CPU time per second; 1,000 is one core kept busy. What this does not show:

- It is one PC and one run of each version. T3 Code was unpacked, not installed. Another copy of Ochre
  was open and mostly idle the whole time.
- The agents themselves used less CPU under Ochre although they got the same text: 14 % less with one,
  32 % less with 4 and 8. Why is not known yet, so read "everything together" with care.
- The scrolling test reached the top of the thread in Ochre, where nothing can move. That moment is left
  out for both apps; an earlier version of this page counted it against Ochre. The tool no longer goes
  that far.
- The build measured was commit 2a6b0698, one small speed change before beta 4. Only the CPU of helper
  programs at rest was measured again with beta 4 itself, in three runs of Ochre alone.
- Growth of memory over hours, answer quality, features, phones, Linux and macOS were not compared.
- Ochre's own developers measured this. The tool is in [dev/bench](dev/bench/README.md), so you can
  check it on your PC.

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

## Linux

Ochre for Linux is an [AppImage](https://appimage.org/): one file that runs without being
installed. It needs a 64-bit PC (x86-64), glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36
or anything later) and X11 or Wayland. Alpine and other musl systems are not supported.

Download it from [Releases](https://github.com/lasatre/ochre/releases), or make it yourself with
the steps under [Build on Linux](#build-on-linux). Then:

```sh
chmod +x ochre-*-linux-x86_64.AppImage
./ochre-*-linux-x86_64.AppImage               # the window
./ochre-*-linux-x86_64.AppImage thread list   # with arguments: the command line
```

To have the command line as `ochre`, link that name to the file from a folder on your `PATH`:

```sh
ln -s "$PWD"/ochre-*-linux-x86_64.AppImage ~/.local/bin/ochre
```

An AppImage mounts itself with FUSE, which most desktops have. If it says it cannot mount, install
your distribution's `fuse3` package. Where FUSE is not possible, as in many containers, unpack the
file once and run what comes out; it takes the same arguments:

```sh
./ochre-*-linux-x86_64.AppImage --appimage-extract
./squashfs-root/AppRun
```

On a server without a screen, `ochre serve` runs Ochre without its window. Local voice input needs
a processor with AVX2.

To update, replace the file; tools such as [AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate)
can do it from the update information inside. To remove Ochre, delete the file and any link you
made. Its data stays in `~/.local/share/ochre` until you delete that folder too.

## Build from source

On Windows you need:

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

The first build takes a while. Ochre keeps its data in `%APPDATA%\ochre`, on Linux in
`~/.local/share/ochre` (or `$XDG_DATA_HOME/ochre`); set `OCHRE_HOME` to use
another folder, for example to try it out.

To make a zip of a release build:

```powershell
powershell -ExecutionPolicy Bypass -File packaging/package.ps1
```

The package includes the browser client, so it also needs the three web tools named under
"Use it from a browser or phone"; `-NoWeb` leaves it out.

`-Msi` also builds a per-user installer (needs the WiX v5 command-line tool).

### Build on Linux

You need a recent stable [Rust](https://rustup.rs/) and, on Ubuntu 22.04 or Debian 12, these
packages:

```sh
sudo apt install --no-install-recommends build-essential cmake libclang-dev pkg-config \
  libasound2-dev libxkbcommon-dev git curl python3
cargo build --release -p ochre
./target/release/ochre          # the window
./target/release/ochre --help   # the command line
```

To make the AppImage, with the browser client in it:

```sh
sudo apt install --no-install-recommends file desktop-file-utils appstream zsync
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version <the version in Cargo.lock> --locked
packaging/appimage.sh           # writes dist/ochre-<version>-linux-x86_64.AppImage
```

`--no-web` leaves the browser client out, and the last two tools with it. The program needs the
glibc it was built with or a newer one, so build on the oldest system it should run on.

## Use it from a browser or phone

Other devices cannot reach Ochre until you turn that on. The browser client is a WebAssembly
build of the same interface. A packaged zip, MSI or AppImage carries it, so there is nothing else
to build.

<p align="center">
  <img src="docs/images/phone.png" width="480" alt="The phone layout: the list of threads beside an open thread">
</p>

(The phone layout, drawn headlessly at phone size.)

1. In Ochre, turn on Tailscale HTTPS or a Cloudflare tunnel in Settings > Sharing & access
   ([Tailscale](https://tailscale.com/) on both machines is the simple route).
2. Create a pairing link in Settings > Sharing & access, or run `ochre pair --tailscale`.
3. Open the link or scan the QR code on the phone or other computer.

If you run Ochre from your own `cargo build`, build the browser client once (on Windows from Git
Bash) and start Ochre serving it (needs Python 3, the `wasm32-unknown-unknown` Rust target and
`wasm-bindgen-cli`; the script names the version to install):

```sh
rustup target add wasm32-unknown-unknown
dev/web-build.sh
./target/release/ochre.exe serve --web-dir ./target/ochre-web
```

HTTPS (Tailscale Serve or a Cloudflare tunnel) is the supported route. Plain HTTP from another
machine is refused unless you allow it. `ochre network --help` shows the other options. The preview
browser and live HTML views are desktop only. This has not yet been tried on a real phone.

## Show your other computers in Ochre's window

The desktop window can also show and control Ochre on your other computers. Its sidebar lists the
threads of all of them, and each one tells you when it needs you.

1. On the other computer, open Ochre and make it reachable: Settings > Sharing & access, Tailscale
   HTTPS or a Cloudflare tunnel, as above. Then create a pairing link there and copy it.
2. On this computer, open Settings > Connections, press **Add environment** and paste the link. Turn on
   **Also manage this computer** if you want to change its settings from here; the link must allow it.
   If you can sign in to the other computer with SSH, you need no link and no open port: choose **SSH** there and
   enter its name from your SSH config or `user@host`. Ochre has to be installed on it. If it does not run, it is
   started, and it ends again when nobody uses it, no agent works, no thread waits for its usage limit or a pull request, and no
   scheduled task or workflow is due. If the other computer runs Linux and ends your programs when you log out (`KillUserProcesses=yes`), run
   `loginctl enable-linger` there once, or agents stop when the connection does.
3. Open one of its threads in the sidebar. A small computer icon marks them, and the line under the message
   box names the computer you are writing to. The projects button beside the search also chooses which computers
   the sidebar lists, and shows which ones are connected.
4. For a new thread, press the computer's name under the message box (Ctrl+Shift+H) to choose where it runs. What you
   wrote and attached goes along. A project counts as one when its repository has the same remote on both; if the other
   computer does not have it yet, **Add to another machine** clones it there. To have the computer with the most free CPU and memory chosen for you, turn on
   **Load balancing** in Settings > Connections. The command palette and Ctrl+Tab also go through the threads of all computers.

While a thread of another computer is open, the page, its files and Settings are that computer's. Your theme, keys,
language, microphone and SnapShots stay this computer's. Files and programs of the other computer do not
open here.

When the other computer is asleep or offline, its threads stay readable. A message you send in the first
moments waits and leaves once when the connection is back; after 15 seconds it is a draft again. Rename a
computer, pair it again or remove it in the menu of its row in Settings > Connections.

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
