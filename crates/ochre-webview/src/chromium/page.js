// Runs in an isolated world of every frame: the page can neither see nor call any of it.
(() => {
  if (globalThis.__ochre) return;
  globalThis.__ochre = true;
  const top = window === window.top;
  const post = (m) => { try { __ochrePost(JSON.stringify(m)); } catch (e) {} };

  if (top) {
    const icon = () => {
      if (!/^https?:/.test(location.protocol)) return;
      const link = document.querySelector('link[rel~="icon" i]');
      post({ t: 'favicon', href: link ? link.href : location.origin + '/favicon.ico' });
    };
    let title = null;
    let named = null;
    const name = () => {
      const now = document.querySelector('title');
      if (now !== named) {
        named = now;
        if (now) watch.observe(now, { childList: true, characterData: true, subtree: true });
      }
      if (document.title && document.title !== title) { title = document.title; post({ t: 'title', title }); }
    };
    const watch = new MutationObserver(name);
    const ready = () => { icon(); if (document.head) watch.observe(document.head, { childList: true }); name(); };
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', ready);
    else ready();
  }

  // --- find ---------------------------------------------------------------------------------
  const find = { text: '', active: 0 };
  const countMatches = (text) => {
    const needle = text.toLowerCase();
    let total = 0;
    const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const parent = node.parentElement;
      if (!parent || /^(SCRIPT|STYLE|NOSCRIPT)$/.test(parent.tagName)) continue;
      const hay = node.nodeValue.toLowerCase();
      for (let at = hay.indexOf(needle); at !== -1; at = hay.indexOf(needle, at + needle.length)) total++;
    }
    return total;
  };
  globalThis.__ochreFind = (text, forward, fresh) => {
    if (fresh || text !== find.text) { getSelection().removeAllRanges(); find.text = text; find.active = 0; }
    const total = text ? countMatches(text) : 0;
    if (total === 0) { getSelection().removeAllRanges(); return [0, 0]; }
    if (!window.find(text, false, !forward, true, false, false, false)) {
      getSelection().removeAllRanges();
      window.find(text, false, !forward, true, false, false, false);
    }
    find.active = forward ? (find.active % total) + 1 : ((find.active + total - 2) % total) + 1;
    return [find.active, total];
  };
  globalThis.__ochreStopFind = () => { find.text = ''; find.active = 0; getSelection().removeAllRanges(); };

  // --- the pointer's shape --------------------------------------------------------------------
  const real = (e) => e.composedPath()[0] || e.target;
  const overText = (e) => {
    const range = document.caretRangeFromPoint ? document.caretRangeFromPoint(e.clientX, e.clientY) : null;
    const node = range && range.startContainer;
    if (!node || node.nodeType !== 3 || !node.nodeValue.trim()) return false;
    const box = document.createRange();
    box.selectNodeContents(node);
    for (const r of box.getClientRects())
      if (e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom) return true;
    return false;
  };
  const TEXTLESS = /^(button|submit|reset|checkbox|radio|range|color|file|image)$/;
  let shape = '';
  let looked = 0;
  let lastTarget = null;
  addEventListener('pointermove', (e) => {
    const target = real(e);
    const now = performance.now();
    if (target === lastTarget && now - looked < 60) return;
    looked = now;
    lastTarget = target;
    if (!(target instanceof Element)) return;
    const style = getComputedStyle(target);
    let next = style.cursor.split(',').pop().trim();
    if (next === 'auto') {
      const field = target.matches('textarea') || target.isContentEditable
        || (target.matches('input') && !TEXTLESS.test(target.type));
      next = field || (style.userSelect !== 'none' && overText(e)) ? 'text' : 'default';
    }
    if (next !== shape) { shape = next; post({ t: 'cursor', shape }); }
  }, { capture: true, passive: true });

  // --- the clipboard --------------------------------------------------------------------------
  let pasting = null;
  const selected = () => {
    const el = document.activeElement;
    if (el && /^(INPUT|TEXTAREA)$/.test(el.tagName) && el.selectionStart != null) {
      return el.type === 'password' ? '' : el.value.slice(el.selectionStart, el.selectionEnd);
    }
    return String(getSelection());
  };
  const copied = (e) => {
    if (!e.isTrusted || pasting !== null) return;
    const text = e.defaultPrevented ? e.clipboardData.getData('text/plain') : selected();
    if (text) post({ t: 'copy', text });
  };
  addEventListener('copy', copied);
  addEventListener('cut', copied);
  // A page's own `navigator.clipboard.writeText` tells us through the document; only a page
  // someone is using may.
  document.addEventListener('ochre-clipboard', (e) => {
    if (navigator.userActivation && navigator.userActivation.isActive && typeof e.detail === 'string')
      post({ t: 'copy', text: e.detail });
  });
  // Puts the window's clipboard text into the browser's own clipboard, for the paste after it.
  addEventListener('copy', (e) => {
    if (pasting === null) return;
    e.stopImmediatePropagation();
    e.preventDefault();
    e.clipboardData.setData('text/plain', pasting);
  }, true);
  globalThis.__ochreClipboard = (text) => {
    pasting = text;
    try { return document.execCommand('copy'); } finally { pasting = null; }
  };

  globalThis.__ochreMute = (on) => { document.dispatchEvent(new CustomEvent('ochre-mute', { detail: on })); };

  // --- the context menu -----------------------------------------------------------------------
  addEventListener('contextmenu', (e) => {
    if (!e.isTrusted || e.defaultPrevented) return;
    const target = real(e);
    const el = target instanceof Element ? target : target.parentElement;
    const link = el && el.closest('a[href]');
    const editable = !!el && (el.isContentEditable || el.matches('textarea')
      || (el.matches('input') && !TEXTLESS.test(el.type)));
    post({ t: 'menu', link: link ? link.href : '', editable,
      selection: selected().length > 0 });
    // Ochre draws the menu; the browser's own would be a window nobody sees.
    e.preventDefault();
  });

  // --- drop-downs and pickers -----------------------------------------------------------------
  // The browser would draw these in windows of their own, which a headless one never shows.
  let close = null;
  const CSS = `:host{all:initial;position:fixed;inset:auto;margin:0;padding:0;border:0;background:none;overflow:visible}
    .box{box-sizing:border-box;font:13px/1.4 system-ui,sans-serif;background:Canvas;color:CanvasText;
      border:1px solid color-mix(in srgb,CanvasText 25%,Canvas);border-radius:6px;padding:4px;overflow:auto;
      box-shadow:0 6px 20px rgb(0 0 0/.28);user-select:none;cursor:default}
    .o{padding:3px 10px;border-radius:4px;white-space:pre;min-height:1.4em}
    .o.on{background:Highlight;color:HighlightText}.o.off{opacity:.45}.g{padding:4px 6px 2px;font-weight:600}
    .bar{display:flex;align-items:center;gap:4px;padding:2px}.bar b{flex:1;text-align:center}
    .bar i,.d{font-style:normal;text-align:center;border-radius:4px;padding:3px 0;cursor:pointer}.bar i{width:26px}
    .grid{display:grid;grid-template-columns:repeat(7,30px)}.grid.m{grid-template-columns:repeat(3,70px)}
    .w{opacity:.6;text-align:center;font-size:11px}.d:hover,.bar i:hover{background:color-mix(in srgb,CanvasText 12%,Canvas)}
    .d.on{background:Highlight;color:HighlightText}.d.off{opacity:.35;pointer-events:none}
    .cols{display:flex;height:190px}.cols>div{overflow:auto;scrollbar-width:thin;padding:0 2px}
    .sw{display:grid;grid-template-columns:repeat(8,22px);gap:3px;padding:3px}.sw .d{height:22px;padding:0;border:1px solid #8886}`;
  const popup = (field, width) => {
    if (close) close();
    const host = document.createElement('div');
    const root = host.attachShadow({ mode: 'closed' });
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(CSS);
    root.adoptedStyleSheets = [sheet];
    host.style.colorScheme = getComputedStyle(field).colorScheme;
    const box = document.createElement('div');
    box.className = 'box';
    root.append(box);
    document.documentElement.append(host);
    try { host.popover = 'manual'; host.showPopover(); } catch (e) { host.style.zIndex = '2147483647'; }
    const at = field.getBoundingClientRect();
    const place = () => {
      if (width) box.style.minWidth = at.width + 'px';
      const below = innerHeight - at.bottom - 6;
      const above = at.top - 6;
      box.style.maxHeight = Math.max(60, Math.min(360, Math.max(below, above))) + 'px';
      const size = box.getBoundingClientRect();
      host.style.left = Math.max(2, Math.min(at.left, innerWidth - size.width - 2)) + 'px';
      host.style.top = (size.height <= below || below >= above ? at.bottom + 2 : Math.max(2, at.top - size.height - 2)) + 'px';
    };
    const outside = (e) => { if (!e.composedPath().includes(host)) close(); };
    const moved = (e) => { if (e.type !== 'scroll' || !(e.composedPath && e.composedPath().includes(host))) close(); };
    let onKey = null;
    const key = (e) => {
      if (!e.isTrusted) return;
      if (e.key === 'Escape' || e.key === 'Tab') { close(); if (e.key === 'Escape') { e.preventDefault(); e.stopImmediatePropagation(); } return; }
      if (onKey && onKey(e)) { e.preventDefault(); e.stopImmediatePropagation(); }
    };
    addEventListener('mousedown', outside, true);
    addEventListener('scroll', moved, true);
    addEventListener('resize', moved);
    addEventListener('blur', moved);
    addEventListener('keydown', key, true);
    // A press in the pop-up must not take the focus from the field, nor reach the page.
    for (const type of ['pointerdown', 'mousedown', 'mouseup', 'pointerup', 'click'])
      host.addEventListener(type, (e) => { e.preventDefault(); e.stopPropagation(); });
    close = () => {
      close = null;
      removeEventListener('mousedown', outside, true);
      removeEventListener('scroll', moved, true);
      removeEventListener('resize', moved);
      removeEventListener('blur', moved);
      removeEventListener('keydown', key, true);
      host.remove();
    };
    return { box, place, keys: (f) => { onKey = f; } };
  };
  const changed = (field) => {
    field.dispatchEvent(new Event('input', { bubbles: true, composed: true }));
    field.dispatchEvent(new Event('change', { bubbles: true }));
  };
  const div = (cls, text) => { const d = document.createElement('div'); d.className = cls; d.textContent = text; return d; };

  const openSelect = (select) => {
    const ui = popup(select, true);
    const rows = [];
    let on = -1;
    const off = (o) => o.disabled || (o.parentElement.tagName === 'OPTGROUP' && o.parentElement.disabled);
    const mark = (i, scroll) => {
      if (on >= 0) rows[on].el.classList.remove('on');
      on = i;
      if (on >= 0) { rows[on].el.classList.add('on'); if (scroll) rows[on].el.scrollIntoView({ block: 'nearest' }); }
    };
    const pick = (i) => {
      const index = rows[i].option.index;
      close();
      if (select.selectedIndex !== index) { select.selectedIndex = index; changed(select); }
    };
    const add = (option, indent) => {
      if (option.hidden || getComputedStyle(option).display === 'none') return;
      const el = div('o' + (off(option) ? ' off' : ''), option.label);
      if (indent) el.style.paddingLeft = '20px';
      const i = rows.push({ option, el }) - 1;
      if (!off(option)) {
        el.addEventListener('pointermove', () => mark(i, false));
        el.addEventListener('mouseup', () => pick(i));
      }
      ui.box.append(el);
    };
    for (const child of select.children) {
      if (child.tagName === 'OPTGROUP') {
        ui.box.append(div('g', child.label));
        for (const option of child.children) if (option.tagName === 'OPTION') add(option, true);
      } else if (child.tagName === 'OPTION') add(child, false);
    }
    ui.place();
    mark(rows.findIndex((r) => r.option.index === select.selectedIndex), true);
    const step = (from, by) => {
      for (let i = from; i >= 0 && i < rows.length; i += by) if (!off(rows[i].option)) return mark(i, true);
    };
    let typed = '';
    let typedAt = 0;
    ui.keys((e) => {
      if (e.key === 'ArrowDown') step(on + 1, 1);
      else if (e.key === 'ArrowUp') step(on - 1, -1);
      else if (e.key === 'Home') step(0, 1);
      else if (e.key === 'End') step(rows.length - 1, -1);
      else if (e.key === 'PageDown') step(Math.min(rows.length - 1, on + 10), 1);
      else if (e.key === 'PageUp') step(Math.max(0, on - 10), -1);
      else if (e.key === 'Enter' || (e.key === ' ' && !typed)) { if (on >= 0) pick(on); else close(); }
      else if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey) {
        const now = Date.now();
        typed = now - typedAt > 900 ? e.key.toLowerCase() : typed + e.key.toLowerCase();
        typedAt = now;
        const i = rows.findIndex((r) => !off(r.option) && r.option.label.trim().toLowerCase().startsWith(typed));
        if (i >= 0) mark(i, true);
      } else return false;
      return true;
    });
  };

  const pad = (n, w = 2) => String(n).padStart(w, '0');
  const iso = (d) => pad(d.getFullYear(), 4) + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate());
  const weekOf = (d) => {
    const t = new Date(d.getFullYear(), d.getMonth(), d.getDate() + 4 - (d.getDay() || 7));
    return pad(t.getFullYear(), 4) + '-W' + pad(1 + Math.floor((t - new Date(t.getFullYear(), 0, 1)) / 604800000));
  };
  const put = (field, value) => { if (field.value !== value) { field.value = value; changed(field); } };
  const openDate = (field) => {
    const ui = popup(field, false);
    const kind = field.type;
    const lang = navigator.language;
    let day = new Date();
    const m = /^(\d{4,})-(\d\d)(?:-(\d\d))?/.exec(field.value);
    if (m) day = new Date(+m[1], +m[2] - 1, +(m[3] || 1));
    else if (field.valueAsDate) day = new Date(field.valueAsDate.getUTCFullYear(), field.valueAsDate.getUTCMonth(), field.valueAsDate.getUTCDate());
    let shown = new Date(day.getFullYear(), day.getMonth(), 1);
    const valueOf = (d) => kind === 'month' ? iso(d).slice(0, 7) : kind === 'week' ? weekOf(d)
      : kind === 'datetime-local' ? iso(d) + 'T' + (field.value.split('T')[1] || pad(new Date().getHours()) + ':' + pad(new Date().getMinutes())) : iso(d);
    const allowed = (v) => (!field.min || v >= field.min) && (!field.max || v <= field.max);
    const pick = (d) => { const v = valueOf(d); close(); put(field, v); };
    const draw = () => {
      const months = kind === 'month';
      ui.box.textContent = '';
      const bar = div('bar', '');
      const go = (by) => { shown = new Date(shown.getFullYear(), shown.getMonth() + by, 1); draw(); };
      const arrow = (text, by) => { const i = document.createElement('i'); i.textContent = text; i.addEventListener('click', () => go(by)); return i; };
      const title = document.createElement('b');
      title.textContent = shown.toLocaleDateString(lang, months ? { year: 'numeric' } : { year: 'numeric', month: 'long' });
      bar.append(arrow('\u00ab', -12), ...(months ? [] : [arrow('\u2039', -1)]), title, ...(months ? [] : [arrow('\u203a', 1)]), arrow('\u00bb', 12));
      const grid = div(months ? 'grid m' : 'grid', '');
      const cell = (d, text) => {
        const v = valueOf(d);
        const el = div('d' + (field.value && v === field.value || !field.value && iso(d) === iso(new Date()) ? ' on' : '') + (allowed(v) ? '' : ' off'), text);
        el.addEventListener('click', () => { if (allowed(v)) pick(d); });
        grid.append(el);
      };
      if (months) {
        for (let i = 0; i < 12; i++) { const d = new Date(shown.getFullYear(), i, 1); cell(d, d.toLocaleDateString(lang, { month: 'short' })); }
      } else {
        let first = 1;
        try { const l = new Intl.Locale(lang); first = (l.getWeekInfo ? l.getWeekInfo() : l.weekInfo).firstDay % 7; } catch (e) {}
        for (let i = 0; i < 7; i++) grid.append(div('w', new Date(2023, 0, 1 + first + i).toLocaleDateString(lang, { weekday: 'narrow' })));
        const lead = (shown.getDay() - first + 7) % 7;
        for (let i = 0; i < lead; i++) grid.append(div('', ''));
        const days = new Date(shown.getFullYear(), shown.getMonth() + 1, 0).getDate();
        for (let i = 1; i <= days; i++) cell(new Date(shown.getFullYear(), shown.getMonth(), i), String(i));
      }
      ui.box.append(bar, grid);
      ui.place();
    };
    draw();
  };
  const openTime = (field) => {
    const ui = popup(field, false);
    const [h, m] = (field.value || pad(new Date().getHours()) + ':' + pad(new Date().getMinutes())).split(':').map(Number);
    const now = [h, m];
    const cols = div('cols', '');
    [24, 60].forEach((n, c) => {
      const col = document.createElement('div');
      for (let i = 0; i < n; i++) {
        const el = div('o' + (now[c] === i ? ' on' : ''), pad(i));
        el.addEventListener('click', () => {
          now[c] = i;
          for (const o of col.children) o.classList.toggle('on', o === el);
          put(field, pad(now[0]) + ':' + pad(now[1]));
          if (c === 1) close();
        });
        col.append(el);
      }
      cols.append(col);
    });
    ui.box.append(cols);
    ui.place();
    for (const on of cols.querySelectorAll('.on')) on.scrollIntoView({ block: 'center' });
  };
  const openColor = (field) => {
    const ui = popup(field, false);
    const grid = div('sw', '');
    const hex = (h, s, l) => {
      const f = (n) => { const k = (n + h / 30) % 12; return l - s * Math.min(l, 1 - l) * Math.max(-1, Math.min(k - 3, 9 - k, 1)); };
      return '#' + [0, 8, 4].map((n) => pad(Math.round(f(n) * 255).toString(16))).join('');
    };
    const colors = [];
    for (let i = 0; i < 8; i++) colors.push(hex(0, 0, i / 7));
    for (const l of [0.25, 0.4, 0.5, 0.65, 0.8]) for (let i = 0; i < 8; i++) colors.push(hex(i * 45, 0.85, l));
    for (const color of colors) {
      const el = div('d', '');
      el.style.background = color;
      el.addEventListener('click', () => { close(); put(field, color); });
      grid.append(el);
    }
    ui.box.append(grid);
    ui.place();
  };
  const DATES = /^(date|month|week|datetime-local)$/;
  const usable = (el) => !el.disabled && !(el.readOnly && el.tagName === 'INPUT');
  addEventListener('mousedown', (e) => {
    if (!e.isTrusted || e.button !== 0) return;
    const el = real(e);
    if (!(el instanceof Element)) return;
    const select = el.closest('select');
    if (select && !select.multiple && select.size <= 1 && usable(select)) {
      const again = close && close.of === select;
      if (close) close();
      e.preventDefault();
      select.focus();
      if (!again) { openSelect(select); close.of = select; }
    } else if (el.matches('input') && usable(el) && (DATES.test(el.type) || el.type === 'time')) {
      const r = el.getBoundingClientRect();
      const rtl = getComputedStyle(el).direction === 'rtl';
      if (rtl ? e.clientX > r.left + 28 : e.clientX < r.right - 28) return;
      const again = close && close.of === el;
      if (close) close();
      e.preventDefault();
      el.focus();
      if (!again) { (el.type === 'time' ? openTime : openDate)(el); close.of = el; }
    }
  }, true);
  addEventListener('click', (e) => {
    const el = real(e);
    if (!e.isTrusted || !(el instanceof Element) || !el.matches('input') || !usable(el)) return;
    // The browser's own picker opens on the click of the indicator, which is ours by now.
    if (el.type === 'color') { e.preventDefault(); openColor(el); }
  }, true);
  addEventListener('keydown', (e) => {
    if (!e.isTrusted || close) return;
    const el = real(e);
    const opens = e.key === ' ' || e.key === 'F4' || (e.altKey && /^Arrow(Up|Down)$/.test(e.key));
    if (!(el instanceof Element) || !opens || !el.matches('select,input') || !usable(el)) return;
    if (el.tagName === 'SELECT' && !el.multiple && el.size <= 1) { e.preventDefault(); openSelect(el); }
    else if (DATES.test(el.type)) { e.preventDefault(); openDate(el); }
    else if (el.type === 'time') { e.preventDefault(); openTime(el); }
    else if (el.type === 'color') { e.preventDefault(); openColor(el); }
  }, true);
})();
