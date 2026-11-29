# Comparing against a live T3

Match each roadmap item against a running T3 Code, not against memory. Run a separate T3 dev
server on a copy of the real data; never drive or write to your own T3
(`~/.t3/userdata`).

1. Copy the database read-only (SQLite backup, so the WAL is consistent):

   ```sh
   python -I -c "import sqlite3,os,sys; s=sqlite3.connect('file:'+os.path.expanduser('~/.t3/userdata/statev2.sqlite').replace('\\\\','/')+'?mode=ro',uri=True); d=sqlite3.connect(sys.argv[1]); s.backup(d)" "<home>\userdata\statev2.sqlite"
   ```

2. Start T3 from `..\t3coderust` (Vite+ lives in
   `%LOCALAPPDATA%\vite-plus\bin`; dependencies are installed). Run it in the background and
   stop it with your harness, not by process name:

   ```sh
   T3CODE_DEV_SEED=0 vp run dev --home-dir "<home>" --no-seed
   ```

   It serves the web app on `localhost:5733` (server on 13773). Wait for `pairingUrl:`.

3. Pair once, then screenshot with Playwright's Chromium (from the T3 checkout). Pass full
   URLs: Git Bash rewrites arguments that start with `/`. A pairing token works once; mint
   another with `vp exec node apps/server/src/bin.ts pair --base-dir "<home>" --ttl 1h`.

   ```sh
   node dev/t3-compare/t3shot.cjs "http://localhost:5733/pair#token=..." out.png
   node dev/t3-compare/t3shot.cjs "http://localhost:5733/" out.png steps.json
   ```

   `steps.json` is a list of `{"click": selector}`, `{"hover": ...}`, `{"press": "Control+f"}`,
   `{"type": "text"}`, `{"wait": ms}` or `{"eval": "js"}` (printed). The browser profile (with
   its pairing) lives in `%TEMP%\t3shot-profile`, or `T3SHOT_PROFILE`. UI state such as the
   thread details panel persists in that profile between runs.

The T3 preview pane in the user's window only produces frames while it is visible; prefer this
script.
