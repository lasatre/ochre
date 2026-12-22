// The browser client's service worker: keeps the static files of one build, so the page loads
// while its host is away. It never touches /api, /rpc or /pair, and holds nothing of a person's.
const BUILD = '__BUILD__';
const CACHE = `ochre-static-${BUILD}`;
const FILES = __FILES__;
// A sleeping host answers nothing at all; do not make the person wait for the browser's timeout.
const PATIENCE_MS = 4000;

self.addEventListener('install', (event) => {
    event.waitUntil(
        caches.open(CACHE)
            .then((cache) => cache.addAll(FILES.map((path) => new Request(path, { cache: 'reload' }))))
            .then(() => self.skipWaiting()),
    );
});

self.addEventListener('activate', (event) => {
    event.waitUntil(
        caches.keys()
            .then((names) => Promise.all(names
                .filter((name) => name.startsWith('ochre-static-') && name !== CACHE)
                .map((name) => caches.delete(name))))
            .then(() => self.clients.claim()),
    );
});

async function networkFirst(request, path) {
    try {
        const response = await fetch(request, { signal: AbortSignal.timeout(PATIENCE_MS) });
        if (response.status < 500) return response;
        return (await caches.match(path, { cacheName: CACHE })) ?? response;
    } catch (error) {
        const kept = await caches.match(path, { cacheName: CACHE });
        if (kept) return kept;
        throw error;
    }
}

self.addEventListener('fetch', (event) => {
    const { request } = event;
    const url = new URL(request.url);
    if (request.method !== 'GET' || url.origin !== location.origin) return;
    if (url.pathname === '/' || url.pathname === '/index.html') {
        event.respondWith(networkFirst(request, '/'));
    } else if (url.pathname.startsWith('/app/') && url.pathname !== '/app/sw.js') {
        const named = url.pathname + url.search;
        // A name that carries this build is this build's file for good.
        if (named.includes(BUILD) || /\/app_bg\.[0-9a-f]{12}\.wasm$/.test(url.pathname)) {
            event.respondWith(caches.match(named, { cacheName: CACHE }).then((kept) => kept ?? fetch(request)));
        } else {
            event.respondWith(networkFirst(request, url.pathname));
        }
    }
});
