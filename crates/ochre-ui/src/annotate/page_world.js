// The page's own half of Ochre's Annotate tool: what T3 runs in the page's JavaScript world
// (apps/desktop/src/preview/PageWorld.ts, installPageWorld) because React's fibers cannot be
// reached from the isolated overlay. It answers one question: given an element, what does the
// agent need to know about it (T3's `getElementContext`, react-grab 0.1.44 `primitives`).
//
// The overlay lives in an isolated world and hands an element over by dispatching a composed
// event on it; this script reads the element off the event's path and answers on `window` with
// a JSON string (only primitives cross between worlds).
//
// Ports from react-grab 0.1.44 (dist/primitives.js, dist/freeze-updates-*.js). Names in the
// comments are react-grab's minified ones, to find the original again.
//
// Not ported: bippy's DevTools hook (react-grab installs a hook so it can call
// findFiberByHostInstance; this reads the fiber off the element, which React 16.13 and later
// keep), `Xt` (React's describeNativeComponentFrame, which gives a component's definition
// site) and source map symbolication. T3 only sends `stack[0]` (a host element's own frame
// carries no file) so those frames never reach the agent.
(function (nonce) {
  "use strict";
  const KEY = Symbol.for("ochre.annotate.pageWorld");
  const previous = window[KEY];
  if (previous) previous();

  // ---- selector (primitives.js H, B, V, P and the finder helpers) ------------------------

  const MAX_CANDIDATES = 1e4; // `u`
  const STABLE_ATTRIBUTES = new Set(["role", "name", "aria-label", "rel", "href"]); // `te`
  const IDENTIFYING_ATTRIBUTES = new Set([
    "data-testid", "data-test-id", "data-test", "data-cy", "data-qa",
    "aria-label", "role", "name", "title", "alt",
  ]); // `L`

  // `x`: a name made of real-looking words (not a generated hash).
  const isWordLike = (name) => {
    if (!/^[a-z-]{3,}$/i.test(name)) return false;
    for (const part of name.split(/-|[A-Z]/)) {
      if (part.length <= 2 || /[^aeiou]{4,}/i.test(part)) return false;
    }
    return true;
  };
  // `S`
  const isStableAttribute = (name, value) => {
    const nameOk = STABLE_ATTRIBUTES.has(name) || (name.startsWith("data-") && isWordLike(name));
    const valueOk =
      (isWordLike(value) && value.length < 100) ||
      (value.startsWith("#") && isWordLike(value.slice(1)));
    return nameOk && valueOk;
  };
  const cssEscape = (value) =>
    typeof CSS !== "undefined" && typeof CSS.escape === "function"
      ? CSS.escape(value)
      : value.replace(/[^a-zA-Z0-9_-]/g, (c) => "\\" + c); // `F`

  // `C`: candidate names of a path, element first, joined parent-first.
  const joinPath = (path) => {
    let selector = path[0].name;
    for (let i = 1; i < path.length; i++) selector = path[i].name + " > " + selector;
    return selector;
  };
  const penalty = (path) => path.reduce((sum, part) => sum + part.penalty, 0); // `w`
  // `E`: position among element siblings (of the same tag when given).
  const siblingIndex = (element, tag) => {
    const parent = element.parentNode;
    if (!parent) return undefined;
    let node = parent.firstChild;
    if (!node) return undefined;
    let index = 0;
    while (node) {
      if (node.nodeType === Node.ELEMENT_NODE && (tag === undefined || node.tagName.toLowerCase() === tag)) index++;
      if (node === element) break;
      node = node.nextSibling;
    }
    return index;
  };
  const nthChild = (tag, n) => (tag === "html" ? "html" : tag + ":nth-child(" + n + ")"); // `D`
  const nthOfType = (tag, n) => (tag === "html" ? "html" : tag + ":nth-of-type(" + n + ")"); // `O`

  // `k`: the ways one element can be named, cheapest first.
  const candidatesFor = (element, attributeFilter) => {
    const names = [];
    const id = element.getAttribute("id");
    const tag = element.tagName.toLowerCase();
    if (id && isWordLike(id)) names.push({ name: "#" + cssEscape(id), penalty: 0 });
    for (const cls of element.classList) {
      if (isWordLike(cls)) names.push({ name: "." + cssEscape(cls), penalty: 1 });
    }
    for (const attribute of element.attributes) {
      if (attributeFilter(attribute.name, attribute.value)) {
        names.push({
          name: "[" + cssEscape(attribute.name) + '="' + cssEscape(attribute.value) + '"]',
          penalty: 2,
        });
      }
    }
    names.push({ name: tag, penalty: 5 });
    const ofType = siblingIndex(element, tag);
    if (ofType !== undefined) names.push({ name: nthOfType(tag, ofType), penalty: 10 });
    const child = siblingIndex(element);
    if (child !== undefined) names.push({ name: nthChild(tag, child), penalty: 50 });
    return names;
  };
  // `A`: the product of the levels' candidates, at most `limit` paths.
  const combinations = (levels, limit = MAX_CANDIDATES, prefix = []) => {
    if (limit <= 0) return [];
    if (levels.length === 0) return [prefix];
    const out = [];
    for (const candidate of levels[0]) {
      const room = limit - out.length;
      if (room <= 0) break;
      out.push(...combinations(levels.slice(1), room, [...prefix, candidate]));
    }
    return out;
  };
  // `j`: the tree a selector is searched in: the element's shadow root, else the document.
  const searchRoot = (scope, element) => {
    const root = element.getRootNode?.();
    return root instanceof ShadowRoot ? root : scope.nodeType === Node.DOCUMENT_NODE ? scope : scope.ownerDocument;
  };
  const isUnique = (path, root) => root.querySelectorAll(joinPath(path)).length === 1; // `M`
  // `N`: the nth-of-type chain up to the root, when the search ran out of time.
  const typeChain = (element, root) => {
    let node = element;
    const path = [];
    while (node && node !== root) {
      const tag = node.tagName.toLowerCase();
      const index = siblingIndex(node, tag);
      if (index === undefined) return undefined;
      path.push({ name: nthOfType(tag, index), penalty: 10 });
      node = node.parentElement;
    }
    return isUnique(path, root) ? path : undefined;
  };
  // `P`: the cheapest unique selector found within `timeout` ms.
  const findSelector = (element, scope, timeout, attributeFilter) => {
    if (element.nodeType !== Node.ELEMENT_NODE) throw new Error("Can't generate CSS selector for non-element node type.");
    if (element.tagName.toLowerCase() === "html") return "html";
    const root = searchRoot(scope, element);
    const started = Date.now();
    const levels = [];
    let node = element;
    let depth = 0;
    let found;
    while (node && node !== root && !found) {
      levels.push(candidatesFor(node, attributeFilter));
      node = node.parentElement;
      depth++;
      if (depth >= 3) {
        const paths = combinations(levels);
        paths.sort((a, b) => penalty(a) - penalty(b));
        for (const path of paths) {
          if (Date.now() - started > timeout) {
            const chain = typeChain(element, root);
            if (!chain) throw new Error("Timeout: Can't find a unique selector after " + timeout + "ms");
            return joinPath(chain);
          }
          if (isUnique(path, root)) {
            found = path;
            break;
          }
        }
      }
    }
    if (!found && depth < 3) {
      const paths = combinations(levels);
      paths.sort((a, b) => penalty(a) - penalty(b));
      for (const path of paths) {
        if (Date.now() - started > timeout) break;
        if (isUnique(path, root)) {
          found = path;
          break;
        }
      }
    }
    if (!found) throw new Error("Selector was not found.");
    return joinPath(found);
  };
  const bodyOf = (element) => element.ownerDocument.body ?? element.ownerDocument.documentElement; // `I`
  const validValue = (value) => value.length > 0 && value.length <= 120; // `R`
  const matchesOnly = (element, selector) => {
    try {
      const all = element.ownerDocument.querySelectorAll(selector);
      return all.length === 1 && all[0] === element;
    } catch {
      return false;
    }
  }; // `z`
  // `B`: an id or a test attribute that is unique on its own.
  const stableSelector = (element) => {
    if (element instanceof HTMLElement && element.id) {
      const byId = "#" + cssEscape(element.id);
      if (matchesOnly(element, byId)) return byId;
    }
    for (const name of IDENTIFYING_ATTRIBUTES) {
      const value = element.getAttribute(name);
      if (!value || !validValue(value)) continue;
      const bare = "[" + name + "=" + JSON.stringify(value) + "]";
      if (matchesOnly(element, bare)) return bare;
      const tagged = element.tagName.toLowerCase() + bare;
      if (matchesOnly(element, tagged)) return tagged;
    }
    return null;
  };
  // `V`: the nth-child path, when nothing shorter is unique.
  const pathSelector = (element) => {
    const parts = [];
    const body = bodyOf(element);
    let node = element;
    while (node) {
      if (node instanceof HTMLElement && node.id) {
        parts.unshift("#" + cssEscape(node.id));
        break;
      }
      const parent = node.parentElement;
      if (!parent) {
        parts.unshift(node.tagName.toLowerCase());
        break;
      }
      const at = Array.from(parent.children).indexOf(node);
      parts.unshift(node.tagName.toLowerCase() + ":nth-child(" + (at >= 0 ? at + 1 : 1) + ")");
      if (parent === body) {
        parts.unshift(body.tagName.toLowerCase());
        break;
      }
      node = parent;
    }
    return parts.join(" > ");
  };
  // `H`
  const selectorOf = (element) => {
    const stable = stableSelector(element);
    if (stable) return stable;
    try {
      const found = findSelector(element, bodyOf(element), 200, (name, value) =>
        isStableAttribute(name, value) || (IDENTIFYING_ATTRIBUTES.has(name) && validValue(value)),
      );
      if (found) return found;
    } catch {}
    return pathSelector(element);
  };

  // ---- html preview (freeze-updates.js Vr, Lr, Rr, zr, k) --------------------------------

  const clip = (text, max) => (text.length > max ? text.slice(0, max) + "..." : text); // `k`
  const TEXT_ATTRIBUTES = new Set([
    "id", "data-testid", "aria-label", "href", "src", "alt", "type", "name", "placeholder",
    "role", "for", "action", "method", "title", "disabled", "checked", "readonly", "required",
    "selected", "open",
  ]); // `pe`
  const tagOf = (element) => (element.tagName || "").toLowerCase(); // `f`
  // `Lr`: the attributes worth showing, class last.
  const attributesOf = (element) => {
    const kept = [];
    const others = [];
    let className = "";
    for (const { name, value } of element.attributes) {
      if (name.startsWith("data-react-grab-")) continue;
      if (name === "class" || name === "className" || name === "style") {
        if (name !== "style" && value) className = ' class="' + clip(value, 15) + '"';
        continue;
      }
      if (TEXT_ATTRIBUTES.has(name)) kept.push(value ? " " + name + '="' + value + '"' : " " + name);
      else if (value) others.push(" " + name + '="' + clip(value, 15) + '"');
    }
    return kept.join("") + others.join("") + className;
  };
  // `Rr`: the element's own text.
  const ownText = (element) => {
    let text = "";
    for (const node of element.childNodes) {
      if (node.nodeType === Node.TEXT_NODE) {
        const part = node.textContent?.trim() ?? "";
        if (part) text += (text ? " " : "") + part;
      }
    }
    return text;
  };
  // `zr`
  const childSummary = (children) =>
    children.length === 0
      ? ""
      : children.length <= 2
        ? children.map((child) => "<" + tagOf(child) + " ...>").join("\n  ")
        : "(" + children.length + " elements)";
  // `Vr`
  const htmlPreview = (element) => {
    const tag = tagOf(element);
    const attributes = attributesOf(element);
    const text = ownText(element);
    const before = [];
    const after = [];
    let seenText = false;
    for (const node of element.childNodes) {
      if (node.nodeType === Node.COMMENT_NODE) continue;
      if (node.nodeType === Node.TEXT_NODE) {
        if (node.textContent && node.textContent.trim().length > 0) seenText = true;
      } else if (node instanceof Element) {
        (seenText ? after : before).push(node);
      }
    }
    let body = "";
    const first = childSummary(before);
    if (first) body += "\n  " + first;
    if (text.length > 0) body += "\n  " + clip(text, 100);
    const last = childSummary(after);
    if (last) body += "\n  " + last;
    return body.length > 0 ? "<" + tag + attributes + ">" + body + "\n</" + tag + ">" : "<" + tag + attributes + " />";
  };

  // ---- computed styles (primitives.js Y, q, K) --------------------------------------------

  const STYLE_PROPERTIES =
    "display.position.top.right.bottom.left.z-index.overflow.overflow-x.overflow-y.width.height.min-width.min-height.max-width.max-height.margin-top.margin-right.margin-bottom.margin-left.padding-top.padding-right.padding-bottom.padding-left.flex-direction.flex-wrap.justify-content.align-items.align-self.align-content.flex-grow.flex-shrink.flex-basis.order.gap.row-gap.column-gap.grid-template-columns.grid-template-rows.grid-template-areas.font-family.font-size.font-weight.font-style.line-height.letter-spacing.text-align.text-decoration-line.text-decoration-style.text-transform.text-overflow.text-shadow.white-space.word-break.overflow-wrap.vertical-align.color.background-color.background-image.background-position.background-size.background-repeat.border-top-width.border-right-width.border-bottom-width.border-left-width.border-top-style.border-right-style.border-bottom-style.border-left-style.border-top-color.border-right-color.border-bottom-color.border-left-color.border-top-left-radius.border-top-right-radius.border-bottom-left-radius.border-bottom-right-radius.box-shadow.opacity.transform.filter.backdrop-filter.object-fit.object-position".split(".");
  // `U`: a border's style and colour mean nothing when its width is zero.
  const BORDER_SIDE = new Map(
    ["top", "right", "bottom", "left"].flatMap((side) => [
      ["border-" + side + "-style", side],
      ["border-" + side + "-color", side],
    ]),
  );
  let baselineFrame = null; // `W`
  const baselines = new Map(); // `G`
  // `K`: a hidden iframe, so an element's styles can be compared with its tag's defaults.
  const frame = () => {
    if (baselineFrame) return baselineFrame;
    baselineFrame = document.createElement("iframe");
    baselineFrame.style.cssText = "position:fixed;left:-9999px;width:0;height:0;border:none;visibility:hidden;";
    document.body.appendChild(baselineFrame);
    return baselineFrame;
  };
  // `q`
  const defaultsOf = (tag) => {
    const known = baselines.get(tag);
    if (known) return known;
    const holder = frame();
    const doc = holder.contentDocument;
    const probe = doc.createElement(tag);
    doc.body.appendChild(probe);
    const computed = holder.contentWindow.getComputedStyle(probe);
    const values = new Map();
    for (const property of STYLE_PROPERTIES) {
      const value = computed.getPropertyValue(property);
      if (value) values.set(property, value);
    }
    probe.remove();
    baselines.set(tag, values);
    return values;
  };
  const zeroBorder = (property, computed) => {
    const side = BORDER_SIDE.get(property);
    if (!side) return false;
    const width = computed.getPropertyValue("border-" + side + "-width");
    return width === "0px" || width === "0";
  }; // `J`
  // `Y`
  const stylesOf = (element) => {
    const defaults = defaultsOf(element.tagName.toLowerCase());
    const computed = getComputedStyle(element);
    const lines = [];
    for (const property of STYLE_PROPERTIES) {
      const value = computed.getPropertyValue(property);
      if (value && value !== defaults.get(property) && !zeroBorder(property, computed)) {
        lines.push(property + ": " + value + ";");
      }
    }
    const className = element.getAttribute("class")?.trim();
    const body = lines.join("\n");
    return className ? (body ? "className: " + className + "\n\n" + body : "className: " + className) : body;
  };
  const disposeBaselines = () => {
    baselineFrame?.remove();
    baselineFrame = null;
    baselines.clear();
  }; // `X`

  // ---- React: component name and stack (freeze-updates.js b, N, v, ur, wr, Qt) ------------

  const SKIPPED_PREFIXES = ["_", "$", "motion.", "styled.", "chakra.", "ark.", "Primitive.", "Slot."]; // `ar`
  const SKIPPED_NAMES = new Set(
    "AppRouter.AppRouterAnnouncer.AppDevOverlay.AppDevOverlayErrorBoundary.ClientPageRoot.ClientSegmentRoot.DevRootHTTPAccessFallbackBoundary.ErrorBoundary.ErrorBoundaryHandler.GracefulDegradeBoundary.HTTPAccessErrorFallback.HTTPAccessFallbackBoundary.HTTPAccessFallbackErrorBoundary.HandleRedirect.Head.HistoryUpdater.HotReload.InnerLayoutRouter.InnerScrollAndFocusHandler.InnerScrollAndFocusHandlerOld.InnerScrollAndMaybeFocusHandler.InnerScrollHandlerNew.LoadableComponent.LoadingBoundary.LoadingBoundaryProvider.NotAllowedRootHTTPFallbackError.OfflineProvider.OuterLayoutRouter.RedirectBoundary.RedirectErrorBoundary.RenderFromTemplateContext.RenderValidationBoundaryAtThisLevel.ReplaySsrOnlyErrors.RootErrorBoundary.RootLevelDevOverlayElement.Router.ScrollAndFocusHandler.ScrollAndMaybeFocusHandler.SegmentBoundaryTrigger.SegmentBoundaryTriggerNode.SegmentStateProvider.SegmentTrieNode.SegmentViewNode.SegmentViewStateNode.ServerRoot.body.html".split("."),
  ); // `or`
  const REACT_INTERNALS = new Set(["Suspense", "Fragment", "StrictMode", "Profiler", "SuspenseList"]); // `sr`
  const isInternalName = (name) => {
    if (SKIPPED_NAMES.has(name) || REACT_INTERNALS.has(name) || name === "MotionDOMComponent") return true;
    return SKIPPED_PREFIXES.some((prefix) => name.startsWith(prefix));
  }; // `lr`
  const isUsefulName = (name) => !(!name || isInternalName(name) || name === "SlotClone" || name === "Slot"); // `ur`
  // `_`: function, class, forwardRef, memo and simple-memo components.
  const isComponentFiber = (fiber) => [0, 1, 11, 14, 15].includes(fiber.tag);
  const unwrap = (type) =>
    typeof type === "function" ? type : typeof type === "object" && type ? unwrap(type.type || type.render) : null; // `at`
  // `v`
  const displayName = (type) => {
    if (typeof type === "string") return type;
    if (typeof type !== "function" && !(typeof type === "object" && type)) return null;
    const name = type.displayName || type.name || null;
    if (name) return name;
    const inner = unwrap(type);
    return (inner && (inner.displayName || inner.name)) || null;
  };
  // `b`: the fiber React keeps on a host element (or container), found by its property key.
  const fiberOf = (node) => {
    if (typeof node !== "object" || !node) return null;
    if ("_reactRootContainer" in node) return node._reactRootContainer?._internalRoot?.current?.child ?? null;
    for (const key in node) {
      if (key.startsWith("__reactContainer$") || key.startsWith("__reactInternalInstance$") || key.startsWith("__reactFiber")) {
        return node[key] || null;
      }
    }
    return null;
  };
  // `N`: the element itself, or the nearest ancestor React rendered.
  const reactElement = (element) => {
    for (let node = element; node; node = node.parentElement) if (fiberOf(node)) return node;
    return element;
  };
  // `wr`: the nearest owning component with a name worth showing.
  const componentName = (element) => {
    const fiber = fiberOf(reactElement(element));
    if (!fiber) return null;
    for (let up = fiber.return; up; up = up.return) {
      if (isComponentFiber(up)) {
        const name = displayName(up.type);
        if (name && isUsefulName(name)) return name;
      }
    }
    return null;
  };
  // The component stack as react-grab's `Qt` lists it, without source files: the host element,
  // then every component up the tree (and a fiber's `_debugSource` when React kept one).
  const stackOf = (element) => {
    const fiber = fiberOf(reactElement(element));
    if (!fiber) return [];
    const frames = [];
    for (let up = fiber; up; up = up.return) {
      const source = up._debugSource;
      const hasSource = source && typeof source.fileName === "string" && typeof source.lineNumber === "number";
      if (up.tag === 5 || up.tag === 26 || up.tag === 27) {
        frames.push({ functionName: String(up.type), fileName: null, lineNumber: null, columnNumber: null });
      } else if (isComponentFiber(up)) {
        const name = displayName(up.type);
        if (!name) continue;
        frames.push({
          functionName: name,
          fileName: hasSource ? source.fileName : null,
          lineNumber: hasSource ? source.lineNumber : null,
          columnNumber: hasSource ? (source.columnNumber ?? null) : null,
        });
      }
      if (frames.length >= 20) break;
    }
    return frames.filter((frame, i) => i === 0 || frame.functionName !== frames[i - 1].functionName);
  };

  // ---- the request ------------------------------------------------------------------------

  const context = (element) => ({
    selector: selectorOf(element),
    htmlPreview: htmlPreview(element),
    componentName: componentName(element),
    styles: stylesOf(element),
    stack: stackOf(element),
  });

  const ask = nonce + ":context";
  const answer = nonce + ":answer";
  const onAsk = (event) => {
    const id = event.detail;
    const element = event.composedPath()[0];
    let payload = null;
    try {
      if (element instanceof Element) payload = context(element);
    } catch {}
    window.dispatchEvent(new CustomEvent(answer, { detail: JSON.stringify({ id, context: payload }) }));
  };
  window.addEventListener(ask, onAsk, true);
  window[KEY] = () => {
    window.removeEventListener(ask, onAsk, true);
    disposeBaselines();
    delete window[KEY];
  };
})
