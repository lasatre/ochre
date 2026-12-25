// The browser client's end-to-end run (7.4 W9, tier T4 of the plan): a scratch owner with the fake
// agent, the web bundle served from a folder, a headless Chromium that pairs, loads the app,
// reads a thread, sends a message and survives the owner going away and coming back.
//
//   node dev/web/smoke.mjs            (see dev/web/README.md for the environment it reads)
//
// Everything stays on this machine: the owner and the page are on 127.0.0.1, Chromium resolves no
// other host, the profile is a scratch folder, forge CLIs and agents are the repository's fakes,
// and input is synthesised inside the page (Playwright dispatches it to the renderer; the real
// cursor never moves). Exit status 0 when every check passed.
import { execFileSync, spawn } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { delimiter, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { crc32, deflateSync } from 'node:zlib';
import { phone } from './phone.mjs';
import { scroll } from './scroll.mjs';

const env = (name, fallback) => process.env[name] ?? fallback;
const windows = process.platform === 'win32';
const need = (name) => {
    const value = process.env[name];
    if (!value) throw new Error(`${name} is not set`);
    return value;
};

const run = resolve(env('OCHRE_SMOKE_RUN', windows ? 'D:/ochre-run-web' : '/tmp/ochre-run-web'));
const exe = resolve(need('OCHRE_SMOKE_EXE'));
const bin = resolve(env('OCHRE_SMOKE_BIN', join(exe, '..')));
// Unset: the program serves the `web` folder beside it, as in a release package.
const webDir = process.env.OCHRE_SMOKE_WEB ? ['--web-dir', resolve(process.env.OCHRE_SMOKE_WEB)] : [];
const out = resolve(env('OCHRE_SMOKE_OUT', join(run, 'out')));
const profile = resolve(env('OCHRE_SMOKE_PROFILE', join(run, 'profile')));
const chromium_path = need('CHROMIUM_PATH');
const keep = env('OCHRE_SMOKE_KEEP', '') !== '';

const home = join(run, 'home');
// A second Ochre that takes over the first one's address: another home on one origin.
const otherHome = join(run, 'other-home');
const repo = join(run, 'repo');
const otherRepo = join(run, 'secret-lab');
const iso = join(run, 'iso');
mkdirSync(out, { recursive: true });
for (const dir of ['iso/home', 'iso/appdata', 'iso/localappdata', 'iso/xdg/data', 'iso/xdg/config', 'iso/xdg/cache', 'iso/xdg/state', 'home', 'repo', 'other-home', 'secret-lab']) {
    mkdirSync(join(run, dir), { recursive: true });
}

const fake = (name) => join(bin, `ochre-fake-${name}${windows ? '.exe' : ''}`);
const ownerEnv = {
    ...process.env,
    OCHRE_HOME: home,
    OCHRE_CLAUDE_BIN: fake('claude'),
    OCHRE_GH_BIN: fake('gh'),
    OCHRE_GLAB_BIN: fake('glab'),
    OCHRE_GT_BIN: fake('gt'),
    OCHRE_AZ_BIN: fake('az'),
    OCHRE_OPENCODE_BIN: fake('acp'),
    OCHRE_TERMINAL_SHELL: fake('shell'),
    OCHRE_NO_CLI_PATH_ROW: '1',
    OCHRE_MODEL_MANIFEST_URL: 'off',
    USERPROFILE: join(iso, 'home'),
    HOME: join(iso, 'home'),
    APPDATA: join(iso, 'appdata'),
    LOCALAPPDATA: join(iso, 'localappdata'),
    XDG_DATA_HOME: join(iso, 'xdg/data'),
    XDG_CONFIG_HOME: join(iso, 'xdg/config'),
    XDG_CACHE_HOME: join(iso, 'xdg/cache'),
    XDG_STATE_HOME: join(iso, 'xdg/state'),
    // The desktop's session (its screen, its message bus) stays out of reach.
    ...(windows ? {} : { DISPLAY: undefined, WAYLAND_DISPLAY: undefined, DBUS_SESSION_BUS_ADDRESS: undefined, XDG_RUNTIME_DIR: join(iso, 'xdg') }),
    PATH: (windows ? [bin, 'C:/Windows/system32', 'C:/Windows', 'C:/Program Files/Git/cmd', 'C:/Program Files/Git/usr/bin'] : [bin, '/usr/bin', '/bin']).join(delimiter),
};

const chromiumArgs = [
    '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
    '--enable-unsafe-swiftshader',
    '--ignore-gpu-blocklist',
    '--no-first-run',
    '--disable-background-networking',
];

const results = [];
const check = (name, ok, detail = '') => {
    results.push({ name, ok: Boolean(ok), detail });
    console.log(`${ok ? 'ok  ' : 'FAIL'}  ${name}${ok || !detail ? '' : `: ${detail}`}`);
};
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const until = async (what, probe, ms = 60000) => {
    const stop = Date.now() + ms;
    for (;;) {
        const value = await probe();
        if (value) return value;
        if (Date.now() > stop) throw new Error(`timed out waiting for ${what}`);
        await sleep(250);
    }
};

// -- the owner -----------------------------------------------------------------------------
let owner = null;
let currentHome = home;
const endpointFile = () => join(currentHome, 'endpoint.json');
const endpoint = () => JSON.parse(readFileSync(endpointFile(), 'utf8'));
const cli = (...args) => execFileSync(exe, args, { env: { ...ownerEnv, OCHRE_HOME: currentHome }, cwd: run, encoding: 'utf8', timeout: 120000 });

// A restarted owner listens on the port it had, as a service or a Serve route would: the page's
// origin is that port.
let port = 0;
async function startOwner(at = home) {
    currentHome = at;
    rmSync(endpointFile(), { force: true });
    owner = spawn(exe, ['serve', '--port', String(port), ...webDir], { env: { ...ownerEnv, OCHRE_HOME: at }, cwd: run, stdio: 'ignore' });
    await until('the owner to publish its endpoint', () => existsSync(endpointFile()));
    port = endpoint().port;
    await sleep(500);
}

// Only the process this script started: its own child.
async function stopOwner() {
    if (!owner) return;
    const child = owner;
    owner = null;
    const exited = new Promise((done) => child.once('exit', done));
    child.kill();
    await Promise.race([exited, sleep(10000)]);
    rmSync(endpointFile(), { force: true });
}

// The owner's own HTTP API, as Settings > Authorized clients uses it.
const api = async (method, path) => {
    const { port: at, token } = endpoint();
    const response = await fetch(`http://127.0.0.1:${at}${path}`, { method, headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json' } });
    return response.json();
};
const pairLink = (origin, label) => cli('pair', '--url', origin, '--label', label).split(/\s+/).find((word) => word.includes('/pair#'));

// -- the page ------------------------------------------------------------------------------
const addresses = [];
const problems = { console: [], page: [], failed: [], http: [] };
let page = null;
let context = null;
const shot = async (name) => {
    const file = join(out, `${name}.png`);
    await page.screenshot({ path: file });
    console.log(`      screenshot ${file}`);
    return file;
};
// The canvas takes the input; the accessibility mirror only says where things are. A click is
// dispatched to the renderer at the mirror element's centre (Chromium's input protocol, not the
// operating system's pointer).
const tap = async (locator) => {
    const box = await locator.first().boundingBox();
    if (!box) throw new Error('nothing to tap');
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
};
const aria = async () =>
    page.evaluate(() => document.documentElement.innerText + '\n' + [...document.querySelectorAll('[aria-label]')].map((e) => e.getAttribute('aria-label')).join('\n'));

// Everything this browser holds for the origin: the mark, and every record's text.
const stored = () => page.evaluate(async () => {
    const database = await new Promise((done) => {
        const request = indexedDB.open('ochre', 1);
        request.onupgradeneeded = () => request.result.createObjectStore('records');
        request.onsuccess = () => done(request.result);
    });
    const records = await new Promise((done) => {
        const request = database.transaction('records').objectStore('records').getAll();
        request.onsuccess = () => done(request.result);
    });
    database.close();
    return { mark: localStorage.getItem('ochre-cache'), count: records.length, text: records.map((r) => r.text).join('\n') };
});

// A red square as a PNG file.
function redPng(side) {
    const chunk = (type, data) => {
        const body = Buffer.concat([Buffer.from(type), data]);
        const [size, sum] = [Buffer.alloc(4), Buffer.alloc(4)];
        size.writeUInt32BE(data.length);
        sum.writeUInt32BE(crc32(body));
        return Buffer.concat([size, body, sum]);
    };
    const header = Buffer.alloc(13);
    header.writeUInt32BE(side, 0);
    header.writeUInt32BE(side, 4);
    header.set([8, 2, 0, 0, 0], 8);
    const line = Buffer.concat([Buffer.from([0]), Buffer.alloc(side * 3, Buffer.from([220, 30, 30]))]);
    const pixels = deflateSync(Buffer.concat(Array(side).fill(line)));
    return Buffer.concat([Buffer.from('\x89PNG\r\n\x1a\n', 'latin1'), chunk('IHDR', header), chunk('IDAT', pixels), chunk('IEND', Buffer.alloc(0))]);
}

async function repository(dir, file) {
    execFileSync('git', ['init', '-q', '.'], { cwd: dir });
    writeFileSync(join(dir, file), 'fn main() {}\n');
    execFileSync('git', ['add', '.'], { cwd: dir });
    execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', 'commit', '-qm', 'init'], { cwd: dir });
}

async function main() {
    // The repository and the first thread, so the lists have something to show.
    await repository(repo, 'main.rs');

    await startOwner();
    const field = (text, name) => new RegExp(`"${name}": *"([0-9a-f-]{36})"`).exec(text)?.[1];
    const project = field(cli('project', 'create', repo), 'project_id');
    const thread = field(cli('thread', 'launch', '--project', project, '--wait', 'hello'), 'thread_id');
    check('the scratch owner has a project and a thread', project && thread);

    const origin = `http://127.0.0.1:${endpoint().port}`;
    const pairLine = pairLink(origin, 'smoke');
    check('ochre pair made a link for the loopback origin', pairLine?.startsWith(`${origin}/pair#`), pairLine);

    const playwright = await import(pathToFileURL(need('PLAYWRIGHT_MODULE')).href);
    // Two phones of their own (phone.mjs, scroll.mjs). OCHRE_SMOKE_ONLY=phone or =scroll runs nothing else.
    const shellLog = () => {
        const logs = join(home, 'logs', 'terminals');
        if (!existsSync(logs)) return '';
        const files = readdirSync(logs, { recursive: true, withFileTypes: true })
            .filter((entry) => entry.isFile() && !entry.name.endsWith('.tmp'));
        return files.map((entry) => readFileSync(join(entry.parentPath, entry.name), 'utf8')).join('\n');
    };
    const onPhone = () => {
        const launch = (...more) => field(cli('thread', 'launch', '--project', project, ...more, '--wait', 'hello'), 'thread_id');
        return phone({
            playwright, executablePath: chromium_path, args: chromiumArgs, profile: `${profile}-phone`, out, origin,
            link: pairLink(origin, 'phone'), shellLog, stopOwner, startOwner, check, until, sleep,
            threads: { plain: launch(), supervised: launch('--permission-mode', 'supervised'), busy: launch() },
        });
    };
    const onScroll = () => {
        const part = (n) => `## Part ${n}\n\nWords that wrap over more than one line on a phone, with \`code\` and **weight** in them.\n\n- a point\n- another point\n`;
        const long = Array.from({ length: 40 }, (_, n) => part(n + 1)).join('\n');
        return scroll({
            playwright, executablePath: chromium_path, args: chromiumArgs, profile: `${profile}-scroll`, out, origin,
            link: pairLink(origin, 'scroll'), thread: field(cli('thread', 'launch', '--project', project, '--wait', long), 'thread_id'), check, until, sleep,
        });
    };
    if (env('OCHRE_SMOKE_ONLY', '') === 'phone') return onPhone();
    if (env('OCHRE_SMOKE_ONLY', '') === 'scroll') return onScroll();
    context = await playwright.chromium.launchPersistentContext(profile, {
        executablePath: chromium_path,
        headless: true,
        viewport: { width: 1280, height: 800 },
        args: chromiumArgs,
    });
    page = context.pages()[0] ?? (await context.newPage());
    page.on('console', (m) => {
        if (['error', 'warning'].includes(m.type())) problems.console.push(`${m.type()}: ${m.text()}`);
        if (env('OCHRE_SMOKE_VERBOSE', '')) console.log(`      [console ${m.type()}] ${m.text()}`);
    });
    page.on('pageerror', (e) => problems.page.push(String(e)));
    page.on('requestfailed', (r) => problems.failed.push(`${r.url()} ${r.failure()?.errorText}`));
    context.on('request', (r) => addresses.push(r.url()));
    context.on('response', (r) => {
        if (r.status() >= 400) problems.http.push(`${r.status()} ${r.url()}`);
    });

    // Not signed in: the loader says how to pair and starts no app.
    await page.goto(origin + '/');
    await until('the loader text', async () => (await page.textContent('#status').catch(() => '')).includes('Pair this browser'), 20000);
    check('an unpaired browser is told to pair, with no app code started', !(await page.$('canvas')));

    // Pairing redirects to the app.
    await page.goto(pairLine);
    await until('the redirect to /', () => new URL(page.url()).pathname === '/', 20000);
    check('/pair paired and went to /', true);
    await until('the canvas', () => page.$('canvas[data-rune-canvas]'), 120000);
    check('the app mounted its canvas', true);
    await sleep(2000);
    await shot('01-loaded');

    // A remote window never shows the host's first-run welcome; it goes straight to the lists.
    const text = (what) => page.getByText(what, { exact: false });
    const seen = async (what) => (await text(what).count()) > 0;
    await until('the thread list', () => seen('Regenerated Fake Title'), 30000);
    check('the project and its thread are listed from the live replica', await seen('repo'));
    await shot('02-thread-list');
    if (env('OCHRE_SMOKE_DUMP', '')) console.log(await aria());

    // Open the thread: its messages come over a thread subscription.
    await tap(text('Regenerated Fake Title'));
    await until('the first exchange', () => seen('echo: hello'), 30000);
    check('opening a thread shows its messages', true);
    await shot('03-thread');
    if (env('OCHRE_SMOKE_DUMP', '')) console.log('--- thread aria\n' + (await page.locator('[role=button]').evaluateAll((els) => els.map((e) => e.getAttribute('aria-label') || e.textContent))).join(' | '));

    // Hover shows the message actions; Copy runs a timed job (the check mark that goes away) and
    // the browser clipboard. If the page's timer were broken the app would trap here and the
    // next steps would fail.
    const reply = await text('echo: hello').first().boundingBox();
    await page.mouse.move(reply.x + 20, reply.y + 5);
    await sleep(500);
    await page.mouse.click(reply.x + 14, reply.y + reply.height + 25);
    await sleep(400);
    await shot('03b-copied');
    await sleep(2500);
    check('a copy button\'s timed check mark did not break the page', problems.page.length === 0, problems.page.join(' | '));

    // Send a message from the browser; the fake agent answers and the answer streams in.
    const composer = page.getByRole('textbox').last();
    await tap(composer);
    await page.keyboard.type('browser says hi');
    await page.keyboard.press('Enter');
    await until('the streamed answer', () => seen('echo: browser says hi'), 60000);
    check('a message sent from the page got the agent\'s answer back', true);
    await sleep(1000);
    await shot('04-sent');

    // A phone-sized window.
    await page.setViewportSize({ width: 390, height: 844 });
    await sleep(1500);
    await shot('05-phone-size');
    await page.setViewportSize({ width: 1280, height: 800 });
    await sleep(1000);

    // The owner goes away: the page keeps the replica and says so; when it comes back it resumes.
    await stopOwner();
    await until('the offline band', () => seen('Reconnecting'), 60000);
    check('the page shows the connection band while the owner is gone', true);
    check('the replica stays readable meanwhile', await seen('echo: browser says hi'));
    await shot('06-offline');
    await startOwner();
    await until('the band to go', async () => !(await seen('Reconnecting')), 90000);
    check('the band goes away when the owner is back', true);
    check('the thread is still there after the resume', await seen('echo: browser says hi'));
    await shot('07-back');

    // -- files (W10) --------------------------------------------------------------------------
    // A focused composer is a text field of the page's own, not of the mirror: it is found by the
    // button below it.
    const send = async (words) => {
        const box = await page.getByRole('button', { name: 'Attach', exact: true }).first().boundingBox();
        await page.mouse.click(box.x + 200, box.y - 40);
        await page.keyboard.type(words);
        await page.keyboard.press('Enter');
    };
    const said = async () => (await aria()).replace(/\s+/g, ' ');
    // The picker: the page's own file input, answered by the test instead of a dialog.
    await tap(page.getByRole('button', { name: 'Attach', exact: true }));
    // Exact: a loading "changed files…" row in the chat matches the loose search too.
    const filesItem = page.getByText('Files…', { exact: true });
    await until('the attach menu', async () => (await filesItem.count()) > 0, 10000);
    const [chooser] = await Promise.all([
        page.waitForEvent('filechooser', { timeout: 20000 }),
        tap(filesItem),
    ]);
    await chooser.setFiles([
        { name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('picked by hand') },
        { name: 'photo', mimeType: 'application/octet-stream', buffer: redPng(64) },
    ]);
    // Files are chips in the text, which only the page's own field holds; a picture has a tile too.
    const draft = () => page.evaluate(() => [...document.querySelectorAll('textarea,input')].map((e) => e.value).join('|'));
    await until('the picked picture', async () => (await said()).includes('Remove photo'), 20000);
    const picked = await draft();
    check('files from the picker are attached', picked.includes('notes.txt') && picked.includes('photo'), picked);
    // A drop anywhere on the page, with a real browser File.
    await page.evaluate(() => {
        const data = new DataTransfer();
        data.items.add(new File(['dropped on the page'], 'dropped.md', { type: 'text/markdown' }));
        const at = document.querySelector('canvas[data-rune-canvas]');
        for (const type of ['dragover', 'drop']) {
            at.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: data }));
        }
    });
    await until('the dropped file', async () => (await draft()).includes('dropped.md'), 20000);
    check('a file dropped on the page is attached', true);
    await shot('08-attached');
    await send('three files');
    await until('the answer to the files', () => seen('[File: dropped.md] three files'), 60000);
    await sleep(1500);
    const cards = await said();
    check('the sent files show as an image and cards (their sizes: 09-files-sent.png)', cards.includes('Preview photo') && cards.includes('Open notes.txt') && cards.includes('Open dropped.md'));
    await shot('09-files-sent');
    // The cards move when the picture beside them has loaded, and a click could hit another one.
    const notes = page.getByRole('button', { name: 'Open notes.txt' });
    let place = '';
    await until('the cards to stay in place', async () => {
        const before = place;
        place = JSON.stringify(await notes.boundingBox());
        await sleep(400);
        return place === before;
    }, 20000);
    const [download] = await Promise.all([page.waitForEvent('download', { timeout: 20000 }), tap(notes)]);
    const got = [download.suggestedFilename(), readFileSync(await download.path(), 'utf8')];
    check(`a sent file opens as a download, with its own bytes (${got[0]})`, got[1] === 'picked by hand');

    // The mirror has no box for a link inside a paragraph: "photo" is the second word of the bubble under the last card.
    const card = await page.getByRole('button', { name: 'Open dropped.md' }).first().boundingBox();
    const viewer = page.getByRole('dialog');
    await page.mouse.click(card.x + 70, card.y + card.height + 27);
    await until('the full-screen picture', async () => (await viewer.count()) > 0, 20000);
    await page.keyboard.press('Escape');
    await until('the picture to close', async () => (await viewer.count()) === 0, 10000);
    check('a sent picture opens full-screen and Escape closes it', true);

    // -- a short break (W12) --------------------------------------------------------------------
    const mine = async (what) => JSON.stringify(JSON.parse(cli('thread', 'read', thread))).split(`"${what}"`).length - 1;
    await stopOwner();
    await until('the band', () => seen('Reconnecting'), 60000);
    await send('sent in the gap');
    await until('the waiting message', () => seen('Your message will be sent'), 10000);
    check('a message sent during a short break waits', true);
    await shot('10-waiting');
    await startOwner();
    await until('the answer after the break', () => seen('echo: sent in the gap'), 60000);
    await sleep(2000);
    check('it went out once when the host was back', (await mine('sent in the gap')) === 1, String(await mine('sent in the gap')));
    await shot('11-sent-after-break');

    // -- the cache (W11) ------------------------------------------------------------------------
    await until('the thread to be kept', async () => (await stored()).text.includes('echo: sent in the gap'), 60000);
    await until('the static files to be kept', () => page.evaluate(async () => Boolean(navigator.serviceWorker?.controller) && (await caches.keys()).some((name) => name.startsWith('ochre-static-'))), 60000);
    await stopOwner();
    await page.reload();
    await until('the app without its host', () => page.$('canvas[data-rune-canvas]'), 60000);
    await until('the kept lists', () => seen('Regenerated Fake Title'), 30000);
    check('a reload while the owner is stopped shows the kept lists', await seen('repo'));
    await tap(text('Regenerated Fake Title'));
    await until('the kept thread', () => seen('echo: sent in the gap'), 20000);
    await until('the mark of an old copy', () => seen('Showing what was last loaded'), 10000);
    check('and the kept thread, marked as old', true);
    await shot('12-reload-offline');

    // The host stays away: past the wait, the text stays and the person is told.
    await sleep(15500);
    await send('sent too late');
    await until('the refusal', async () => (await said()).includes('Not connected: message not sent'), 10000);
    const typed = await page.evaluate(() => [...document.querySelectorAll('textarea,input')].map((e) => e.value).join('|'));
    check('after a longer outage the message is refused and its text stays', typed.includes('sent too late'), typed);
    await shot('13-not-sent');
    await sleep(1000);
    await startOwner();
    await until('the page to be live again', async () => !(await seen('Showing what was last loaded')), 90000);
    await sleep(2000);
    check('the refused message was not sent behind the person\'s back', (await mine('sent too late')) === 0);
    check('the page resumed from the kept copy', await seen('echo: sent in the gap'));

    // A copy of another build, or a broken one, is dropped without a crash.
    await page.evaluate(async () => {
        const database = await new Promise((done) => { const r = indexedDB.open('ochre', 1); r.onsuccess = () => done(r.result); });
        const records = database.transaction('records', 'readwrite').objectStore('records');
        records.get('kept:shell').onsuccess = (event) => records.put({ ...event.target.result, text: '{"tag":"0.0.old","shell":{}}' }, 'kept:shell');
        await new Promise((done) => { records.transaction.oncomplete = done; });
        database.close();
        // The page would write a good copy again as it leaves: go as a crashed tab would.
        window.addEventListener('pagehide', (event) => event.stopImmediatePropagation(), true);
    });
    await page.reload();
    await until('the lists from the host', () => seen('Regenerated Fake Title'), 60000);
    check('a copy the page cannot read is discarded and the host asked instead', problems.page.length === 0, problems.page.join(' | '));

    // -- the cookie without the page's key -------------------------------------------------------
    // Every port of this machine is sent the cookie; only this origin's pages have the key.
    const key = await page.evaluate(() => localStorage.getItem('ochre-page'));
    const bare = await page.evaluate(async () => {
        const answers = [];
        for (const [method, path] of [['GET', '/api/auth/session'], ['POST', '/api/ws-ticket'], ['POST', '/api/attachments?name=a.txt'], ['GET', '/api/attachments/a.txt']]) {
            const response = await fetch(path, { method, credentials: 'same-origin', body: method === 'POST' ? 'x' : undefined });
            answers.push(response.status);
            // An answer left unread counts as a failed request.
            await response.text();
        }
        return answers;
    });
    check('the cookie alone opens nothing', key?.startsWith('ochp_') && bare.every((status) => status === 401), JSON.stringify(bare));
    const kept = await stored();
    check('the key is in no address and not in the offline copy', !addresses.some((url) => url.includes(key)) && !(kept.text + kept.mark).includes(key), addresses.find((url) => url.includes(key)));
    await page.evaluate(() => localStorage.removeItem('ochre-page'));
    await page.goto(origin + '/');
    await until('the signed-out text', async () => (await page.textContent('#status').catch(() => '')).includes('was signed out'), 30000);
    const keyless = await stored();
    check('a page with the cookie but no key shows and keeps nothing', !(await page.$('canvas')) && keyless.mark === null && keyless.count === 0, JSON.stringify(keyless).slice(0, 200));
    await page.evaluate((value) => localStorage.setItem('ochre-page', value), key);
    await page.goto(origin + '/');
    await until('the lists with the key back', () => seen('Regenerated Fake Title'), 120000);

    // -- a revoked session ----------------------------------------------------------------------
    const revoke = async (label) => {
        const { sessions } = await api('GET', '/api/auth/access');
        const found = sessions.filter((s) => s.label === label);
        for (const session of found) await api('POST', `/api/auth/sessions/${session.id}/revoke`);
        return found.length;
    };
    await tap(text('Regenerated Fake Title'));
    await until('a kept copy', async () => (await stored()).text.includes('echo: '), 60000);
    await page.goto('about:blank');
    check('the session was revoked while the page was closed', (await revoke('smoke')) === 1);
    await page.goto(origin + '/');
    await until('the signed-out text', async () => (await page.textContent('#status').catch(() => '')).includes('was signed out'), 30000);
    let left = await stored();
    check('the next load shows and keeps nothing', !(await page.$('canvas')) && left.mark === null && left.count === 0, JSON.stringify(left).slice(0, 200));
    await shot('14-signed-out');
    await stopOwner();
    await page.reload();
    await until('the unreachable text', async () => (await page.textContent('#status').catch(() => '')).includes('cannot be reached'), 30000);
    check('nor does a load without the host', !(await page.$('canvas')));
    await startOwner();

    // Revoked while the page is open: the screen empties at once.
    await page.goto(pairLink(origin, 'live'));
    await until('the lists', () => seen('Regenerated Fake Title'), 120000);
    await until('a kept copy', async () => (await stored()).text.includes('Regenerated Fake Title'), 60000);
    await revoke('live');
    await until('the signed-out screen', () => seen('This browser was signed out'), 60000);
    left = await stored();
    check('revoking a live page empties its screen and its copy', !(await seen('Regenerated Fake Title')) && left.mark === null && left.count === 0, JSON.stringify(left).slice(0, 200));
    await shot('15-revoked-live');

    // -- two sessions, then two homes, on one origin ----------------------------------------------
    await page.goto(pairLink(origin, 'first'));
    await until('the lists', () => seen('Regenerated Fake Title'), 120000);
    await until('a kept copy', async () => (await stored()).text.includes('Regenerated Fake Title'), 60000);
    // Paired anew, and the host goes away before the app has loaded once as the new session.
    await context.route('**/app/loader.js', async (route) => {
        if (route.request().method() !== 'HEAD') return route.fallback();
        await stopOwner();
        return route.fulfill({ status: 200, body: '' });
    });
    await page.goto(pairLink(origin, 'second'));
    await until('the unreachable text', async () => (await page.textContent('#status').catch(() => '')).includes('cannot be reached'), 60000);
    check('a new session is never shown the copy of the one before', !(await page.$('canvas')));
    await context.unroute('**/app/loader.js');
    await startOwner();
    await until('the lists', () => seen('Regenerated Fake Title'), 120000);
    await until('a kept copy', async () => (await stored()).text.includes('Regenerated Fake Title'), 60000);

    // Closed first, so the page cannot notice the change itself.
    await page.goto('about:blank');
    await stopOwner();
    await repository(otherRepo, 'lab.rs');
    await startOwner(otherHome);
    const lab = field(cli('project', 'create', otherRepo), 'project_id');
    cli('thread', 'launch', '--project', lab, '--wait', 'lab notes');
    await page.goto(origin + '/');
    await until('the other home to refuse', async () => (await page.textContent('#status').catch(() => '')).includes('signed out'), 30000);
    left = await stored();
    check('another home on the same address clears the copy of the first', left.count === 0 && left.mark === null, JSON.stringify(left).slice(0, 200));
    await page.goto(pairLink(origin, 'lab'));
    await until('the other home\'s project', () => seen('secret-lab'), 120000);
    check('and never shows its threads', (await page.getByText('repo', { exact: true }).count()) === 0);
    await until('its copy', async () => (await stored()).text.includes('secret-lab'), 60000);
    check('the copy is the second home\'s alone', !(await stored()).text.includes(thread));
    await shot('16-other-home');
    await page.goto('about:blank');
    await stopOwner();
    await startOwner(home);
    await page.goto(origin + '/');
    await until('the first home to refuse', async () => (await page.textContent('#status').catch(() => '')).includes('signed out'), 30000);
    check('the first home, back again, does not show the second\'s', !(await aria()).includes('secret-lab') && (await stored()).count === 0);

    // Signing out from the page itself.
    await page.goto(pairLink(origin, 'leaver'));
    await until('the lists', () => seen('Regenerated Fake Title'), 120000);
    await until('a kept copy', async () => (await stored()).text.includes('Regenerated Fake Title'), 60000);
    await tap(page.getByRole('button', { name: 'Settings' }));
    await until('Settings', () => seen('Sharing & access'), 20000);
    await tap(text('Sharing & access'));
    await until('Sign out', async () => (await page.getByRole('button', { name: 'Sign out' }).count()) > 0, 20000);
    await shot('17-sign-out');
    await tap(page.getByRole('button', { name: 'Sign out' }));
    await until('the pairing text', async () => (await page.textContent('#status').catch(() => '')).includes('Pair this browser'), 30000);
    left = await stored();
    const { sessions } = await api('GET', '/api/auth/access');
    check('signing out ends the session and deletes the copy', !(await page.evaluate(() => localStorage.getItem('ochre-page'))) && left.count === 0 && left.mark === null && !sessions.some((s) => s.label === 'leaver'), JSON.stringify(left).slice(0, 200));

    await onPhone();
    await onScroll();

    // Nothing else went wrong on the way: the only expected noise is the deliberate unpaired
    // visit (a 401), the pair page navigating away from the loader, and the owner's absence.
    const expected = [/status of 401/, /401 http/, /sw\.js/, /\/api\/auth\/(session|sign-out)( net::ERR_ABORTED)?$/, /\/app\/loader\.js net::ERR_ABORTED/, /ERR_CONNECTION_REFUSED/, /ERR_CONNECTION_RESET/, /ERR_EMPTY_RESPONSE/, /\/api\/ws-ticket net::/, /\/rpc\?ticket=/,
        // Headless Chromium has no GPU: rune says that it draws on the CPU, and which effects that leaves out.
        /web CPU canvas degraded GPU-only feature/, /No available adapters/, /rune: the page draws on the CPU/];
    const unexpected = Object.values(problems)
        .flat()
        .filter((line) => !expected.some((pattern) => pattern.test(line)));
    check('no unexpected console errors, page errors or failed requests', unexpected.length === 0, unexpected.slice(0, 5).join(' | '));

    return { origin, thread };
}

let exitCode = 0;
try {
    await main();
} catch (error) {
    check('the run completed', false, String(error?.stack ?? error));
} finally {
    if (page) {
        for (const [kind, list] of Object.entries(problems)) {
            if (list.length) console.log(`      ${kind}:\n        ${[...new Set(list)].slice(0, 12).join('\n        ')}`);
        }
        await shot('99-final').catch(() => {});
    }
    await context?.close().catch(() => {});
    await stopOwner();
    exitCode = results.every((r) => r.ok) ? 0 : 1;
    console.log(`${results.filter((r) => r.ok).length}/${results.length} checks passed`);
    if (!keep) for (const dir of [profile, `${profile}-phone`, `${profile}-scroll`]) rmSync(dir, { recursive: true, force: true });
}
process.exit(exitCode);
