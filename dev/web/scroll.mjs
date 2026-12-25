// The smoke run's page without a GPU: a phone whose browser blocks WebGL, and drops a canvas
// copied onto itself without an error. Scrolling must leave no stale pixels all the same: what is
// on the screen is compared with the same place painted whole.
import { join } from 'node:path';

const WIDTH = 412;
const HEIGHT = 915;

/** How many pixels of two PNG screenshots differ. The page compares them: it can decode them. */
const differing = (page, a, b) => page.evaluate(async (files) => {
    const [one, two] = await Promise.all(files.map(async (file) => {
        const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${file}`)).blob());
        const context = new OffscreenCanvas(image.width, image.height).getContext('2d');
        context.drawImage(image, 0, 0);
        return new Uint32Array(context.getImageData(0, 0, image.width, image.height).data.buffer);
    }));
    return one.length === two.length ? one.reduce((sum, pixel, at) => sum + (pixel !== two[at]), 0) : -1;
}, [a.toString('base64'), b.toString('base64')]);

export async function scroll({ playwright, executablePath, args, profile, out, origin, link, thread, check, until, sleep }) {
    const context = await playwright.chromium.launchPersistentContext(profile, {
        executablePath,
        headless: true,
        viewport: { width: WIDTH, height: HEIGHT },
        deviceScaleFactor: 2.625,
        isMobile: true,
        hasTouch: true,
        // The comparison reads pictures through `data:`, which the page's own policy refuses.
        bypassCSP: true,
        args: [...args, '--disable-3d-apis'],
    });
    await context.addInitScript(() => {
        delete Navigator.prototype.gpu;
        globalThis.selfCopies = 0;
        const { drawImage } = CanvasRenderingContext2D.prototype;
        CanvasRenderingContext2D.prototype.drawImage = function (source, ...rest) {
            if (source === this.canvas) globalThis.selfCopies += 1;
            else drawImage.call(this, source, ...rest);
        };
    });
    const page = context.pages()[0] ?? (await context.newPage());
    // Said only when the run fails: a crashed page shows no more than "unreachable".
    const errors = [];
    page.on('console', (m) => { if (m.type() === 'error') errors.push(m.text()); });
    page.on('pageerror', (e) => errors.push(String(e)));
    const cdp = await context.newCDPSession(page);
    const touch = (type, y) => cdp.send('Input.dispatchTouchEvent', { type, touchPoints: type === 'touchEnd' ? [] : [{ x: 200, y, id: 1 }] });
    // The finger leaves while it moves, so the page goes on by its own momentum.
    const flick = async (from, to) => {
        await touch('touchStart', from);
        for (let i = 1; i <= 8; i++) {
            await touch('touchMove', from + ((to - from) * i) / 8);
            await sleep(12);
        }
        await touch('touchEnd');
        await sleep(500);
    };
    const seen = async (what) => (await page.getByText(what, { exact: false }).count()) > 0;
    const hint = async () => (await page.getByRole('status', { name: 'Ochre can run faster here' }).count()) > 0;
    const compare = async (what) => {
        // The chat coasts to a stop, then the scroll bar fades out.
        await sleep(6000);
        // A busy computer takes longer: go on once two looks in a row are the same.
        for (let before = null, tries = 0; tries < 20; tries++) {
            const now = await page.screenshot();
            if (before?.equals(now)) break;
            before = now;
            await sleep(1000);
        }
        const scrolled = await page.screenshot({ path: join(out, `scroll-${what}.png`) });
        // Another size clears the canvas and paints everything.
        await page.setViewportSize({ width: WIDTH, height: HEIGHT + 1 });
        await sleep(500);
        await page.setViewportSize({ width: WIDTH, height: HEIGHT });
        await sleep(3000);
        const whole = await page.screenshot({ path: join(out, `scroll-${what}-whole.png`) });
        const count = await differing(page, scrolled, whole);
        check(`no GPU: scrolling the ${what} leaves no stale pixels`, count === 0, `${count} pixels`);
    };
    try {
        await page.goto(link);
        await until('the lists', () => seen('Regenerated Fake Title'), 120000);
        await until('the hint', hint, 20000);
        check('no GPU: a browser that blocks WebGL is told once that allowing it helps', true);
        await until('the hint to go', async () => !(await hint()), 30000);
        await page.goto(`${origin}/#/thread/${thread}`);
        await page.reload();
        await until('the long thread', () => seen('Part 40'), 60000);
        await sleep(2500);
        check('no GPU: and not again on the next visit', !(await hint()));
        for (const [from, to] of [[300, 650], [300, 600], [350, 700], [600, 450]]) await flick(from, to);
        await compare('chat');
        // Up, then down into the end of the chat, where the last step is cut short.
        for (const [from, to] of [[300, 700], [300, 700], [700, 250], [700, 200], [700, 200], [700, 200]]) await flick(from, to);
        await compare('chat to its end');
        check('no GPU: the page does not count on a canvas copied onto itself', (await page.evaluate(() => globalThis.selfCopies)) === 0);
    } catch (error) {
        await page.screenshot({ path: join(out, 'scroll-99-failed.png') }).catch(() => {});
        check('no GPU: the run completed', false, [String(error?.stack ?? error), ...errors].join('\n'));
    } finally {
        await context.close().catch(() => {});
    }
}
