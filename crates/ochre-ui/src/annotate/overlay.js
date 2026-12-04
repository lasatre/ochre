// Ochre's Annotate overlay: T3's `PickPreload.ts` (apps/desktop/src/preview) as plain JavaScript,
// run in an isolated world of the page so the page's scripts cannot reach it. The overlay is a
// closed shadow root whose host carries `data-ochre-annotation-ui`, shown in the top layer.
//
// T3 sends the result over Electron IPC; here the call returns a Promise that settles when the
// person submits or cancels, and the host (Rust) crops the screenshot, then calls
// `control.finish()` (T3's ANNOTATION_CAPTURED) to take the overlay down.
//
// Ported alongside: AnnotationIds.ts, AnnotationKeyboard.ts, AnnotationStroke.ts, PickTarget.ts.
// Left out: voice input (needs voice, Phase 6 later), the recording cursor, the main process
// reports of human input (the page script in `ochre-webview` reports those), and the
// "unhandled shortcut" relay.
//
// Called as `(this file)(options, pageWorld)`: `options` is `{theme, sendEnabled, nonce}`,
// `pageWorld` asks the page's own world for an element's context (page_world.js).
(function (options) {
  "use strict";
  const CONTROL = "__ochreAnnotateControl";
  const OVERLAY_ATTRIBUTE = "data-ochre-annotation-ui"; // PickPreload.ts:53
  const INPUT_LAYER_ATTRIBUTE = "data-ochre-annotation-input"; // PickPreload.ts:54
  const TOOL_ATTRIBUTE = "data-ochre-annotation-tool";
  const Z_INDEX_OVERLAY = 2147483646; // PickPreload.ts:55
  const PRIMARY = "var(--ochre-primary)"; // :56
  const PRIMARY_FILL = "color-mix(in srgb, var(--ochre-primary) 10%, transparent)"; // :57
  const MAX_MARQUEE_ELEMENTS = 20; // :58
  const ELEMENT_CONTEXT_TIMEOUT_MS = 5000; // :59
  const CONTENT_LAYER_Z_INDEX = 1; // :60
  const CHROME_LAYER_Z_INDEX = 10; // :61
  const HTML_PREVIEW_MAX_CHARS = 500; // :468
  // Page dialogs (Radix, react-remove-scroll) dismiss, refocus or block scrolling on document
  // events that shadow retargeting attributes to the overlay host. (:62-71)
  const PAGE_ISOLATED_EVENTS = ["pointerdown", "focusin", "focusout", "wheel", "touchstart", "touchmove"];

  const previous = globalThis[CONTROL];
  if (previous) previous.teardown();

  return new Promise((resolve) => {
    const sendEnabled = options.sendEnabled === true;
    const theme = options.theme || null;
    let finished = false;

    // ---- AnnotationIds.ts: per-load nonces avoid draft id collisions ------------------------
    const pageLoad = Array.from(crypto.getRandomValues(new Uint32Array(2)), (part) => part.toString(36)).join("");
    let sequence = 0;
    const nextId = (prefix) => {
      sequence += 1;
      return `${prefix}_${pageLoad}_${sequence.toString(36)}`;
    };

    // ---- AnnotationStroke.ts -----------------------------------------------------------------
    // Setting a path's `d` makes Chromium parse the whole string again, so a long stroke is drawn
    // as a run of paths and only the last one is rewritten per move.
    const STROKE_SEGMENTS_PER_PATH = 100;
    const startStroke = (point) => ({
      points: [point],
      minX: point.x,
      minY: point.y,
      maxX: point.x,
      maxY: point.y,
      openPath: `M ${point.x} ${point.y}`,
      openSegments: 0,
    });
    // Returns the final `d` of the path this point filled, if it filled one.
    const addStrokePoint = (geometry, point) => {
      const previousPoint = geometry.points[geometry.points.length - 1];
      let closedPath = null;
      if (geometry.points.length > 1) {
        const midX = (previousPoint.x + point.x) / 2;
        const midY = (previousPoint.y + point.y) / 2;
        geometry.openPath += ` Q ${previousPoint.x} ${previousPoint.y} ${midX} ${midY}`;
        geometry.openSegments += 1;
        if (geometry.openSegments === STROKE_SEGMENTS_PER_PATH) {
          closedPath = geometry.openPath;
          geometry.openPath = `M ${midX} ${midY}`;
          geometry.openSegments = 0;
        }
      }
      geometry.points.push(point);
      geometry.minX = Math.min(geometry.minX, point.x);
      geometry.minY = Math.min(geometry.minY, point.y);
      geometry.maxX = Math.max(geometry.maxX, point.x);
      geometry.maxY = Math.max(geometry.maxY, point.y);
      return closedPath;
    };
    const openStrokePath = (geometry) => {
      const last = geometry.points[geometry.points.length - 1];
      return `${geometry.openPath} L ${last.x} ${last.y}`;
    };
    const strokeBounds = (geometry, width) => {
      const padding = width + 3;
      const left = geometry.minX - padding;
      const top = geometry.minY - padding;
      const right = geometry.maxX + padding;
      const bottom = geometry.maxY + padding;
      return { x: left, y: top, width: right - left, height: bottom - top };
    };

    // ---- AnnotationKeyboard.ts ---------------------------------------------------------------
    const resolveAnnotationSubmission = (event, canSend) => {
      if (!event.isTrusted || event.key !== "Enter" || event.shiftKey || event.isComposing) return null;
      return event.metaKey || event.ctrlKey ? (canSend ? "send" : null) : "attach";
    };

    // ---- PickTarget.ts -----------------------------------------------------------------------
    // Document hit-testing retargets shadow content to its host, so descend into open roots.
    // ShadowRoot.elementsFromPoint still lists the host and the rest of the page (the overlay
    // too), so only the root's own elements count. Closed roots expose no shadowRoot.
    const pickElementAtPoint = (scope, x, y, isExcluded) => {
      for (const candidate of scope.elementsFromPoint(x, y)) {
        if (!scope.contains(candidate) || isExcluded(candidate)) continue;
        const inner = candidate.shadowRoot && pickElementAtPoint(candidate.shadowRoot, x, y, isExcluded);
        return inner ?? candidate;
      }
      return null;
    };

    // ---- theme (PickPreload.ts:169-196) -------------------------------------------------------
    const applyAnnotationTheme = (host, value) => {
      if (!value) return;
      host.style.colorScheme = value.colorScheme;
      const variables = {
        "--ochre-radius": value.radius,
        "--ochre-background": value.background,
        "--ochre-foreground": value.foreground,
        "--ochre-popover": value.popover,
        "--ochre-popover-foreground": value.popoverForeground,
        "--ochre-primary": value.primary,
        "--ochre-primary-foreground": value.primaryForeground,
        "--ochre-muted": value.muted,
        "--ochre-muted-foreground": value.mutedForeground,
        "--ochre-accent": value.accent,
        "--ochre-accent-foreground": value.accentForeground,
        "--ochre-border": value.border,
        "--ochre-input": value.input,
        "--ochre-ring": value.ring,
        "--ochre-font-sans": value.fontSans,
        "--ochre-font-mono": value.fontMono,
      };
      for (const [name, v] of Object.entries(variables)) host.style.setProperty(name, v);
    };

    // ---- geometry helpers (PickPreload.ts:280-334) --------------------------------------------
    const rectFromDomRect = (rect) => ({ x: rect.left, y: rect.top, width: rect.width, height: rect.height });
    const normalizeRect = (startX, startY, endX, endY) => ({
      x: Math.min(startX, endX),
      y: Math.min(startY, endY),
      width: Math.abs(endX - startX),
      height: Math.abs(endY - startY),
    });
    const isUsableRect = (rect) => rect.width >= 3 && rect.height >= 3;
    const unionRects = (rects, padding = 20) => {
      if (rects.length === 0) return null;
      const left = Math.min(...rects.map((rect) => rect.x));
      const top = Math.min(...rects.map((rect) => rect.y));
      const right = Math.max(...rects.map((rect) => rect.x + rect.width));
      const bottom = Math.max(...rects.map((rect) => rect.y + rect.height));
      // The host clips to the captured viewport; clipping here would lose offscreen bounds.
      return { x: left - padding, y: top - padding, width: right - left + padding * 2, height: bottom - top + padding * 2 };
    };
    const isAnnotationNode = (element) =>
      element instanceof Element && element.closest(`[${OVERLAY_ATTRIBUTE}]`) !== null;
    const pickFromPoint = (clientX, clientY) =>
      pickElementAtPoint(
        document,
        clientX,
        clientY,
        (element) =>
          isAnnotationNode(element) ||
          element.hasAttribute(INPUT_LAYER_ATTRIBUTE) ||
          element === document.documentElement ||
          element === document.body,
      );
    const describeRawElement = (element) => {
      const tag = element.tagName.toLowerCase();
      const id = element.id ? `#${element.id}` : "";
      const classes =
        element instanceof HTMLElement && typeof element.className === "string"
          ? element.className.trim().split(/\s+/).filter(Boolean).slice(0, 2).map((name) => `.${name}`).join("")
          : "";
      return `${tag}${id}${classes}`;
    };
    const createBox = (color, fill) => {
      const node = document.createElement("div");
      node.setAttribute(OVERLAY_ATTRIBUTE, "");
      node.style.cssText = [
        "position:fixed",
        "pointer-events:none",
        `border:2px solid ${color}`,
        `background:${fill}`,
        "border-radius:3px",
        "box-sizing:border-box",
        "display:none",
        `z-index:${CONTENT_LAYER_Z_INDEX}`,
      ].join(";");
      return node;
    };
    const positionBox = (node, rect) => {
      if (rect.width <= 0 || rect.height <= 0) {
        node.style.display = "none";
        return;
      }
      node.style.display = "block";
      node.style.transform = `translate(${rect.x}px, ${rect.y}px)`;
      node.style.width = `${rect.width}px`;
      node.style.height = `${rect.height}px`;
    };
    const visibleElementRect = (element) => {
      const rect = element.getBoundingClientRect();
      let left = Math.max(0, rect.left);
      let top = Math.max(0, rect.top);
      let right = Math.min(document.documentElement.clientWidth, rect.right);
      let bottom = Math.min(document.documentElement.clientHeight, rect.bottom);
      if (getComputedStyle(element).position !== "fixed") {
        for (let ancestor = element.parentElement; ancestor; ancestor = ancestor.parentElement) {
          if (ancestor === document.body || ancestor === document.documentElement) break;
          const style = getComputedStyle(ancestor);
          const bounds = ancestor.getBoundingClientRect();
          const clipLeft = bounds.left + ancestor.clientLeft;
          const clipTop = bounds.top + ancestor.clientTop;
          if (style.overflowX !== "visible") {
            left = Math.max(left, clipLeft);
            right = Math.min(right, clipLeft + ancestor.clientWidth);
          }
          if (style.overflowY !== "visible") {
            top = Math.max(top, clipTop);
            bottom = Math.min(bottom, clipTop + ancestor.clientHeight);
          }
        }
      }
      return { x: left, y: top, width: Math.max(0, right - left), height: Math.max(0, bottom - top) };
    };
    const createLabel = () => {
      const label = document.createElement("div");
      label.setAttribute(OVERLAY_ATTRIBUTE, "");
      label.className =
        "fixed z-1 max-w-70 overflow-hidden rounded-md bg-primary px-2 py-1 font-sans text-xs font-semibold text-primary-foreground shadow-md";
      label.style.cssText = [
        "position:fixed",
        "pointer-events:none",
        "white-space:nowrap",
        "text-overflow:ellipsis",
        `z-index:${CONTENT_LAYER_Z_INDEX}`,
      ].join(";");
      return label;
    };
    const updateSelectedVisual = (target) => {
      if (!target.element.isConnected) {
        target.outline.style.display = "none";
        target.label.style.display = "none";
        return;
      }
      target.rect = rectFromDomRect(target.element.getBoundingClientRect());
      const rect = visibleElementRect(target.element);
      positionBox(target.outline, rect);
      if (rect.width === 0 || rect.height === 0) {
        target.label.style.display = "none";
        return;
      }
      target.label.textContent = describeRawElement(target.element);
      target.label.style.display = "block";
      target.label.style.transform = `translate(${Math.max(4, rect.x)}px, ${Math.max(4, rect.y - 22)}px)`;
    };

    // ---- element capture (PickPreload.ts:438-510) ---------------------------------------------
    // Everything the page's world returns is page-controlled, so each field is checked.
    const pageField = (source, key) => (typeof source === "object" && source !== null ? source[key] : undefined);
    const pageString = (source, key) => {
      const value = pageField(source, key);
      return typeof value === "string" ? value : null;
    };
    const pageNumber = (source, key) => {
      const value = pageField(source, key);
      return typeof value === "number" && Number.isFinite(value) ? value : null;
    };
    const toStackFrame = (frame) => ({
      functionName: pageString(frame, "functionName"),
      fileName: pageString(frame, "fileName"),
      lineNumber: pageNumber(frame, "lineNumber"),
      columnNumber: pageNumber(frame, "columnNumber"),
    });
    // React-internals lookups can remain pending forever; bound them so submit cannot stall.
    const withCaptureTimeout = (promise, millis) => {
      let timer;
      return Promise.race([
        promise,
        new Promise((done) => {
          timer = setTimeout(() => done(null), millis);
        }),
      ]).finally(() => clearTimeout(timer));
    };
    // The page's world answers on `window` with a JSON string (only primitives cross worlds).
    let requests = 0;
    const elementContext = (element) =>
      new Promise((done) => {
        requests += 1;
        const id = `${requests}`;
        const onAnswer = (event) => {
          let answer = null;
          try {
            answer = JSON.parse(event.detail);
          } catch {}
          if (!answer || answer.id !== id) return;
          window.removeEventListener(`${options.nonce}:answer`, onAnswer, true);
          done(answer.context);
        };
        window.addEventListener(`${options.nonce}:answer`, onAnswer, true);
        element.dispatchEvent(
          new CustomEvent(`${options.nonce}:context`, { detail: id, bubbles: true, composed: true }),
        );
      });
    // Preserve the tag, HTML, and crop rect when React context lookup fails or stalls.
    const captureElement = async (element) => {
      const base = {
        pageUrl: location.href,
        pageTitle: document.title?.trim() || null,
        tagName: element.tagName.toLowerCase(),
        pickedAt: new Date().toISOString(),
      };
      try {
        const context = await withCaptureTimeout(elementContext(element), ELEMENT_CONTEXT_TIMEOUT_MS);
        if (typeof context === "object" && context !== null) {
          const frames = pageField(context, "stack");
          const stack = Array.isArray(frames) ? frames.map(toStackFrame) : [];
          return {
            ...base,
            selector: pageString(context, "selector"),
            htmlPreview: pageString(context, "htmlPreview") ?? "",
            componentName: pageString(context, "componentName"),
            source: stack[0] ?? null,
            stack,
            styles: pageString(context, "styles") ?? "",
          };
        }
      } catch {}
      const html = element.outerHTML;
      const before = html.charCodeAt(HTML_PREVIEW_MAX_CHARS - 1);
      const after = html.charCodeAt(HTML_PREVIEW_MAX_CHARS);
      const splitPair = before >= 0xd800 && before <= 0xdbff && after >= 0xdc00 && after <= 0xdfff;
      return {
        ...base,
        selector: null,
        htmlPreview: html.slice(0, splitPair ? HTML_PREVIEW_MAX_CHARS - 1 : HTML_PREVIEW_MAX_CHARS),
        componentName: null,
        source: null,
        stack: [],
        styles: "",
      };
    };

    // ---- controls (PickPreload.ts:512-569) -----------------------------------------------------
    const createButton = (label, title) => {
      const button = document.createElement("button");
      button.type = "button";
      button.textContent = label;
      button.title = title;
      button.className =
        "inline-flex h-7 cursor-pointer items-center justify-center rounded-md border border-transparent px-2 font-sans text-xs font-medium text-foreground outline-none hover:bg-accent disabled:pointer-events-none disabled:opacity-60";
      return button;
    };
    const styleControl = (input) => {
      input.setAttribute("aria-label", input.getAttribute("aria-label") ?? "Style value");
      input.className =
        "h-7 min-w-0 w-full appearance-none rounded-md border border-input bg-background px-2 font-mono text-xs text-foreground shadow-xs outline-none";
    };
    const createUnitControl = (input) => {
      const wrapper = document.createElement("div");
      wrapper.style.cssText = "position:relative;min-width:0";
      const unit = document.createElement("span");
      unit.textContent = input.dataset.unit ?? "";
      unit.className =
        "pointer-events-none absolute top-1/2 right-2 -translate-y-1/2 font-mono text-xs text-muted-foreground";
      wrapper.append(input, unit);
      return wrapper;
    };
    const createField = (labelText, input) => {
      const label = document.createElement("label");
      label.className =
        "grid min-h-7 grid-cols-[82px_minmax(0,1fr)] items-center gap-2 font-sans text-xs font-medium text-muted-foreground";
      const text = document.createElement("span");
      text.textContent = labelText;
      styleControl(input);
      label.append(text, input instanceof HTMLInputElement && input.dataset.unit ? createUnitControl(input) : input);
      return label;
    };
    const createStyleSection = () => {
      const section = document.createElement("section");
      section.className = "grid gap-1 border-t border-border py-2";
      return section;
    };
    const createUnitInput = (unit, placeholder = "0") => {
      const input = document.createElement("input");
      input.type = "number";
      input.placeholder = placeholder;
      input.style.paddingRight = "30px";
      input.dataset.unit = unit;
      return input;
    };

    // ---- the overlay (PickPreload.ts startAnnotation, :571) ------------------------------------
    const host = document.createElement("div");
    host.setAttribute(OVERLAY_ATTRIBUTE, "");
    host.setAttribute("dir", "ltr");
    host.popover = "manual";
    // Resets the UA popover box (fit-content size, auto margin, border, padding, Canvas background).
    host.style.cssText = `position:fixed;inset:0;width:auto;height:auto;margin:0;border:0;padding:0;overflow:visible;background:transparent;color:inherit;z-index:${Z_INDEX_OVERLAY};pointer-events:none`;
    applyAnnotationTheme(host, theme);
    const shadowRoot = host.attachShadow({ mode: "closed" });
    // Constructed sheets are exempt from the page's CSP style-src; <style> elements are not.
    const themeSheet = new CSSStyleSheet();
    themeSheet.replaceSync(options.css);
    shadowRoot.adoptedStyleSheets = [themeSheet];

    const root = document.createElement("div");
    root.setAttribute(OVERLAY_ATTRIBUTE, "");
    root.setAttribute("dir", "ltr");
    root.className = "fixed inset-0 font-sans text-foreground";
    root.style.cssText = "pointer-events:none";
    const cursorSheet = new CSSStyleSheet();
    cursorSheet.replaceSync(
      `[${OVERLAY_ATTRIBUTE}]::backdrop { display:none !important; } html[${TOOL_ATTRIBUTE}] body, html[${TOOL_ATTRIBUTE}] body * { cursor: crosshair !important; } [${OVERLAY_ATTRIBUTE}], [${OVERLAY_ATTRIBUTE}] * { cursor: default !important; } [${OVERLAY_ATTRIBUTE}] input[type=number]::-webkit-inner-spin-button, [${OVERLAY_ATTRIBUTE}] input[type=number]::-webkit-outer-spin-button { appearance:none; margin:0; }`,
    );
    document.adoptedStyleSheets = [...document.adoptedStyleSheets, cursorSheet];
    shadowRoot.appendChild(root);

    const hoverOutline = createBox(PRIMARY, PRIMARY_FILL);
    const marqueeBox = createBox(PRIMARY, PRIMARY_FILL);
    root.append(hoverOutline, marqueeBox);

    const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
    svg.setAttribute(OVERLAY_ATTRIBUTE, "");
    svg.setAttribute("width", "100%");
    svg.setAttribute("height", "100%");
    svg.setAttribute("viewBox", `0 0 ${window.innerWidth} ${window.innerHeight}`);
    svg.style.cssText = "position:fixed;inset:0;overflow:visible;pointer-events:none";
    svg.style.zIndex = String(CONTENT_LAYER_Z_INDEX);
    root.appendChild(svg);

    const toolbar = document.createElement("div");
    toolbar.setAttribute(OVERLAY_ATTRIBUTE, "");
    toolbar.className =
      "pointer-events-auto fixed top-2.5 left-1/2 flex -translate-x-1/2 gap-0.5 rounded-lg border border-border bg-popover/95 p-1 text-popover-foreground shadow-lg backdrop-blur-xl";
    toolbar.style.zIndex = String(CHROME_LAYER_Z_INDEX);
    root.appendChild(toolbar);

    const editor = document.createElement("div");
    editor.setAttribute(OVERLAY_ATTRIBUTE, "");
    editor.className =
      "pointer-events-auto fixed hidden max-h-[calc(100vh-16px)] w-[min(360px,calc(100vw-16px))] flex-col overflow-hidden rounded-xl border border-border bg-popover/96 text-popover-foreground shadow-2xl backdrop-blur-xl";
    editor.style.zIndex = String(CHROME_LAYER_Z_INDEX);
    root.appendChild(editor);

    const composerRow = document.createElement("div");
    composerRow.className = "flex items-start gap-2 p-2";

    const adjust = createButton("", "Expand annotation editor");
    adjust.setAttribute("aria-label", "Expand annotation editor");
    adjust.setAttribute("aria-expanded", "false");
    adjust.className += " h-8 w-8 shrink-0 bg-muted p-0 text-muted-foreground hover:bg-accent hover:text-accent-foreground";
    adjust.innerHTML =
      '<svg viewBox="0 0 20 20" width="15" height="15" aria-hidden="true"><path d="M4 5h12M4 10h12M4 15h12M7 3v4M13 8v4M9 13v4" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg>';
    composerRow.appendChild(adjust);

    const comment = document.createElement("textarea");
    comment.placeholder = "Describe the change…";
    comment.setAttribute("dir", "auto");
    comment.rows = 1;
    comment.className =
      "min-h-8 max-h-24 min-w-0 flex-1 resize-none overflow-y-hidden border-0 border-b border-b-transparent bg-transparent px-0 py-1.5 font-sans text-sm leading-5 text-foreground outline-none ring-0 placeholder:text-muted-foreground focus:border-b-primary focus:outline-none focus:ring-0";
    composerRow.appendChild(comment);

    const dragHandle = document.createElement("button");
    dragHandle.type = "button";
    dragHandle.textContent = "⠿";
    dragHandle.title = "Drag annotation editor";
    dragHandle.className =
      "hidden h-8 w-6 shrink-0 cursor-grab select-none border-0 bg-transparent p-0 font-sans text-lg font-bold leading-5 text-muted-foreground";
    composerRow.appendChild(dragHandle);

    const submit = createButton("Attach", "Attach annotation and screenshot (Enter)");
    submit.title = sendEnabled
      ? "Attach annotation and screenshot (Enter). Send with Cmd/Ctrl+Enter."
      : "Attach annotation and screenshot (Enter)";
    submit.className += " h-8 shrink-0 border-primary bg-primary px-3 text-primary-foreground shadow-sm hover:bg-primary/90";
    composerRow.appendChild(submit);
    editor.append(composerRow);

    const stylePanel = document.createElement("div");
    stylePanel.className =
      "hidden max-h-[min(176px,calc(100vh-180px))] overflow-auto border-t border-border bg-muted/40 px-3";
    editor.appendChild(stylePanel);

    const selected = new Map();
    const regions = [];
    const strokes = [];
    const styleChanges = new Map();
    const toolButtons = new Map();
    // Chromium draws a PDF in its own viewer frame, so pointer and key input over it never reaches
    // this document. A transparent layer above the viewer catches the pointer and takes focus for
    // Escape and the tool keys. A PDF has no elements to select, so it starts on Region.
    const isPdf = document.contentType === "application/pdf";
    const inputLayer = isPdf ? document.createElement("div") : null;
    if (inputLayer) {
      inputLayer.setAttribute(INPUT_LAYER_ATTRIBUTE, "");
      inputLayer.tabIndex = -1;
      inputLayer.style.cssText = `position:fixed;inset:0;z-index:${Z_INDEX_OVERLAY - 1};cursor:crosshair;outline:none`;
    }
    let tool = isPdf ? "marquee" : "select";
    let dragStart = null;
    let activeStroke = null;
    let pendingCapture = false;
    let editorExpanded = false;
    let editorWasShown = false;
    let editorPosition = null;
    let editorDrag = null;
    let editorLayoutFrame = null;

    const resizeComment = () => {
      const maxHeight = 96;
      comment.style.height = "auto";
      const nextHeight = Math.min(comment.scrollHeight, maxHeight);
      comment.style.height = `${nextHeight}px`;
      comment.style.overflowY = comment.scrollHeight > maxHeight ? "auto" : "hidden";
      queueEditorLayout();
    };
    comment.addEventListener("input", resizeComment);

    const updateStatus = () => {
      const hasTargets = selected.size > 0 || regions.length > 0 || strokes.length > 0;
      editor.style.display = hasTargets ? "flex" : "none";
      submit.disabled = !hasTargets || pendingCapture;
      submit.style.opacity = hasTargets ? "1" : "0.45";
      adjust.disabled = !hasTargets;
      stylePanel.style.display = editorExpanded && selected.size > 0 ? "grid" : "none";
      queueEditorLayout();
      if (hasTargets && !editorWasShown) {
        editorWasShown = true;
        window.setTimeout(() => comment.focus({ preventScroll: true }), 0);
      }
    };

    const refreshToolButtons = () => {
      for (const [candidate, button] of toolButtons) {
        const active = candidate === tool;
        button.classList.toggle("bg-primary/10", active);
        button.classList.toggle("text-primary", active);
        button.classList.toggle("text-foreground", !active);
      }
      if (tool !== "select") hoverOutline.style.display = "none";
      if (tool !== "marquee") marqueeBox.style.display = "none";
      document.documentElement.setAttribute(TOOL_ATTRIBUTE, tool);
    };

    const restoreElementStyles = (target) => {
      if (target.element instanceof HTMLElement || target.element instanceof SVGElement) {
        for (const [property, baseline] of target.baselineStyles) {
          if (baseline) target.element.style.setProperty(property, baseline);
          else target.element.style.removeProperty(property);
        }
      }
    };
    const removeSelected = (target) => {
      restoreElementStyles(target);
      selected.delete(target.element);
      target.outline.remove();
      target.label.remove();
      for (const [key, change] of styleChanges) {
        if (change.targetId === target.id) styleChanges.delete(key);
      }
    };
    const addSelected = (element) => {
      if (selected.has(element)) return;
      const target = {
        id: nextId("element"),
        element,
        outline: createBox(PRIMARY, PRIMARY_FILL),
        label: createLabel(),
        baselineStyles: new Map(),
        // Last rect measured while connected; a detached node reports 0x0.
        rect: rectFromDomRect(element.getBoundingClientRect()),
      };
      selected.set(element, target);
      root.append(target.outline, target.label);
      updateSelectedVisual(target);
      if (editorExpanded) {
        stylePanel.style.display = "grid";
        syncStyleControls();
      }
    };
    const toggleSelected = (element, additive) => {
      const existing = selected.get(element);
      if (existing) {
        removeSelected(existing);
      } else {
        if (!additive) {
          for (const target of Array.from(selected.values())) removeSelected(target);
        }
        addSelected(element);
      }
      updateStatus();
    };

    const setStyleForSelected = (property, value) => {
      for (const target of selected.values()) {
        if (!(target.element instanceof HTMLElement || target.element instanceof SVGElement)) continue;
        if (!target.baselineStyles.has(property)) {
          target.baselineStyles.set(property, target.element.style.getPropertyValue(property));
        }
        const key = `${target.id}:${property}`;
        const previousValue =
          styleChanges.get(key)?.previousValue ?? getComputedStyle(target.element).getPropertyValue(property).trim();
        target.element.style.setProperty(property, value, "important");
        styleChanges.set(key, { targetId: target.id, selector: null, property, previousValue, value });
        updateSelectedVisual(target);
      }
    };

    // ---- the style editor (PickPreload.ts:1037-1258) --------------------------------------------
    const textSection = createStyleSection();
    const colorsSection = createStyleSection();
    const bordersSection = createStyleSection();
    const sizingSection = createStyleSection();
    stylePanel.append(textSection, colorsSection, bordersSection, sizingSection);

    const fontFamily = document.createElement("select");
    for (const value of ["inherit", "system-ui", "sans-serif", "serif", "monospace"]) {
      const option = document.createElement("option");
      option.value = value;
      option.textContent = value;
      fontFamily.appendChild(option);
    }
    fontFamily.addEventListener("change", () => setStyleForSelected("font-family", fontFamily.value));
    textSection.appendChild(createField("Font", fontFamily));

    const fontSize = createUnitInput("px", "16");
    fontSize.min = "1";
    fontSize.max = "300";
    fontSize.addEventListener("input", () => {
      if (fontSize.value) setStyleForSelected("font-size", `${fontSize.value}px`);
    });
    textSection.appendChild(createField("Font size", fontSize));

    const fontWeight = document.createElement("select");
    for (const value of ["300", "400", "500", "600", "700", "800", "900"]) {
      const option = document.createElement("option");
      option.value = value;
      option.textContent = value;
      fontWeight.appendChild(option);
    }
    fontWeight.addEventListener("change", () => setStyleForSelected("font-weight", fontWeight.value));
    textSection.appendChild(createField("Font weight", fontWeight));

    const lineHeight = document.createElement("input");
    lineHeight.type = "text";
    lineHeight.placeholder = "normal / 1.4";
    lineHeight.addEventListener("change", () => {
      if (lineHeight.value.trim()) setStyleForSelected("line-height", lineHeight.value.trim());
    });
    textSection.appendChild(createField("Line height", lineHeight));

    const createColorRow = (labelText, property, section) => {
      const row = document.createElement("label");
      row.className =
        "grid min-h-7 grid-cols-[82px_minmax(0,1fr)] items-center gap-2 font-sans text-xs font-medium text-muted-foreground";
      const label = document.createElement("span");
      label.textContent = labelText;
      const control = document.createElement("div");
      control.className =
        "grid h-7 grid-cols-[22px_minmax(0,1fr)] items-center gap-1 rounded-md border border-input bg-background px-1 shadow-xs";
      const color = document.createElement("input");
      color.type = "color";
      color.setAttribute("aria-label", labelText);
      color.style.cssText =
        "width:20px;height:20px;padding:0;border:0;border-radius:5px;overflow:hidden;background:transparent;cursor:pointer";
      const text = document.createElement("input");
      text.type = "text";
      text.setAttribute("aria-label", `${labelText} value`);
      text.className = "min-w-0 w-full border-0 bg-transparent font-mono text-xs text-foreground outline-none";
      color.addEventListener("input", () => {
        text.value = color.value;
        setStyleForSelected(property, color.value);
      });
      text.addEventListener("change", () => {
        const value = text.value.trim();
        if (!value) return;
        setStyleForSelected(property, value);
        if (/^#[0-9a-f]{6}$/i.test(value)) color.value = value;
      });
      control.append(color, text);
      row.append(label, control);
      section.appendChild(row);
      return { row, color, text };
    };

    const textColor = createColorRow("Text color", "color", colorsSection);
    const backgroundColor = createColorRow("Background", "background-color", colorsSection);

    const opacity = document.createElement("input");
    opacity.type = "range";
    opacity.min = "0";
    opacity.max = "1";
    opacity.step = "0.05";
    opacity.value = "1";
    opacity.style.accentColor = PRIMARY;
    opacity.addEventListener("input", () => setStyleForSelected("opacity", opacity.value));
    colorsSection.appendChild(createField("Opacity", opacity));

    const radius = createUnitInput("px", "0");
    radius.min = "0";
    radius.max = "300";
    radius.addEventListener("input", () => {
      if (radius.value) setStyleForSelected("border-radius", `${radius.value}px`);
    });
    bordersSection.appendChild(createField("Radius", radius));

    const borderColor = createColorRow("Border color", "border-color", bordersSection);

    const borderWidth = createUnitInput("px", "0");
    borderWidth.min = "0";
    borderWidth.max = "100";
    borderWidth.addEventListener("input", () => {
      if (borderWidth.value) {
        setStyleForSelected("border-style", "solid");
        setStyleForSelected("border-width", `${borderWidth.value}px`);
      }
    });
    bordersSection.appendChild(createField("Border width", borderWidth));

    const dimensions = document.createElement("div");
    dimensions.style.cssText = "display:grid;grid-template-columns:82px minmax(0,1fr);gap:8px;align-items:center";
    const dimensionLabel = document.createElement("div");
    dimensionLabel.className = "grid gap-2 font-sans text-xs font-medium text-muted-foreground";
    dimensionLabel.innerHTML = "<span>Width</span><span>Height</span>";
    const dimensionControls = document.createElement("div");
    dimensionControls.style.cssText = "position:relative;display:grid;gap:3px;padding-left:22px";
    const widthInput = createUnitInput("px", "auto");
    const heightInput = createUnitInput("px", "auto");
    styleControl(widthInput);
    styleControl(heightInput);
    const aspectLock = createButton("", "Lock aspect ratio");
    aspectLock.setAttribute("aria-pressed", "true");
    aspectLock.style.cssText +=
      ";position:absolute;left:0;top:50%;transform:translateY(-50%);width:18px;height:38px;padding:0";
    aspectLock.className += " bg-primary/10 text-primary";
    dimensionControls.append(createUnitControl(widthInput), createUnitControl(heightInput), aspectLock);
    dimensions.append(dimensionLabel, dimensionControls);
    sizingSection.appendChild(dimensions);

    let aspectLocked = true;
    let aspectRatio = 1;
    const refreshAspectButton = () => {
      aspectLock.innerHTML = aspectLocked
        ? '<svg viewBox="0 0 20 20" width="14" height="14" aria-hidden="true"><path d="M8 6.5 9.5 5A3.5 3.5 0 0 1 14.5 10l-1.5 1.5M12 13.5 10.5 15A3.5 3.5 0 0 1 5.5 10L7 8.5M7.5 12.5l5-5" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/></svg>'
        : '<svg viewBox="0 0 20 20" width="14" height="14" aria-hidden="true"><path d="m6 6 8 8M8 6.5 9.5 5A3.5 3.5 0 0 1 14 9M12 13.5 10.5 15A3.5 3.5 0 0 1 6 11" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round"/></svg>';
      aspectLock.setAttribute("aria-pressed", String(aspectLocked));
      aspectLock.classList.toggle("bg-primary/10", aspectLocked);
      aspectLock.classList.toggle("text-primary", aspectLocked);
      aspectLock.classList.toggle("bg-muted", !aspectLocked);
      aspectLock.classList.toggle("text-muted-foreground", !aspectLocked);
    };
    aspectLock.addEventListener("click", () => {
      aspectLocked = !aspectLocked;
      refreshAspectButton();
    });
    widthInput.addEventListener("input", () => {
      const width = Number(widthInput.value);
      if (!Number.isFinite(width) || width <= 0) return;
      setStyleForSelected("width", `${width}px`);
      if (aspectLocked && aspectRatio > 0) {
        const height = Math.max(1, Math.round(width / aspectRatio));
        heightInput.value = String(height);
        setStyleForSelected("height", `${height}px`);
      }
    });
    heightInput.addEventListener("input", () => {
      const height = Number(heightInput.value);
      if (!Number.isFinite(height) || height <= 0) return;
      setStyleForSelected("height", `${height}px`);
      if (aspectLocked && aspectRatio > 0) {
        const width = Math.max(1, Math.round(height * aspectRatio));
        widthInput.value = String(width);
        setStyleForSelected("width", `${width}px`);
      }
    });
    refreshAspectButton();

    const addSpacingField = (label, property, placeholder) => {
      const input = document.createElement("input");
      input.type = "text";
      input.placeholder = placeholder;
      input.addEventListener("change", () => {
        if (input.value.trim()) setStyleForSelected(property, input.value.trim());
      });
      sizingSection.appendChild(createField(label, input));
      return input;
    };
    const padding = addSpacingField("Padding", "padding", "0 0 0 0");
    const margin = addSpacingField("Margin", "margin", "0 0 0 0");
    const gap = addSpacingField("Gap", "gap", "0px");

    const syncStyleControls = () => {
      const first = selected.values().next().value;
      if (!first) return;
      const computed = getComputedStyle(first.element);
      const rect = first.element.getBoundingClientRect();
      aspectRatio = rect.height > 0 ? rect.width / rect.height : 1;
      widthInput.value = String(Math.round(rect.width));
      heightInput.value = String(Math.round(rect.height));
      fontSize.value = String(Math.round(Number.parseFloat(computed.fontSize) || 16));
      fontWeight.value = computed.fontWeight.match(/^[0-9]+$/) ? computed.fontWeight : "400";
      lineHeight.value = computed.lineHeight;
      fontFamily.value = Array.from(fontFamily.options).some((option) => option.value === computed.fontFamily)
        ? computed.fontFamily
        : "inherit";
      textColor.text.value = computed.color;
      backgroundColor.text.value = computed.backgroundColor;
      borderColor.text.value = computed.borderColor;
      opacity.value = computed.opacity;
      radius.value = String(Math.round(Number.parseFloat(computed.borderRadius) || 0));
      borderWidth.value = String(Math.round(Number.parseFloat(computed.borderWidth) || 0));
      padding.value = computed.padding;
      margin.value = computed.margin;
      gap.value = computed.gap === "normal" ? "0px" : computed.gap;
    };

    // ---- the tool bar (PickPreload.ts:1260-1275) -------------------------------------------------
    const tools = [
      ["select", "Select", "Select elements (V)"],
      ["marquee", "Region", "Draw a region or marquee-select elements (R)"],
      ["draw", "Draw", "Draw freehand (D)"],
      ["erase", "Erase", "Remove an annotation target (E)"],
    ];
    for (const [candidate, label, title] of tools) {
      const button = createButton(label, title);
      button.className += " h-8 px-2.5 text-sm";
      button.addEventListener("click", () => {
        tool = candidate;
        refreshToolButtons();
      });
      toolButtons.set(candidate, button);
      toolbar.appendChild(button);
    }

    // ---- editor placement (PickPreload.ts:1277-1411) ----------------------------------------------
    const clampEditorPosition = (left, top) => {
      const edge = 8;
      const rect = editor.getBoundingClientRect();
      return {
        left: Math.min(Math.max(edge, left), Math.max(edge, window.innerWidth - rect.width - edge)),
        top: Math.min(Math.max(edge, top), Math.max(edge, window.innerHeight - rect.height - edge)),
      };
    };
    const applyEditorPosition = (position) => {
      const clamped = clampEditorPosition(position.left, position.top);
      editor.style.left = `${clamped.left}px`;
      editor.style.top = `${clamped.top}px`;
      editor.style.right = "auto";
      editor.style.bottom = "auto";
      if (editorExpanded) editorPosition = clamped;
    };
    const getAnnotationBounds = () =>
      unionRects(
        [
          ...Array.from(selected.values(), (target) => visibleElementRect(target.element)).filter(
            (rect) => rect.width > 0 && rect.height > 0,
          ),
          ...regions.map((region) => region.rect),
          ...strokes.map((stroke) => stroke.bounds),
        ],
        0,
      );
    const positionCompactEditor = () => {
      const bounds = getAnnotationBounds();
      if (!bounds) return;
      const editorRect = editor.getBoundingClientRect();
      const space = 8;
      const candidates = [
        { left: bounds.x + bounds.width + space, top: bounds.y },
        { left: bounds.x - editorRect.width - space, top: bounds.y },
        { left: bounds.x + bounds.width - editorRect.width, top: bounds.y + bounds.height + space },
        { left: bounds.x + bounds.width - editorRect.width, top: bounds.y - editorRect.height - space },
      ];
      const overflow = (position) =>
        Math.max(0, -position.left) +
        Math.max(0, -position.top) +
        Math.max(0, position.left + editorRect.width - window.innerWidth) +
        Math.max(0, position.top + editorRect.height - window.innerHeight);
      const best = candidates.reduce((current, candidate) => (overflow(candidate) < overflow(current) ? candidate : current));
      applyEditorPosition(best);
    };
    function queueEditorLayout() {
      if (editorLayoutFrame !== null) window.cancelAnimationFrame(editorLayoutFrame);
      editorLayoutFrame = window.requestAnimationFrame(() => {
        editorLayoutFrame = null;
        if (editor.style.display === "none") return;
        if (editorExpanded && editorPosition) applyEditorPosition(editorPosition);
        else positionCompactEditor();
      });
    }

    adjust.addEventListener("click", () => {
      if (selected.size === 0) return;
      if (!editorExpanded) {
        const rect = editor.getBoundingClientRect();
        editorExpanded = true;
        editorPosition = { left: rect.left, top: rect.top };
        stylePanel.style.display = selected.size > 0 ? "grid" : "none";
        dragHandle.style.display = "block";
        adjust.setAttribute("aria-expanded", "true");
        adjust.title = "Collapse annotation editor";
        adjust.setAttribute("aria-label", "Collapse annotation editor");
        if (selected.size > 0) syncStyleControls();
      } else {
        editorExpanded = false;
        editorPosition = null;
        stylePanel.style.display = "none";
        dragHandle.style.display = "none";
        adjust.setAttribute("aria-expanded", "false");
        adjust.title = "Expand annotation editor";
        adjust.setAttribute("aria-label", "Expand annotation editor");
      }
      queueEditorLayout();
    });

    const onEditorPointerDown = (event) => {
      if (event.button !== 0 || !editorExpanded) return;
      const rect = editor.getBoundingClientRect();
      editorDrag = { pointerId: event.pointerId, offsetX: event.clientX - rect.left, offsetY: event.clientY - rect.top };
      dragHandle.setPointerCapture(event.pointerId);
      dragHandle.style.cursor = "grabbing";
      event.preventDefault();
      event.stopPropagation();
    };
    const onEditorPointerMove = (event) => {
      if (!editorDrag || editorDrag.pointerId !== event.pointerId) return;
      applyEditorPosition({ left: event.clientX - editorDrag.offsetX, top: event.clientY - editorDrag.offsetY });
      event.preventDefault();
      event.stopPropagation();
    };
    const onEditorPointerUp = (event) => {
      if (!editorDrag || editorDrag.pointerId !== event.pointerId) return;
      editorDrag = null;
      dragHandle.style.cursor = "grab";
      if (dragHandle.hasPointerCapture(event.pointerId)) dragHandle.releasePointerCapture(event.pointerId);
      event.preventDefault();
      event.stopPropagation();
    };
    dragHandle.addEventListener("pointerdown", onEditorPointerDown);
    dragHandle.addEventListener("pointermove", onEditorPointerMove);
    dragHandle.addEventListener("pointerup", onEditorPointerUp);
    dragHandle.addEventListener("pointercancel", onEditorPointerUp);

    const repaint = () => {
      for (const target of selected.values()) updateSelectedVisual(target);
      queueEditorLayout();
    };
    const onScroll = () => {
      // A detached element's last rect no longer matches what is on screen once the page scrolls.
      for (const target of selected.values()) {
        if (!target.element.isConnected) target.rect = { x: 0, y: 0, width: 0, height: 0 };
      }
      repaint();
    };
    // A scrollbar appearing narrows the viewport without a window resize.
    const rootResizeObserver = new ResizeObserver(repaint);

    // ---- targets: erase, marquee, pointer (PickPreload.ts:1427-1612) -----------------------------
    const removeTargetAtPoint = (x, y) => {
      for (const target of Array.from(selected.values()).reverse()) {
        const rect = target.element.getBoundingClientRect();
        if (x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom) {
          removeSelected(target);
          updateStatus();
          return true;
        }
      }
      const regionIndex = regions.findIndex(
        (region) =>
          x >= region.rect.x &&
          x <= region.rect.x + region.rect.width &&
          y >= region.rect.y &&
          y <= region.rect.y + region.rect.height,
      );
      if (regionIndex >= 0) {
        const [removed] = regions.splice(regionIndex, 1);
        root.querySelector(`[data-region-id="${removed?.id}"]`)?.remove();
        updateStatus();
        return true;
      }
      const strokeIndex = strokes.findIndex(
        (stroke) =>
          x >= stroke.bounds.x &&
          x <= stroke.bounds.x + stroke.bounds.width &&
          y >= stroke.bounds.y &&
          y <= stroke.bounds.y + stroke.bounds.height,
      );
      if (strokeIndex >= 0) {
        const [removed] = strokes.splice(strokeIndex, 1);
        svg.querySelector(`[data-stroke-id="${removed?.id}"]`)?.remove();
        updateStatus();
        return true;
      }
      return false;
    };

    const selectElementsInRect = (rect) => {
      const candidates = Array.from(document.querySelectorAll("body *"))
        .filter((element) => !isAnnotationNode(element))
        .map((element) => ({ element, rect: element.getBoundingClientRect() }))
        .filter(({ rect: candidate }) => {
          if (candidate.width < 2 || candidate.height < 2) return false;
          return !(
            candidate.right < rect.x ||
            candidate.left > rect.x + rect.width ||
            candidate.bottom < rect.y ||
            candidate.top > rect.y + rect.height
          );
        })
        .filter(({ element, rect: candidate }) => {
          const centerX = candidate.left + candidate.width / 2;
          const centerY = candidate.top + candidate.height / 2;
          return (
            centerX >= rect.x &&
            centerX <= rect.x + rect.width &&
            centerY >= rect.y &&
            centerY <= rect.y + rect.height &&
            (element.children.length === 0 ||
              element instanceof HTMLButtonElement ||
              element instanceof HTMLAnchorElement ||
              element.getAttribute("role") === "button")
          );
        })
        .sort((left, right) => left.rect.width * left.rect.height - right.rect.width * right.rect.height)
        .slice(0, MAX_MARQUEE_ELEMENTS);
      for (const candidate of candidates) addSelected(candidate.element);
      return candidates.length;
    };

    const clearHoverOutline = () => {
      hoverOutline.style.display = "none";
    };

    const onPointerMove = (event) => {
      if (isAnnotationNode(event.target)) {
        clearHoverOutline();
        return;
      }
      if (tool === "select" && dragStart === null) {
        const target = pickFromPoint(event.clientX, event.clientY);
        if (target) positionBox(hoverOutline, visibleElementRect(target));
        else clearHoverOutline();
        return;
      }
      clearHoverOutline();
      if (tool === "marquee" && dragStart) {
        positionBox(marqueeBox, normalizeRect(dragStart.x, dragStart.y, event.clientX, event.clientY));
        return;
      }
      if (tool === "draw" && activeStroke) {
        const closedPath = addStrokePoint(activeStroke.geometry, { x: event.clientX, y: event.clientY });
        activeStroke.target.bounds = strokeBounds(activeStroke.geometry, activeStroke.target.width);
        if (closedPath !== null) {
          activeStroke.path.setAttribute("d", closedPath);
          activeStroke.path = activeStroke.group.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "path"));
        }
        activeStroke.path.setAttribute("d", openStrokePath(activeStroke.geometry));
      }
    };

    const onPointerDown = (event) => {
      if (event.button !== 0 || isAnnotationNode(event.target)) return;
      event.preventDefault();
      event.stopPropagation();
      if (tool === "select") {
        const target = pickFromPoint(event.clientX, event.clientY);
        if (target) toggleSelected(target, event.shiftKey);
        return;
      }
      if (tool === "erase") {
        removeTargetAtPoint(event.clientX, event.clientY);
        return;
      }
      dragStart = { x: event.clientX, y: event.clientY };
      if (tool === "draw") {
        const geometry = startStroke(dragStart);
        const stroke = {
          id: nextId("stroke"),
          color: theme?.primary ?? "#2563eb",
          width: 4,
          points: geometry.points,
          bounds: { x: dragStart.x, y: dragStart.y, width: 1, height: 1 },
        };
        const group = document.createElementNS("http://www.w3.org/2000/svg", "g");
        group.setAttribute(OVERLAY_ATTRIBUTE, "");
        group.setAttribute("data-stroke-id", stroke.id);
        group.setAttribute("fill", "none");
        group.setAttribute("stroke", stroke.color);
        group.setAttribute("stroke-width", String(stroke.width));
        group.setAttribute("stroke-linecap", "round");
        group.setAttribute("stroke-linejoin", "round");
        const path = group.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "path"));
        svg.appendChild(group);
        activeStroke = { target: stroke, geometry, group, path };
      }
    };

    const onPointerUp = (event) => {
      if (!dragStart) return;
      event.preventDefault();
      event.stopPropagation();
      if (tool === "marquee") {
        const rect = normalizeRect(dragStart.x, dragStart.y, event.clientX, event.clientY);
        marqueeBox.style.display = "none";
        if (isUsableRect(rect)) {
          const found = selectElementsInRect(rect);
          if (found === 0) {
            const region = { id: nextId("region"), rect };
            regions.push(region);
            const regionBox = createBox(PRIMARY, "color-mix(in srgb, var(--ochre-primary) 6%, transparent)");
            regionBox.setAttribute("data-region-id", region.id);
            positionBox(regionBox, rect);
            root.appendChild(regionBox);
          }
        }
      } else if (tool === "draw" && activeStroke) {
        if (activeStroke.target.points.length > 1) strokes.push(activeStroke.target);
        else activeStroke.group.remove();
        activeStroke = null;
      }
      dragStart = null;
      updateStatus();
    };

    const onClick = (event) => {
      if (isAnnotationNode(event.target)) return;
      event.preventDefault();
      event.stopPropagation();
    };

    const stopAtOverlay = (event) => event.stopPropagation();
    // Focus moving from the page into the overlay targets the page element, so the host never sees it.
    const onFocusOutToOverlay = (event) => {
      if (event.relatedTarget instanceof Element && isAnnotationNode(event.relatedTarget)) event.stopPropagation();
    };

    // Page popovers and modal dialogs sit in the top layer above any z-index, and a modal makes
    // everything outside it inert, so the overlay is shown last and lives inside the topmost modal.
    // Modals in the order they opened, since DOM order does not say which one blocks the rest.
    const openedModals = [];
    const raiseOverlay = () => {
      const focused = shadowRoot.activeElement;
      const parent =
        document.activeElement?.closest("dialog:modal") ??
        openedModals.findLast((dialog) => dialog.matches(":modal")) ??
        Array.from(document.querySelectorAll("dialog:modal")).at(-1) ??
        document.documentElement;
      if (host.parentElement !== parent) parent.appendChild(host);
      if (host.matches(":popover-open")) host.hidePopover();
      host.showPopover();
      if (focused instanceof HTMLElement && !focused.matches(":focus")) focused.focus({ preventScroll: true });
    };
    const onPageToggle = (event) => {
      const target = event.target;
      if (target === host) return;
      if (target instanceof HTMLDialogElement) {
        const index = openedModals.indexOf(target);
        if (index !== -1) openedModals.splice(index, 1);
        if (target.matches(":modal")) openedModals.push(target);
      }
      raiseOverlay();
    };
    // Removing an open dialog hides the overlay inside it without a toggle event.
    const detachObserver = new MutationObserver(() => {
      if (!host.isConnected || !host.matches(":popover-open")) raiseOverlay();
    });

    const onPointerOut = (event) => {
      if (event.relatedTarget === null) clearHoverOutline();
    };
    const onWindowBlur = () => clearHoverOutline();

    const restoreStyles = () => {
      for (const target of selected.values()) restoreElementStyles(target);
    };

    // ---- finishing (PickPreload.ts:1676-1846) -------------------------------------------------------
    // After a submit the promise has settled already; this resolve then changes nothing. (T3's
    // `teardown(notifyMain)` told the main process only on a cancel, which the promise does here.)
    const teardown = () => {
      if (finished) return;
      finished = true;
      rootResizeObserver.disconnect();
      restoreStyles();
      window.removeEventListener("pointermove", onPointerMove, true);
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("pointerup", onPointerUp, true);
      window.removeEventListener("pointerout", onPointerOut, true);
      window.removeEventListener("click", onClick, true);
      window.removeEventListener("blur", onWindowBlur);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", repaint);
      for (const type of ["keydown", "keypress", "keyup"]) window.removeEventListener(type, isolateOverlayKey, true);
      dragHandle.removeEventListener("pointerdown", onEditorPointerDown);
      dragHandle.removeEventListener("pointermove", onEditorPointerMove);
      dragHandle.removeEventListener("pointerup", onEditorPointerUp);
      dragHandle.removeEventListener("pointercancel", onEditorPointerUp);
      for (const type of PAGE_ISOLATED_EVENTS) host.removeEventListener(type, stopAtOverlay);
      window.removeEventListener("toggle", onPageToggle, true);
      detachObserver.disconnect();
      document.documentElement.removeEventListener("focusout", onFocusOutToOverlay);
      if (editorLayoutFrame !== null) window.cancelAnimationFrame(editorLayoutFrame);
      document.documentElement.removeAttribute(TOOL_ATTRIBUTE);
      document.adoptedStyleSheets = document.adoptedStyleSheets.filter((sheet) => sheet !== cursorSheet);
      inputLayer?.remove();
      host.remove();
      if (globalThis[CONTROL] === control) delete globalThis[CONTROL];
      resolve({ status: "cancelled" });
    };

    const onKeyDown = (event) => {
      if (event.key === "Escape" && !event.isComposing) {
        event.preventDefault();
        event.stopPropagation();
        teardown();
        return;
      }
      if (shadowRoot.activeElement?.matches("input, textarea, select")) return;
      if (event.key === "v") tool = "select";
      else if (event.key === "r") tool = "marquee";
      else if (event.key === "d") tool = "draw";
      else if (event.key === "e") tool = "erase";
      else return;
      refreshToolButtons();
    };

    const submitAnnotation = (submission) => {
      if (submission === "send" && !sendEnabled) return;
      if (pendingCapture || (selected.size === 0 && regions.length === 0 && strokes.length === 0)) return;
      pendingCapture = true;
      submit.disabled = true;
      submit.textContent = "Capturing…";
      // Snapshot the submitted comment before context lookup lets the user edit it.
      const submittedComment = comment.value.trim();
      const submittedRegions = [...regions];
      const submittedStrokes = [...strokes];
      const submittedStyleChanges = Array.from(styleChanges.values(), (change) => ({ ...change }));
      void Promise.all(
        Array.from(selected.values()).map(async (target) => {
          const element = await captureElement(target.element);
          for (const change of submittedStyleChanges) {
            if (change.targetId === target.id && element.selector !== null) change.selector = element.selector;
          }
          return {
            id: target.id,
            element,
            rect: target.element.isConnected ? rectFromDomRect(target.element.getBoundingClientRect()) : target.rect,
          };
        }),
      )
        .then((elements) => {
          // A late submit must not reach a replacement pick's listener.
          if (finished) return;
          const annotation = {
            id: nextId("annotation"),
            pageUrl: location.href,
            pageTitle: document.title?.trim() || null,
            comment: submittedComment,
            elements,
            regions: submittedRegions,
            strokes: submittedStrokes,
            styleChanges: submittedStyleChanges,
            screenshot: null,
            createdAt: new Date().toISOString(),
          };
          editor.style.display = "none";
          toolbar.style.display = "none";
          hoverOutline.style.display = "none";
          const screenshotRect = unionRects([
            ...elements.map((target) => target.rect),
            ...submittedRegions.map((region) => region.rect),
            ...submittedStrokes.map((stroke) => stroke.bounds),
          ]);
          // The overlay stays up (its marks are in the screenshot) until the host calls finish().
          resolve({
            status: "submitted",
            annotation,
            cropRect: screenshotRect,
            submission: submission === "send" && !sendEnabled ? "attach" : submission,
            // The host crops a viewport capture, whose pixels are CSS px × this.
            devicePixelRatio: window.devicePixelRatio,
          });
        })
        .catch(() => {
          teardown();
        });
    };
    submit.addEventListener("click", (event) => {
      if (event.isTrusted) submitAnnotation("attach");
    });
    const handleOverlayKey = (event) => {
      if (event.type !== "keydown") return;
      onKeyDown(event);
      if (event.cancelBubble) return;
      const submission = shadowRoot.activeElement === comment ? resolveAnnotationSubmission(event, sendEnabled) : null;
      if (!submission) return;
      event.preventDefault();
      submitAnnotation(submission);
    };
    // Keys typed into the overlay never reach the page's capture listeners (the closed shadow
    // root retargets them to the host, hiding that they edit text). (PickPreload.ts:245-253)
    const isolateOverlayKey = (event) => {
      if (!(event.target instanceof Element) || !isAnnotationNode(event.target)) return;
      handleOverlayKey(event);
      event.stopImmediatePropagation();
    };
    for (const type of ["keydown", "keypress", "keyup"]) window.addEventListener(type, isolateOverlayKey, true);

    window.addEventListener("pointermove", onPointerMove, { capture: true, passive: false });
    window.addEventListener("pointerdown", onPointerDown, { capture: true, passive: false });
    window.addEventListener("pointerup", onPointerUp, { capture: true, passive: false });
    window.addEventListener("pointerout", onPointerOut, { capture: true, passive: true });
    window.addEventListener("click", onClick, { capture: true, passive: false });
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("keydown", onKeyDown, { capture: true });
    window.addEventListener("scroll", onScroll, { capture: true, passive: true });
    window.addEventListener("resize", repaint, { passive: true });
    // Bubble phase, so the overlay's own handlers still see these events.
    for (const type of PAGE_ISOLATED_EVENTS) host.addEventListener(type, stopAtOverlay, { passive: true });
    document.documentElement.addEventListener("focusout", onFocusOutToOverlay);
    if (inputLayer) {
      document.documentElement.appendChild(inputLayer);
      inputLayer.focus({ preventScroll: true });
    }
    raiseOverlay();
    window.addEventListener("toggle", onPageToggle, true);
    detachObserver.observe(document.documentElement, { childList: true, subtree: true });
    rootResizeObserver.observe(document.documentElement);
    refreshToolButtons();
    updateStatus();

    // What the host calls: `cancel()` (the toolbar button, T3's cancelPickElement) and
    // `finish()` (T3's ANNOTATION_CAPTURED: the screenshot is taken).
    const control = { teardown, cancel: () => teardown(), finish: () => teardown() };
    globalThis[CONTROL] = control;
  });
})
