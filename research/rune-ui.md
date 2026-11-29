# Rune (anomalyco/rune): what it is and whether it can host a chat-style coding-agent app

Researched 2026-11-28 from primary sources only. Repo files were read at `dev` HEAD (last commit 2026-11-29T04:19Z). Abbreviations:
- R = https://github.com/anomalyco/rune/blob/dev/
- API = GitHub REST API `https://api.github.com/repos/anomalyco/rune`

## Verdict

Rune is a GPU-rendered **native desktop/mobile/web GUI framework** written in Rust. It is not a TUI. It already ships most of what a T3-Code-style chat app needs: streaming Markdown, a split/unified git-diff view, virtualized rows, rich text input with IME, AccessKit, themes as data, menus, overlays, tray, and notifications. Two things weigh against it. It is **pre-release and git-only**: you pin a `dev` rev and copy its `[patch.crates-io]` block, and it isn't on crates.io or docs.rs. And it has **no terminal emulator widget**, so you would build one yourself (for example `alacritty_terminal` plus a custom grid element). Rune comes from the OpenCode team (Anomaly), and its README shows a coding-agent app built with it, so the target use case is in scope. Plan for API churn.

## Identity, license, maturity, activity

| Fact | Value | Source |
|---|---|---|
| Description | "A native GPU-rendered Rust UI framework for macOS, Windows, Linux, iOS and the web, with its own renderer, text, layout and springs." | R`README.md` |
| License | MIT, © Anomaly | R`README.md`, R`LICENSE`, API (`license: MIT`) |
| Created | 2026-10-22 (about 5 weeks before this research) | API `created_at` |
| Last push | 2026-11-29T04:19Z (several commits per hour) | API `pushed_at`, `/commits` |
| Stars | ~8.6k | API |
| Default branch | `dev`, which is "never rewritten" | API, R`README.md` |
| Status | "Rune is pre-release. Pin a rev of `dev`" | R`README.md` |
| Contributions | "We don't take pull requests." Issues only; "our agents usually turn it around fast." | R`README.md` |
| Main committers | kitlangton (~1.8k), Hona (~1.6k), thdxr (~100), plus an `opencodejr[bot]` | API `/contributors` |
| Same org as OpenCode | `anomalyco/opencode` ("The open source coding agent", ~230k stars) | API `repos/anomalyco/opencode` |
| crates.io / docs.rs | The README says maintainers publish `0.0.0-dev.N` snapshots as `rune-ui`. As of today the crates.io API returns "crate `rune-ui` does not exist" and docs.rs/rune-ui returns 404. | R`README.md`; https://crates.io/api/v1/crates/rune-ui; https://docs.rs/rune-ui |

## Platforms

| Platform | Status | Source |
|---|---|---|
| macOS | Primary. Native Metal backend is the default; wgpu is optional. | R`ARCHITECTURE.md` (GPU backends) |
| Windows | wgpu D3D12 with a WARP software fallback. The MSVC toolchain is recommended; GNU needs MSYS2 binutils (`dlltool`). | R`ARCHITECTURE.md`, R`README.md` |
| Linux | wgpu Vulkan, with a CPU painter fallback when there's no Vulkan driver. Needs `libxkbcommon-dev` and `libwayland-dev` to build. Supports X11 and Wayland, including layer-shell. | R`crates/rune/README.md` ("Linux") |
| Web/wasm | "experimental". WebGPU or WebGL2 on one `<canvas>`, a DOM a11y mirror, and a hidden-textarea IME bridge. The CPU canvas shows first, then hands over to the GPU. | R`WEB.md`, R`ARCHITECTURE.md` (Hosts) |
| iOS | `LayerHost<S>` on a caller-supplied `CAMetalLayer`. Some features aren't wired (e.g. URL-scheme links: "iOS isn't wired yet"). | R`ARCHITECTURE.md`, R`crates/rune/README.md` |
| Android | A Kotlin `RuneActivity`/`RuneView` host over `ANativeWindow`, Vulkan/GLES, built without Gradle via `scripts/android-run.sh`. It isn't listed in the README tagline. | R`ANDROID.md` |

## Rendering and runtime model

- It is a retained runtime with an immediate-style view function: `fn view(s: &S, cx: &mut Cx<S>) -> El`. Handlers run between frames with `&mut S`, then the view re-runs and diffs retarget property tracks. Hover and press never re-run the view. (R`crates/rune/README.md` "What exists")
- Layout is Taffy (Flexbox/Grid/Block), with CSS flexbox gotchas documented: `.grow` collapses in auto-height columns, and nested scrolls need `.min_h(0.0)`. (R`crates/rune/README.md`, R`ARCHITECTURE.md`)
- It renders through one instanced "uber-quad" pipeline using 128-byte `Instance` records. Text is shaped by Parley, with its own glyph atlas, DirectWrite on Windows, and "Windfoil" outline text. (R`ARCHITECTURE.md` "Renderer")
- **Single-threaded today**: input, poll, view, layout, animation and paint all run on the UI thread. A two-thread design is only planned (`PLAN.md` §3). (R`ARCHITECTURE.md` "Single-thread frame model")
- Headless agent tooling (`--snap`, `--tree`, `--script`, `--trace`, `--video`) runs the same renderer on a virtual clock. (R`crates/rune/README.md` "Agent tooling")
- Measured on Apple silicon: 0.13 ms mean frame CPU, a 9.3 MB stripped binary, and ~11 ms GPU init. (R`crates/rune/README.md` "Measured")

## Widgets relevant to a coding-agent chat app

| Need | Rune support | Source |
|---|---|---|
| Text input / composer | `TextInput`, `TextArea` (auto-grow, `.plain()` composer chrome, trailing accessory, scroll bar), rich text editing, undo, spellcheck (OS-native and Hunspell on web), rich clipboard, `@`/`/` popup lists via `PopupList` | R`crates/rune-kit/README.md` "Components"; R`crates/rune/README.md` "Text fields", "Rich text editing", "Spellcheck"; R`ARCHITECTURE.md` (`rune-edit`, `rune-spell`) |
| IME | IME composition in `rune-edit`, platform IME shells (`platform/ime/macos.rs`, `windows.rs`), and a web textarea IME bridge. The Combobox ignores selection keys during composition. | R`ARCHITECTURE.md`; tree `crates/rune/src/platform/ime/`; R`crates/rune-kit/README.md` |
| Virtualized lists | `.virtual_rows(count, estimate, key, build)` on a growth stack inside a scroll viewport. `Table` has virtual rows and virtual columns (a 10,000 × 200 demo). Sidebar has `virtual_rows`. | R`crates/rune/README.md` (L29, L477-483); R`crates/rune-kit/README.md` "Tree and Table" |
| Scrolling | `scroll`, `scroll_x`, `scroll_xy`, momentum, sticky headers, and scroll that runs no commit ("A scroll costs Rune no commit") | R`crates/rune/README.md` "Smooth scrolling"; "Differences from PLAN.md" |
| Markdown | `rune_kit::Markdown` (feature `markdown`): CommonMark plus GFM tables, **built for streaming** ("earlier blocks stay mounted"), syntax-coloured code fences (12+ languages), link menus, emoji, math and mermaid features | R`crates/rune-kit/README.md` "Markdown" |
| Code/syntax | `rune-highlights`: build-time-translated highlighters for 80 languages | R`ARCHITECTURE.md` |
| Diff view | `rune_kit::diff`: parses `git diff` (renames, binary files, modes), Myers diff on texts, word-level changes, unified and split modes, inline comment annotations, folding, sticky file headers, scroll bars | R`crates/rune-kit/README.md` "Diff" |
| App shell | Sidebar, split panes, tab strip, titlebar, toolbar, dialogs, popovers, menus, toasts, select, combobox, tree, table | tree `crates/rune-kit/src/{shell,overlays,containers,controls}`; R`crates/rune-kit/README.md` "App shell" |
| Terminal emulator | **None.** There is no terminal, PTY or VT parser crate or widget anywhere in the tree (the one "terminal" changelog entry is about GPU surface teardown). | tree listing via API `git/trees/dev?recursive=1`; R`changelog/unreleased/2026-11-26-terminal-surface-teardown-order.md` |
| Multi-window / tray / notifications | Supported: multi-window and overlays, tray, global shortcuts, OS notifications (`rune-notify`) | R`ARCHITECTURE.md` "Hosts"; R`crates/rune/README.md` "Multiple windows and overlays" |
| Media/images | Image atlas (SVG/AVIF optional), video and audio | R`ARCHITECTURE.md` |

## Async integration

- There's **no tokio integration**; Rune has its own primitives. `AppSpec::setup` hands you a `Waker` "for background threads". `poll(state, clock, tx)` runs at frame start to fold background results into state. (R`crates/rune/README.md` "App hooks")
- `rune::task::spawn` uses a shared worker pool, or JSPI fibers on wasm. `rune::task::serve` runs long-lived service threads. (R`ARCHITECTURE.md` "Single-thread frame model")
- `rune::Latest<T>` handles latest-wins, debounced requests on up to 4 shared workers. Debug builds warn when a handler or `poll` blocks for 8 ms. (R`crates/rune/README.md` "Requests off the main thread")
- `AppHandle<S>` is `Clone + Send + Sync`, and `AppHandle::update(|s, tx| ..)` mutates state from outside. (R`crates/rune/README.md` L836; R`WEB.md` "HTTP requests")
- "Rune ships no HTTP client of its own." (R`WEB.md` "HTTP requests (fetch)")
- **Implication**: run tokio on its own runtime thread (WebSocket client, PTY readers), push results through `AppHandle::update` or a channel plus `Waker`, and drain them in `poll`. Keep `poll` cheap, because it runs on the UI thread.

## Theming and accessibility

- Tokens are colours in OKLCH, with light/dark themes and six accents (`rune-core/src/tok.rs`). `Theme::from_json` loads themes as data. rune-kit's `Kit` token schema gets filled by a theme crate, for example `themes/opencode`. (R`crates/rune/README.md` L462; R`crates/rune-kit/README.md` "The split")
- Accessibility uses AccessKit, on by default: UIA on Windows, NSAccessibility on macOS, AT-SPI on Linux, and a DOM mirror on the web. It's lazy ("Free until asked") and supports ARIA-style roles, labels and states. (R`crates/rune/README.md` "Accessibility")
- i18n: `rune-i18n` provides compile-time-checked catalogs and CLDR plurals. It's excluded from the default workspace members. (R`ARCHITECTURE.md`)

## Traps and limits

1. **Git-only dependency, plus mandatory patches.** You must copy Rune's `[patch.crates-io]` block (patched `winit`, `wgpu-hal`, `naga`, `parley_engine`, `accesskit_*`, `sctk-adwaita`) into *your* workspace root at the same rev. Every Rune line needs the same URL and rev. (R`README.md` "Add it") This conflicts with any other crate that wants upstream winit or wgpu.
2. **Not on crates.io or docs.rs today**, despite the README mentioning `rune-ui` snapshots. API docs live only in the long READMEs (crates/rune/README.md is ~4.8k lines). (crates.io API, docs.rs 404)
3. **About 5 weeks old with very high churn.** It was created 2026-10-22 and has ~3.6k commits. Expect breaking changes. Pin and bump deliberately (`scripts/check_rune_pins.py`). (API; R`README.md`)
4. **No PRs accepted.** Fixes you need must go through issues, or you maintain a fork. (R`README.md`)
5. **No terminal widget.** You'd build it: parse with `alacritty_terminal` (used by Zed's terminal, https://github.com/zed-industries/zed/blob/main/crates/terminal/Cargo.toml) or `vt100`, run the PTY with `portable-pty`, and draw a grid of glyph runs with Rune elements or a custom `Compositor` pass (R`ARCHITECTURE.md` "Custom Compositor").
6. **Single UI thread.** Every frame step, including `poll`, runs on the main thread, so large transcript commits can blow the 8 ms (120 Hz) budget. Rune's own guidance: `poll` returns true only on a visible change, and use `El::hover` styles rather than hover state. (R`ARCHITECTURE.md`; R`crates/rune/README.md` "Smooth scrolling")
7. **The web target is "experimental"** and needs WebGPU or WebGL2. Remote WebGPU needs HTTPS. There's a canvas-first DOM, so the browser's own text selection, find-in-page and extensions don't apply. (R`WEB.md`)
8. **Windows GNU toolchain** needs MSYS2 binutils. Use MSVC. (R`README.md`)
9. **Linux headless/CI** needs `libxkbcommon-x11-0` and a Vulkan ICD (lavapipe), or every windowed example panics. (R`crates/rune/README.md` "Linux")
10. **iOS/Android hosts are thinner** than desktop. Some features are explicitly unwired on iOS, and Android uses a custom non-Gradle build script. (R`ANDROID.md`; R`crates/rune/README.md` L1014)

## Brief comparison (only where Rune lacks something)

The only critical gap is a terminal emulator. The options here are crate pointers, not a full evaluation:

| Framework | Terminal story | Notes | Source |
|---|---|---|---|
| gpui (Zed) | Zed's `terminal` crate depends on `alacritty_terminal`, a proven pattern on a GPU UI | gpui 0.2.2 is on crates.io (updated 2026-10-30), but the published crate lags Zed's monorepo | https://github.com/zed-industries/zed/blob/main/crates/terminal/Cargo.toml; https://crates.io/api/v1/crates/gpui |
| iced | `iced_term` 0.8.0 (2026-03), a third-party terminal widget | iced 0.14.0 (2025-12) | https://crates.io/api/v1/crates/iced_term; https://github.com/Harzu/iced_term |
| egui | `egui_term` 0.1.0 (2025-04), third-party | immediate mode, weaker text/IME polish | https://github.com/Harzu/egui_term |
| any (incl. Rune) | `alacritty_terminal` 0.26.0 (2026-04) for VT state; `portable-pty` 0.9.0 (wezterm) for ConPTY/Unix PTYs | rendering the cell grid is the part you write | https://crates.io/api/v1/crates/alacritty_terminal; https://crates.io/api/v1/crates/portable-pty |

Dioxus, Slint and ratatui weren't investigated: nothing in Rune's gaps needs them, and ratatui is a TUI, not a GUI host. I made no unverified claims about their widget sets.

**Recommendation:** Rune is viable as the UI layer for a Rust desktop client if you accept pre-release pinning. Budget a custom terminal element (`alacritty_terminal` plus `portable-pty` plus a Rune grid) and a tokio-to-`AppHandle` bridge. Keep the core client/domain logic in plain Rust crates independent of Rune so a framework swap stays possible.
