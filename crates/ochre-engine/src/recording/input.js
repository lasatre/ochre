(() => {
  if (window.__ochreRecOff) return;
  const post = (o) => {
    try {
      window.__ochreRecord(JSON.stringify(o));
    } catch (e) {}
  };
  const size = () => ({ w: window.innerWidth, h: window.innerHeight });
  const sensitive = () => {
    let el = document.activeElement;
    while (el && el.shadowRoot && el.shadowRoot.activeElement) el = el.shadowRoot.activeElement;
    return (
      !!el &&
      (el.tagName === 'IFRAME' ||
        el.tagName.includes('-') ||
        (el.getAttribute && (el.getAttribute('type') || '').toLowerCase() === 'password'))
    );
  };
  let held = false;
  let frame = 0;
  let pending = null;
  const flush = () => {
    frame = 0;
    if (pending) post(pending);
    pending = null;
  };
  const point = (e, t) => ({ t, x: e.clientX, y: e.clientY, held, ...size() });
  const move = (e) => {
    if (e.pointerType === 'touch') return;
    pending = point(e, 'move');
    if (!frame) frame = requestAnimationFrame(flush);
  };
  const down = (e) => {
    if (e.pointerType === 'touch') return;
    held = true;
    post(point(e, 'down'));
  };
  const up = (e) => {
    if (e.pointerType === 'touch') return;
    held = false;
    post(point(e, 'up'));
  };
  const keydown = (e) => {
    if (e.isComposing || e.repeat) return;
    post({
      t: 'key',
      key: e.key,
      meta: e.metaKey,
      ctrl: e.ctrlKey,
      alt: e.altKey,
      shift: e.shiftKey,
      secret: sensitive(),
      ...size(),
    });
  };
  const keyup = () => post({ t: 'keyup', secret: sensitive(), ...size() });
  const clear = () => {
    held = false;
    pending = null;
    post({ t: 'clear' });
  };
  const leave = (e) => {
    if (e.relatedTarget === null) clear();
  };
  window.addEventListener('pointermove', move, true);
  window.addEventListener('pointerdown', down, true);
  window.addEventListener('pointerup', up, true);
  window.addEventListener('pointercancel', up, true);
  window.addEventListener('keydown', keydown, true);
  window.addEventListener('keyup', keyup, true);
  window.addEventListener('pointerout', leave, true);
  window.addEventListener('blur', clear);
  window.__ochreRecOff = () => {
    window.removeEventListener('pointermove', move, true);
    window.removeEventListener('pointerdown', down, true);
    window.removeEventListener('pointerup', up, true);
    window.removeEventListener('pointercancel', up, true);
    window.removeEventListener('keydown', keydown, true);
    window.removeEventListener('keyup', keyup, true);
    window.removeEventListener('pointerout', leave, true);
    window.removeEventListener('blur', clear);
    if (frame) cancelAnimationFrame(frame);
    delete window.__ochreRecOff;
  };
})();
