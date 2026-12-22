// The browser client's loader: what runs before any app code. It checks that this page may talk
// to the host, then starts the wasm. Kept as a file (not inline) so the page's CSP can forbid
// inline script.
const status = document.querySelector('#status');
const say = (text) => { status.textContent = text; };

const loopback = (host) => host === 'localhost' || host === '[::1]' || /^127\./.test(host);

async function main() {
    // Over plain HTTP from another machine every thread would cross the network in the clear:
    // the host must have been told that is fine (`ochre auth insecure on`).
    if (location.protocol === 'http:' && !loopback(location.hostname)) {
        const environment = await (await fetch('/.well-known/ochre/environment')).json();
        if (!environment.allow_insecure) {
            say('This page came over plain HTTP from another machine. Open it over HTTPS (Tailscale Serve or a tunnel; see Settings > Network), or run "ochre auth insecure on" on the host to allow plain HTTP on a trusted network.');
            return;
        }
    }
    // The cookie counts only with the key /pair left for this origin's pages.
    const key = localStorage.getItem('ochre-page') ?? '';
    const session = await fetch('/api/auth/session', { credentials: 'same-origin', headers: { 'x-ochre-page': key } });
    if (session.status === 401) {
        say('Pair this browser: create a pairing link in Ochre (Settings > Authorized clients) and open it here.');
        return;
    }
    const { default: init } = await import('./app.js');
    await init();
    status.remove();
}

main().catch((error) => {
    say(String(error));
    console.error(error);
});
