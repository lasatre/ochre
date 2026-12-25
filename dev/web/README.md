# The browser client

`crates/ochre-web` is the whole UI compiled to WebAssembly and drawn on a canvas by rune. The host
serves it (`ochre serve --web-dir <folder>`) at `/`; `/pair#<secret>` is how a browser gets in.

```sh
dev/web-build.sh                      # release build into <target dir>/ochre-web (prints raw and gzip size)
dev/web-build.sh --dev --out DIR      # fast, large, with function names (for smoke runs and debugging)
packaging/package.ps1                 # a release package with this build in web/ beside ochre.exe
ochre serve --web-dir <folder>        # or OCHRE_WEB_DIR, or a `web` folder next to ochre.exe or in the data folder
ochre pair --url https://<host>       # prints the link; open it in the browser
```

Browsers need a secure context for WebGPU, the clipboard and notifications: serve it over HTTPS
(Tailscale Serve or a tunnel, see Settings > Sharing & access). Plain HTTP works on `localhost`; from another
machine the loader refuses to run until `ochre auth insecure on`, and then runs degraded
(WebGL2 or a CPU canvas, no clipboard or notifications).

Files: `index.html`, `loader.js` (what runs before any app code: the plain-HTTP check, the
signed-in check, whether the kept copy may be shown), `store.js` (that copy: IndexedDB plus a mark
in localStorage that names the home and session it is for) and `sw.js` (keeps this build's static
files, so a reload works while the host is away) are copied from here, with the build's id put in; `app.js`, `app_bg.<hash>.wasm`, `snippets/` and the Inter
faces come from the build. `version.txt` names the version: the host serves only a folder of its
own (`ochre-host` `web::locate`). The host serves `.gz` and `.br` siblings by `Accept-Encoding`, answers
`index.html` with a CSP (no inline script) and refuses browser requests whose `Origin` is another
site.

## Smoke run

`smoke.sh` runs `smoke.mjs` against a scratch owner (the debug `ochre.exe` and its fakes, a
scratch home, loopback only) in a headless Chromium with a scratch profile and
`--host-resolver-rules` that resolve nothing but 127.0.0.1. It pairs, loads the app, opens a thread,
sends a message, shrinks to phone size, stops the owner, expects the band, restarts it and
expects the band to go. Then it attaches files (picker and drop), sends during a short break and
after a long one, reloads with the owner stopped, breaks the kept copy, revokes the session (page
closed, then open), pairs a second session and a second home on the same address, and signs out,
reading the browser's storage after each. Input is synthesised inside the page; the real cursor never moves.

```sh
export CHROMIUM_PATH=<chrome.exe, on Linux chrome, of Playwright's chromium-NNNN>
export PLAYWRIGHT_MODULE=<path of playwright-core/index.mjs>
export OCHRE_SMOKE_OUT=<folder for the screenshots> OCHRE_SMOKE_PROFILE=<scratch profile folder>
dev/web/smoke.sh                      # OCHRE_SMOKE_WEB picks the web folder (default: the dev one, then the release one)
```

The page draws on a canvas, so checks read the accessibility mirror (`getByRole`, `getByText`) for
where things are and tap by coordinates. Headless Chromium has no real GPU: rune rejects the
software adapter and stays on its CPU canvas, which is what the screenshots show.

At the end a second browser runs as a phone (`phone.mjs`: 390x844, a finger for a pointer; touches go
to the renderer). `OCHRE_SMOKE_ONLY=phone` runs that part alone.

A third (`scroll.mjs`, `OCHRE_SMOKE_ONLY=scroll`) has WebGL and WebGPU off and drops a canvas copied onto itself;
after flicks, the screen must equal the same place painted whole. It needs a release build: a development
build stops in winit's own check of the emulated pixel ratio.

`manifest.webmanifest` and `icons/` make the page installable. The icons are `packaging/make_icon.py`'s
drawing at 32, 180, 192 and 512 pixels; the maskable and Apple ones fill the square, with the mark smaller inside it.
