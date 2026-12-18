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
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const env = (name, fallback) => process.env[name] ?? fallback;
const need = (name) => {
    const value = process.env[name];
    if (!value) throw new Error(`${name} is not set`);
    return value;
};

const run = resolve(env('OCHRE_SMOKE_RUN', 'D:/ochre-run-web'));
const exe = resolve(need('OCHRE_SMOKE_EXE'));
const bin = resolve(env('OCHRE_SMOKE_BIN', join(exe, '..')));
const webDir = resolve(need('OCHRE_SMOKE_WEB'));
const out = resolve(env('OCHRE_SMOKE_OUT', join(run, 'out')));
const profile = resolve(env('OCHRE_SMOKE_PROFILE', join(run, 'profile')));
const chromium_path = need('CHROMIUM_PATH');
const keep = env('OCHRE_SMOKE_KEEP', '') !== '';

const home = join(run, 'home');
const repo = join(run, 'repo');
const iso = join(run, 'iso');
mkdirSync(out, { recursive: true });
for (const dir of ['iso/home', 'iso/appdata', 'iso/localappdata', 'iso/xdg/data', 'iso/xdg/config', 'iso/xdg/cache', 'iso/xdg/state', 'home', 'repo']) {
    mkdirSync(join(run, dir), { recursive: true });
}

const fake = (name) => join(bin, `ochre-fake-${name}.exe`);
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
    USERPROFILE: join(iso, 'home'),
    HOME: join(iso, 'home'),
    APPDATA: join(iso, 'appdata'),
    LOCALAPPDATA: join(iso, 'localappdata'),
    XDG_DATA_HOME: join(iso, 'xdg/data'),
    XDG_CONFIG_HOME: join(iso, 'xdg/config'),
    XDG_CACHE_HOME: join(iso, 'xdg/cache'),
    XDG_STATE_HOME: join(iso, 'xdg/state'),
    PATH: [bin, 'C:/Windows/system32', 'C:/Windows', 'C:/Program Files/Git/cmd', 'C:/Program Files/Git/usr/bin'].join(';'),
};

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
const endpointFile = join(home, 'endpoint.json');
const endpoint = () => JSON.parse(readFileSync(endpointFile, 'utf8'));
const cli = (...args) => execFileSync(exe, args, { env: ownerEnv, cwd: run, encoding: 'utf8', timeout: 120000 });

// A restarted owner listens on the port it had, as a service or a Serve route would: the page's
// origin is that port.
let port = 0;
async function startOwner() {
    rmSync(endpointFile, { force: true });
    owner = spawn(exe, ['serve', '--port', String(port), '--web-dir', webDir], { env: ownerEnv, cwd: run, stdio: 'ignore' });
    await until('the owner to publish its endpoint', () => existsSync(endpointFile));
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
    rmSync(endpointFile, { force: true });
}

// -- the page ------------------------------------------------------------------------------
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

async function main() {
    // The repository and the first thread, so the lists have something to show.
    execFileSync('git', ['init', '-q', '.'], { cwd: repo });
    writeFileSync(join(repo, 'main.rs'), 'fn main() {}\n');
    execFileSync('git', ['add', '.'], { cwd: repo });
    execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@t', 'commit', '-qm', 'init'], { cwd: repo });

    await startOwner();
    const field = (text, name) => new RegExp(`"${name}": *"([0-9a-f-]{36})"`).exec(text)?.[1];
    const project = field(cli('project', 'create', repo), 'project_id');
    const thread = field(cli('thread', 'launch', '--project', project, '--wait', 'hello'), 'thread_id');
    check('the scratch owner has a project and a thread', project && thread);

    const origin = `http://127.0.0.1:${endpoint().port}`;
    const pairLine = cli('pair', '--url', origin, '--label', 'smoke').split(/\s+/).find((word) => word.includes('/pair#'));
    check('ochre pair made a link for the loopback origin', pairLine?.startsWith(`${origin}/pair#`), pairLine);

    const playwright = await import(pathToFileURL(need('PLAYWRIGHT_MODULE')).href);
    context = await playwright.chromium.launchPersistentContext(profile, {
        executablePath: chromium_path,
        headless: true,
        viewport: { width: 1280, height: 800 },
        args: [
            '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1',
            '--enable-unsafe-swiftshader',
            '--ignore-gpu-blocklist',
            '--no-first-run',
            '--disable-background-networking',
        ],
    });
    page = context.pages()[0] ?? (await context.newPage());
    page.on('console', (m) => {
        if (['error', 'warning'].includes(m.type())) problems.console.push(`${m.type()}: ${m.text()}`);
        if (env('OCHRE_SMOKE_VERBOSE', '')) console.log(`      [console ${m.type()}] ${m.text()}`);
    });
    page.on('pageerror', (e) => problems.page.push(String(e)));
    page.on('requestfailed', (r) => problems.failed.push(`${r.url()} ${r.failure()?.errorText}`));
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

    // Nothing else went wrong on the way: the only expected noise is the deliberate unpaired
    // visit (a 401), the pair page navigating away from the loader, and the owner's absence.
    const expected = [/status of 401/, /\/api\/auth\/session( net::ERR_ABORTED)?$/, /\/app\/loader\.js net::ERR_ABORTED/, /ERR_CONNECTION_REFUSED/, /ERR_CONNECTION_RESET/, /ERR_EMPTY_RESPONSE/, /\/api\/ws-ticket net::/, /\/rpc\?ticket=/];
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
    if (!keep) rmSync(profile, { recursive: true, force: true });
}
process.exit(exitCode);
