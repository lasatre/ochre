// The smoke run's phone: a second Chromium at a phone's size whose pointer is a finger. Touches go
// to the renderer through the DevTools protocol, never through the machine's own input.
import { join } from 'node:path';

const WIDTH = 390;
const HEIGHT = 844;
/** What a soft keyboard takes; Chromium has none, so the page is told as a phone's tells it. */
const KEYBOARD = 336;

export async function phone({ playwright, executablePath, args, profile, out, origin, link, threads, shellLog, stopOwner, startOwner, check, until, sleep }) {
    const context = await playwright.chromium.launchPersistentContext(profile, {
        executablePath,
        headless: true,
        viewport: { width: WIDTH, height: HEIGHT },
        deviceScaleFactor: 2,
        isMobile: true,
        hasTouch: true,
        args,
    });
    const page = context.pages()[0] ?? (await context.newPage());
    const errors = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
    const shot = async (name) => {
        const file = join(out, `phone-${name}.png`);
        await page.screenshot({ path: file });
        console.log(`      screenshot ${file}`);
    };
    const cdp = await context.newCDPSession(page);
    const touch = (type, x, y) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x, y, id: 1 }] });
    // A finger from one point to another, slow enough not to be a fling.
    const drag = async (from, to, steps = 12) => {
        await touch('touchStart', ...from);
        for (let i = 1; i <= steps; i++) {
            await touch('touchMove', from[0] + ((to[0] - from[0]) * i) / steps, from[1] + ((to[1] - from[1]) * i) / steps);
            await sleep(16);
        }
        await sleep(60);
        await touch('touchEnd');
        await sleep(500);
    };
    const tapAt = async (x, y) => {
        await touch('touchStart', x, y);
        await sleep(40);
        await touch('touchEnd');
        await sleep(400);
    };
    const box = async (locator, what) => (await until(what ?? String(locator), () => locator.first().boundingBox().catch(() => null), 20000));
    const tap = async (locator, what) => {
        const b = await box(locator, what);
        await tapAt(b.x + b.width / 2, b.y + b.height / 2);
        return b;
    };
    const button = (name, exact = true) => page.getByRole('button', { name, exact });
    const tab = (name) => page.getByRole('tab', { name, exact: true });
    const text = (what) => page.getByText(what, { exact: false });
    const seen = async (what) => (await text(what).count()) > 0;
    const hash = () => page.evaluate(() => location.hash);
    const atHome = async () => (await tab('Chats').count()) > 0 && (await button('Back').count()) === 0;
    const rows = () => page.locator('[role=button]').filter({ hasText: 'Regenerated Fake Title' });
    try {
        await page.goto(link);
        await until('the home screen', atHome, 120000);
        await until('the threads', () => seen('Regenerated Fake Title'), 30000);
        check('phone: the thread list is the home screen, with tabs under it', true);
        await shot('01-list');

        // -- Back -------------------------------------------------------------------------------
        await page.goto(`${origin}/#/thread/${threads.plain}`);
        await page.reload();
        await until('the linked thread', () => seen('echo: hello'), 60000);
        check('phone: a link opens its thread', (await hash()) === `#/thread/${threads.plain}`, await hash());
        await shot('02-thread');
        await tap(button('Toggle right panel'));
        await until('the launcher', () => seen('Open a surface'), 10000);
        await page.goBack();
        await until('the chat', async () => !(await seen('Open a surface')), 10000);
        check('phone: the browser\'s Back leaves a panel for the chat', await seen('echo: hello'));
        await page.goBack();
        await until('the list', atHome, 10000);
        check('phone: and the chat for the list', (await hash()) === '#/', await hash());
        await tap(button('Command palette'));
        await until('the palette', () => page.getByRole('dialog').count(), 10000);
        await page.goBack();
        await until('the palette to close', async () => !(await page.getByRole('dialog').count()), 10000);
        check('phone: Back closes a dialog and stays on its screen', await atHome());
        await tap(tab('Settings'));
        await until('the settings list', () => seen('Appearance'), 20000);
        await tap(tab('Appearance'));
        await until('a section', () => seen('Color scheme'), 20000);
        await shot('03-settings');
        await tap(button('Back'));
        await until('the settings list again', async () => !(await seen('Color scheme')), 10000);
        await tap(tab('Chats'));
        await until('the list', atHome, 10000);
        check('phone: the app\'s own Back and tabs keep the browser\'s history in step', (await hash()) === '#/', await hash());

        // -- swipes -----------------------------------------------------------------------------
        const row = async () => box(page.getByText('Regenerated Fake Title').first(), 'a row');
        let r = await row();
        const count = await text('Regenerated Fake Title').count();
        const y = r.y + r.height / 2;
        await drag([200, y], [195, y + 160]);
        check('phone: a finger down the list scrolls, and opens or settles nothing', (await atHome()) && (await text('Regenerated Fake Title').count()) === count);
        await drag([300, y], [180, y], 40);
        await until('the swipe\'s buttons', () => button('Snooze', false).count(), 5000);
        check('phone: a short swipe shows its buttons and settles nothing', (await button('Undo').count()) === 0);
        await shot('04-swipe');
        r = await row();
        await tapAt(60, y);
        await until('the swipe\'s buttons to close', async () => (await button('Snooze', false).count()) === 0, 5000);
        check('phone: a tap closes them again', await atHome());
        await drag([370, y], [60, y], 20);
        await until('the undo notice', () => button('Undo').count(), 5000);
        check('phone: a full swipe settles the thread and offers Undo', true);
        await shot('05-undo');
        await tap(button('Undo'));
        await until('the thread back', async () => (await button('Undo').count()) === 0 && (await text('Regenerated Fake Title').count()) === count, 10000);
        check('phone: Undo brings it back', true);

        // -- a message, a running reply, Stop ------------------------------------------------------
        const field = async () => {
            const b = await box(button('Attach'), 'the composer');
            await tapAt(b.x + 150, b.y - 28);
        };
        const open = async (id) => {
            await page.evaluate((to) => { location.hash = `#/thread/${to}`; }, id);
            await until('the thread', async () => (await button('Attach').count()) > 0 && (await hash()).endsWith(id), 20000);
            await sleep(500);
        };
        await open(threads.busy);
        await field();
        await page.keyboard.type('stream:400:60');
        await sleep(200);
        await tap(button('Send message'));
        await until('Stop', () => button('Stop generation').count(), 20000);
        await sleep(2500);
        await shot('06-streaming');
        const stop = await box(button('Stop generation'));
        check('phone: Stop is a finger wide and under the thumb', stop.width >= 44 && stop.height >= 44 && stop.y > HEIGHT / 2, JSON.stringify(stop));
        await tap(button('Stop generation'));
        await until('the run to stop', async () => (await button('Stop generation').count()) === 0 && (await button('Stopping').count()) === 0, 30000);
        check('phone: a tap on Stop stops the run', true);

        // -- the keyboard ------------------------------------------------------------------------
        await field();
        const before = await box(button('Attach'));
        await page.evaluate((keyboard) => {
            Object.defineProperty(window.visualViewport, 'height', { configurable: true, get: () => innerHeight - keyboard });
            window.visualViewport.dispatchEvent(new Event('resize'));
        }, KEYBOARD);
        await sleep(800);
        const lifted = await box(button('Attach'));
        check('phone: the composer stands above the keyboard', lifted.y + lifted.height <= HEIGHT - KEYBOARD && before.y > HEIGHT - KEYBOARD, JSON.stringify([before, lifted]));
        await shot('07-keyboard');
        await page.evaluate(() => {
            delete window.visualViewport.height;
            window.visualViewport.dispatchEvent(new Event('resize'));
        });
        await until('the composer to go down', async () => Math.abs((await box(button('Attach'))).y - before.y) < 2, 5000);
        check('phone: and goes back down with it', true);
        const typing = () => page.evaluate(() => ['TEXTAREA', 'INPUT'].includes(document.activeElement?.tagName));
        await drag([200, 300], [205, 460]);
        await sleep(300);
        check('phone: a scroll after the keyboard was put away does not bring it back', !(await typing()));
        await field();
        check('phone: a tap on the message box does', await typing());

        // -- an approval --------------------------------------------------------------------------
        await open(threads.supervised);
        await field();
        await page.keyboard.type('write:phone.txt=two');
        await sleep(200);
        await tap(button('Send message'));
        await until('the approval', () => button('Allow').count(), 30000);
        await shot('08-approval');
        const allow = await box(button('Allow'));
        check('phone: Allow is under the thumb', allow.height >= 44 && allow.y > HEIGHT / 2, JSON.stringify(allow));
        await tap(button('Allow'));
        await until('the approval to be answered', async () => (await button('Allow').count()) === 0, 20000);
        await until('the changed file', () => seen('phone.txt'), 30000);
        check('phone: a tap on Allow answers it', true);
        await tap(button('Open diff', false));
        await until('the diff', () => seen('phone.txt'), 20000);
        await sleep(1500);
        await shot('09-diff');
        await page.goBack();
        await until('the chat again', () => button('Attach').count(), 10000);

        // -- the terminal ---------------------------------------------------------------------------
        await tap(button('Toggle right panel'));
        if (!(await seen('Open a surface'))) await tap(button('Add panel surface'));
        await tap(page.getByRole('menuitem', { name: 'Terminal' }).or(button('Terminal')), 'the terminal\'s button');
        await until('the keys row', () => button('Ctrl+C').count(), 20000);
        const line = await box(page.getByRole('textbox', { name: 'Type a command' }), 'the line');
        await tapAt(line.x + 40, line.y + line.height / 2);
        await page.keyboard.type('hello phone');
        await sleep(200);
        await tap(page.getByRole('button', { name: 'Send', exact: true }));
        // The mirror holds no terminal text; the host's own log of the shell does.
        await until('the shell to answer', () => shellLog().includes('ran: hello phone'), 15000);
        check('phone: a line typed under the terminal reaches the shell', true);
        await sleep(500);
        await shot('10-terminal');

        // -- the host goes away -----------------------------------------------------------------------
        await open(threads.plain);
        await stopOwner();
        await until('the notice', () => seen('Reconnecting'), 60000);
        const notice = await box(button('Retry now'), 'the notice\'s button');
        const words = await box(text('echo: hello'), 'the kept messages');
        await shot('11-offline');
        check('phone: without its host the thread stays readable under a notice', notice.y + notice.height <= words.y && notice.y < 160, JSON.stringify([notice, words]));
        await startOwner();
        await until('the notice to go', async () => !(await seen('Reconnecting')), 90000);
        check('phone: the notice goes when the host is back', true);

        // -- installing it ----------------------------------------------------------------------------
        const manifest = await cdp.send('Page.getAppManifest');
        const broken = (await cdp.send('Page.getInstallabilityErrors')).installabilityErrors ?? [];
        check('phone: the page can be installed as an app', manifest.errors.length === 0 && manifest.url.endsWith('/app/manifest.webmanifest') && broken.filter((e) => e.errorId !== 'in-incognito').length === 0, JSON.stringify([manifest.errors, broken]));
        const noise = errors.filter((line) => !/401|ERR_CONNECTION|ERR_EMPTY_RESPONSE|WebSocket connection/.test(line));
        check('phone: no errors on the way', noise.length === 0, noise.slice(0, 3).join(' | '));
    } catch (error) {
        await shot('99-failed').catch(() => {});
        check('phone: the run completed', false, String(error?.stack ?? error));
    } finally {
        await context.close().catch(() => {});
    }
}
