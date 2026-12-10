(() => {
  let seq = 0;
  const timers = [];
  const add = (fn, ms, args, repeat) => {
    const id = ++seq;
    timers.push({ id, at: Date.now() + Math.max(0, +ms || 0), seq: id, fn, args, repeat: repeat ? Math.max(1, +ms || 0) : 0 });
    return id;
  };
  globalThis.setTimeout = (fn, ms, ...args) => add(fn, ms, args, false);
  globalThis.setInterval = (fn, ms, ...args) => add(fn, ms, args, true);
  globalThis.setImmediate = (fn, ...args) => add(fn, 0, args, false);
  const clear = (id) => { const i = timers.findIndex((t) => t.id === (id && id.id !== undefined ? id.id : id)); if (i >= 0) timers.splice(i, 1); };
  globalThis.clearTimeout = clear;
  globalThis.clearInterval = clear;
  globalThis.clearImmediate = clear;
  globalThis.queueMicrotask = globalThis.queueMicrotask || ((f) => Promise.resolve().then(f));
  globalThis.__nextTimerDelay = () => {
    if (!timers.length) return -1;
    let best = timers[0];
    for (const t of timers) if (t.at < best.at || (t.at === best.at && t.seq < best.seq)) best = t;
    return Math.max(0, best.at - Date.now());
  };
  globalThis.__fireTimer = () => {
    if (!timers.length) return false;
    let bi = 0;
    for (let i = 1; i < timers.length; i++) if (timers[i].at < timers[bi].at || (timers[i].at === timers[bi].at && timers[i].seq < timers[bi].seq)) bi = i;
    const t = timers[bi];
    if (t.repeat) { t.at = Date.now() + t.repeat; t.seq = ++seq; } else timers.splice(bi, 1);
    t.fn(...t.args);
    return true;
  };
})();
