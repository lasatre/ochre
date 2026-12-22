// The pairing page's script, a file of its own so the page's CSP can forbid inline script.
(async () => {
  const out = document.getElementById("out");
  const secret = location.hash.slice(1);
  // Over plain HTTP from another machine the host refuses the link unless its owner allowed that:
  // ask before the secret crosses the network. The link stays in the address and unspent.
  if (secret && location.protocol === "http:" && !/^(localhost|\[::1\]|127\.[\d.]+)$/.test(location.hostname)) {
    const host = await fetch("/.well-known/ochre/environment").then((r) => r.json(), () => ({}));
    if (!host.allow_insecure) {
      out.textContent = "This page came over plain HTTP, so the link was not used. Open it over HTTPS (Tailscale HTTPS or a tunnel), or allow plain HTTP on a trusted network with \"ochre auth insecure on\" and reload.";
      return;
    }
  }
  history.replaceState(null, "", location.pathname);
  if (!secret) { out.textContent = "This page needs a pairing link from Ochre."; return; }
  // Another session, maybe another Ochre, is about to take this browser over: what the app kept
  // for the one before must not be shown again (dev/web/store.js reads this mark). Again after the
  // exchange, because an open tab may have renewed the mark until its cookie was replaced.
  const drop = () => { try { localStorage.removeItem("ochre-cache"); } catch {} };
  drop();
  try {
    const r = await fetch("/api/auth/pair", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ secret }) });
    const body = await r.json();
    drop();
    if (!r.ok) { out.textContent = body.message || "Pairing failed."; return; }
    // Beside the cookie, which every port of this host is sent, the app shows this key.
    localStorage.setItem("ochre-page", body.page_key);
    // With the browser client served, go straight to it; otherwise say what happened.
    const client = await fetch("/app/loader.js", { method: "HEAD" }).then((c) => c.ok, () => false);
    if (client) { location.replace("/"); return; }
    out.textContent = "Paired as " + (body.session.label || "this device") + ". This browser now has access.";
  } catch (e) { out.textContent = "Pairing failed: " + e; }
})();
