// The browser client's loader: what runs before any app code. It checks that this page may talk
// to the host, decides whether what this browser kept may be shown, then starts the wasm. Kept as
// a file (not inline) so the page's CSP can forbid inline script.
import * as store from './store.js?v=__BUILD__';

const BUILD = '__BUILD__';
const status = document.querySelector('#status');
const say = (text) => { status.textContent = text; };
const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

const loopback = (host) => host === 'localhost' || host === '[::1]' || /^127\./.test(host);

/**
 * While the page draws on the CPU, rune scrolls by drawing its canvas onto itself and uploads only
 * the tiles that changed besides. Where a browser drops that copy without an error, slices of old
 * rows stay on the screen. The rows are moved in the `ImageData` rune uploads from instead (it
 * holds the whole last frame) and put from there, so nothing is read back from the canvas.
 */
function scrollFromMemory() {
    const context = CanvasRenderingContext2D.prototype;
    const { createImageData, drawImage } = context;
    const frames = new WeakMap();
    context.createImageData = function (...args) {
        const image = createImageData.apply(this, args);
        if (this.canvas.hasAttribute?.('data-rune-cpu')) frames.set(this, image);
        return image;
    };
    context.drawImage = function (source, ...args) {
        const image = source === this.canvas ? frames.get(this) : undefined;
        if (!image || args.length !== 8) return drawImage.call(this, source, ...args);
        const [sx, sy, width, height, dx, dy] = args;
        const row = image.width * 4;
        // Towards the side the rows come from, so none is overwritten before it is read.
        for (let i = 0; i < height; i++) {
            const y = dy > sy ? height - 1 - i : i;
            const from = (sy + y) * row + sx * 4;
            image.data.copyWithin((dy + y) * row + dx * 4, from, from + width * 4);
        }
        this.putImageData(image, 0, 0, dx, dy, width, height);
    };
}

/**
 * Without a GPU every pixel is the CPU's work: past two for each CSS pixel they cost more than
 * they show. rune asks for the ratio as it starts, so this comes first.
 */
function limitPixels() {
    if (navigator.gpu || devicePixelRatio <= 2) return;
    const gl = document.createElement('canvas').getContext('webgl2');
    if (gl) {
        gl.getExtension('WEBGL_lose_context')?.loseContext();
        return;
    }
    const { get } = Object.getOwnPropertyDescriptor(globalThis, 'devicePixelRatio') ?? {};
    if (get) Object.defineProperty(globalThis, 'devicePixelRatio', { configurable: true, get: () => Math.min(get.call(globalThis), 2) });
}

/**
 * Who this browser is to the host: `{home, session}`, 'refused' when the host does not know it,
 * or null when no answer came (the host, its network or a proxy's upstream is down).
 */
async function who() {
    let response;
    let key = '';
    try {
        key = localStorage.getItem('ochre-page') ?? '';
    } catch { /* no storage: this browser cannot stay paired */ }
    try {
        // The cookie counts only with the key /pair left for this origin's pages.
        response = await fetch('/api/auth/session', {
            credentials: 'same-origin',
            headers: { 'x-ochre-page': key },
            cache: 'no-store',
            signal: AbortSignal.timeout(6000),
        });
    } catch {
        return null;
    }
    if (response.status === 401 || response.status === 403) return 'refused';
    if (!response.ok) return null;
    try {
        const session = await response.json();
        return { home: session.home_id, session: session.session_id ?? 'owner', opening: session.opening };
    } catch {
        return null;
    }
}

/**
 * The app would not load. When the host was updated after this page was, the page asks for files
 * that are gone: it loads again once, without what the service worker kept of the old build.
 */
async function replaced(error) {
    const tried = 'ochre-reloaded';
    if (sessionStorage.getItem(tried) === BUILD) throw error;
    sessionStorage.setItem(tried, BUILD);
    const names = (await globalThis.caches?.keys()) ?? [];
    await Promise.all(names.filter((name) => name.startsWith('ochre-static-')).map((name) => caches.delete(name)));
    location.reload();
    return new Promise(() => {});
}

async function main() {
    // Over plain HTTP from another machine every thread would cross the network in the clear:
    // the host must have been told that is fine (`ochre auth insecure on`).
    if (location.protocol === 'http:' && !loopback(location.hostname)) {
        const environment = await (await fetch('/.well-known/ochre/environment')).json();
        if (!environment.allow_insecure) {
            say('This page came over plain HTTP from another machine. Open it over HTTPS (Tailscale Serve or a tunnel; see Settings > Sharing & access), or run "ochre auth insecure on" on the host to allow plain HTTP on a trusted network.');
            return;
        }
    }
    let me = await who();
    // Nothing of an earlier visit to show: wait for the host.
    while (me === null && !store.owner()) {
        say('Ochre cannot be reached. Trying again...');
        await sleep(3000);
        me = await who();
    }
    if (me === 'refused') {
        const before = store.owner();
        await store.clear();
        say(before
            ? 'This browser was signed out. To use Ochre here again, create a pairing link in Ochre (Settings > Sharing & access) and open it in this browser.'
            : 'Pair this browser: create a pairing link in Ochre (Settings > Sharing & access) and open it here.');
        return;
    }
    if (me) {
        const before = store.owner();
        if (!before || before.home !== me.home || before.session !== me.session) await store.clear();
        store.claim(me.home, me.session);
    } else {
        // The host is away: the last session it accepted here may see its own copy.
        const { home, session } = store.owner();
        me = { home, session };
    }
    // Keeps the static files, so a reload works while the host is away (HTTPS or localhost only).
    navigator.serviceWorker?.register('/app/sw.js', { scope: '/' }).catch(() => {});
    const [app, kept] = await Promise.all([
        import('./app.js?v=__BUILD__').then(async (app) => {
            await app.default();
            return app;
        }).catch(replaced),
        store.load(me),
    ]);
    scrollFromMemory();
    limitPixels();
    // The desktop's look, so the first frame has it on a first visit too.
    app.run(BUILD, me.home, me.session, kept, store, me.opening ? JSON.stringify(me.opening) : undefined);
    status.remove();
}

main().catch((error) => {
    say(String(error));
    console.error(error);
});
