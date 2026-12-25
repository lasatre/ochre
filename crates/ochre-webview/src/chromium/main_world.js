// In the page's own world, for what only it can reach: its "copy" buttons call `writeText`, and a
// headless browser's clipboard is its own; and sound has no switch in the protocol.
(() => {
  const define = (on, name, value) => Object.defineProperty(on, name, { configurable: true, writable: true, enumerable: true, value });
  const c = navigator.clipboard;
  if (c) {
    const proto = Object.getPrototypeOf(c);
    const original = proto.writeText;
    define(proto, 'writeText', function writeText(text) {
      document.dispatchEvent(new CustomEvent('ochre-clipboard', { detail: String(text) }));
      return original.apply(this, arguments);
    });
  }
  let muted = false;
  const hushed = new Set();
  const contexts = new Set();
  const live = (set, f) => { for (const ref of set) { const it = ref.deref(); if (it) f(it); else set.delete(ref); } };
  const hush = (media) => { if (muted && !media.muted) { media.muted = true; hushed.add(new WeakRef(media)); } };
  const play = HTMLMediaElement.prototype.play;
  define(HTMLMediaElement.prototype, 'play', function () { hush(this); return play.apply(this, arguments); });
  addEventListener('play', (e) => { if (e.target instanceof HTMLMediaElement) hush(e.target); }, true);
  const connect = AudioNode.prototype.connect;
  define(AudioNode.prototype, 'connect', function (to) {
    if (to instanceof AudioDestinationNode && !(this.context instanceof OfflineAudioContext)) {
      let known = false;
      live(contexts, (it) => { known ||= it === this.context; });
      if (!known) contexts.add(new WeakRef(this.context));
      if (muted) this.context.suspend();
    }
    return connect.apply(this, arguments);
  });
  document.addEventListener('ochre-mute', (e) => {
    const on = !!e.detail;
    if (on === muted) return;
    muted = on;
    if (on) document.querySelectorAll('video,audio').forEach(hush);
    else { live(hushed, (media) => { media.muted = false; }); hushed.clear(); }
    live(contexts, (it) => { if (on) it.suspend(); else it.resume(); });
  });
})();
