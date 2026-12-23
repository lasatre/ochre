//! The page operations behind the tools, on the DevTools Protocol: resolving a target, checking
//! it can be acted on, input, the snapshot, evaluate and waits (T3's `ServerBrowserPage.ts`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::PageLink;
use super::errors::AutomationError;
use super::snapshot::{
    MAX_VISIBLE_TEXT_LENGTH, cut_chars, extras_from_dom_snapshot, format_tree, jpeg_size,
    mask_values, png_size, without_data_payload, without_tree_data_payloads,
};
use super::tab::TabAuto;

pub const DEFAULT_TIMEOUT_MS: u64 = 15_000;
const MAX_EVALUATION_BYTES: usize = 64_000;
const MAX_SCREENSHOT_WIDTH: f64 = 1280.0;
const SCREENSHOT_TIMEOUT: Duration = Duration::from_secs(3);
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(10);
const WAIT_POLL: Duration = Duration::from_millis(100);
const MAX_TARGET_CHARS: usize = 200;

/// What the target of an action is named by: one of these, or coordinates.
#[derive(Clone, Debug, Default)]
pub struct Selector {
    pub locator: Option<String>,
    pub selector: Option<String>,
}

impl Selector {
    pub fn text(&self) -> Option<&str> {
        self.locator.as_deref().or(self.selector.as_deref())
    }

    pub fn is_some(&self) -> bool {
        self.text().is_some()
    }

    fn kind(&self) -> &'static str {
        if self.locator.is_some() {
            "locator"
        } else {
            "selector"
        }
    }
}

#[derive(Clone, Debug)]
pub struct Target {
    pub object_id: String,
    pub backend: Option<i64>,
}

/// One operation on one tab, with its deadline.
pub struct Run {
    pub tab: Arc<TabAuto>,
    pub link: Arc<dyn PageLink>,
    pub op: &'static str,
    pub deadline: Instant,
    pub timeout_ms: u64,
}

const ACTIONABLE_FN: &str = r#"async function(needEnabled) {
  const el = this;
  if (!el.isConnected) return { reason: 'element is not attached to the DOM' };
  const cs = getComputedStyle(el);
  let r = el.getBoundingClientRect();
  if (!(r.width > 0 && r.height > 0) || cs.visibility === 'hidden' || cs.visibility === 'collapse')
    return { reason: 'element is not visible' };
  if (needEnabled && (el.matches(':disabled') || el.closest('[aria-disabled=true]')))
    return { reason: 'element is not enabled' };
  const rect = () => { const b = el.getBoundingClientRect(); return [b.left, b.top, b.width, b.height]; };
  const a = rect();
  await new Promise((done) => {
    const timer = setTimeout(done, 120);
    requestAnimationFrame(() => requestAnimationFrame(() => { clearTimeout(timer); done(); }));
  });
  const b = rect();
  if (a.some((v, i) => Math.abs(v - b[i]) > 0.5)) return { reason: 'element is not stable' };
  r = el.getBoundingClientRect();
  const px = r.left + r.width / 2, py = r.top + r.height / 2;
  const root = el.getRootNode();
  const hit = (root.elementFromPoint ? root : el.ownerDocument).elementFromPoint(px, py);
  const label = hit && hit.closest && hit.closest('label');
  if (!hit || !(hit === el || el.contains(hit) || (label && label.control === el)))
    return { reason: (hit ? hit.localName : 'another element') + ' intercepts pointer events' };
  let x = px, y = py, w = window;
  while (w !== w.top) {
    try {
      const f = w.frameElement; if (!f) break;
      const fr = f.getBoundingClientRect();
      x += fr.left + f.clientLeft; y += fr.top + f.clientTop; w = w.parent;
    } catch (e) { break; }
  }
  return { x, y };
}"#;

const FOCUS_TEXT_FN: &str = r#"function(useActive) {
  let el = useActive ? document.activeElement : this;
  while (useActive && el && el.shadowRoot && el.shadowRoot.activeElement) el = el.shadowRoot.activeElement;
  if (useActive && el && ['IFRAME','FRAME','FENCEDFRAME','OBJECT','EMBED'].includes(el.tagName)) return false;
  if (!el) return false;
  const nonText = ['button','checkbox','color','file','hidden','image','radio','range','reset','submit'];
  const text = el.tagName === 'TEXTAREA' || (el.tagName === 'INPUT' && !nonText.includes(el.type || 'text'));
  if (!(text || el.isContentEditable)) return false;
  // Only the editor itself takes focus, not a paragraph inside it.
  let host = el;
  while (!text && host.parentElement && host.parentElement.isContentEditable) host = host.parentElement;
  if (host.disabled || host.readOnly) return false;
  host.focus();
  const active = host.getRootNode().activeElement;
  if (active == null || !(active === host || host.contains(active))) return false;
  if (text) return true;
  const selection = el.ownerDocument.defaultView.getSelection();
  if (selection.rangeCount === 0 || !(selection.anchorNode && el.contains(selection.anchorNode))) {
    const range = el.ownerDocument.createRange();
    range.selectNodeContents(el);
    range.collapse(false);
    selection.removeAllRanges();
    selection.addRange(range);
  }
  return true;
}"#;

const VALUE_ONLY_FN: &str = r#"function() {
  const el = this.tagName === 'INPUT' ? this : (this.closest('label') && this.closest('label').control);
  return !!el && el.tagName === 'INPUT' && ['color','date','datetime-local','month','range','time','week'].includes(el.type || '');
}"#;

const SET_VALUE_FN: &str = r#"function(value) {
  const el = this.tagName === 'INPUT' ? this : this.closest('label').control;
  el.focus(); el.value = value;
  el.dispatchEvent(new Event('input', { bubbles: true }));
  el.dispatchEvent(new Event('change', { bubbles: true }));
}"#;

const CLEAR_FN: &str = r#"function() {
  const el = this;
  if (el.select) { el.select(); }
  else if (el.isContentEditable) { const r = document.createRange(); r.selectNodeContents(el); const s = getSelection(); s.removeAllRanges(); s.addRange(r); }
}"#;

const SELECT_FN: &str = r#"function(values) {
  if (this.tagName !== 'SELECT') return null;
  const options = Array.from(this.options);
  const chosen = values.map((entry) => {
    const o = options.find((o) => o.value === entry) || options.find((o) => o.label.trim() === entry.trim());
    return o ? o.value : entry;
  });
  for (const o of options) o.selected = chosen.includes(o.value);
  this.dispatchEvent(new Event('input', { bubbles: true }));
  this.dispatchEvent(new Event('change', { bubbles: true }));
  return Array.from(this.selectedOptions).map((o) => o.value);
}"#;

const DOTTED_SCRIPT: &str = r#"(() => {
  const values = [];
  const visit = (root) => {
    for (const element of root.querySelectorAll("*")) {
      if (element.shadowRoot) visit(element.shadowRoot);
      if (element.localName === "iframe" || element.localName === "frame") {
        try { if (element.contentDocument) visit(element.contentDocument); } catch (e) {}
      }
      const field = element.localName === "input" || element.localName === "textarea";
      if (!field && !element.isContentEditable) continue;
      const dots = getComputedStyle(element).getPropertyValue("-webkit-text-security");
      if (element.type !== "password" && (dots === "none" || dots === "")) continue;
      for (const value of field ? [element.value, element.defaultValue] : [element.textContent ?? ""])
        values.push(value, value.replace(/[\u200b\u00ad]/g, "").trim().replace(/\s+/g, " "));
    }
  };
  visit(document);
  return [...new Set(values.filter((value) => value.trim()))];
})()"#;

const SNAPSHOT_SCRIPT: &str = r#"({ url: location.href, title: document.title, loading: document.readyState !== "complete", visibleText: document.body ? document.body.innerText : "" })"#;

const SHRINK_PNG: &str = r#"async function (png, width, height) {
  const bytes = Uint8Array.from(atob(png), (char) => char.charCodeAt(0));
  const bitmap = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
  const canvas = document.createElementNS("http://www.w3.org/1999/xhtml", "canvas");
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext("2d");
  context.imageSmoothingQuality = "high";
  context.drawImage(bitmap, 0, 0, width, height);
  bitmap.close();
  return canvas.toDataURL("image/png").slice("data:image/png;base64,".length);
}"#;

/// The agent's pointer, drawn into the page (T3's `AgentBrowserCursor`). It ignores the mouse,
/// hides from the accessibility tree and fades after a while.
const CURSOR_SCRIPT: &str = r##"((x, y, click, primary, background) => {
  let c = document.getElementById('__ochre_agent_cursor');
  if (!c) {
    c = document.createElement('div');
    c.id = '__ochre_agent_cursor';
    c.setAttribute('aria-hidden', 'true');
    c.style.cssText = 'position:fixed;left:0;top:0;width:20px;height:20px;z-index:2147483647;pointer-events:none;transition:transform 160ms ease-out,opacity 300ms;opacity:0;will-change:transform';
    c.innerHTML = '<svg width="20" height="20" viewBox="0 0 24 24" style="filter:drop-shadow(0 1px 2px rgba(0,0,0,.3))"><path d="M4.037 4.688a.495.495 0 0 1 .651-.651l16 6.5a.5.5 0 0 1-.063.947l-6.124 1.58a2 2 0 0 0-1.438 1.435l-1.579 6.126a.5.5 0 0 1-.947.063z" fill="' + background + '" stroke="' + primary + '" stroke-width="2" stroke-linejoin="round"/></svg>';
    (document.documentElement || document.body).appendChild(c);
  }
  c.querySelector('path').setAttribute('fill', background);
  c.querySelector('path').setAttribute('stroke', primary);
  c.style.opacity = '1';
  c.style.transform = 'translate(' + (x - 2) + 'px,' + (y - 2) + 'px)';
  if (click) {
    const ring = document.createElement('div');
    ring.setAttribute('aria-hidden', 'true');
    ring.style.cssText = 'position:fixed;z-index:2147483646;pointer-events:none;border-radius:50%;border:3px solid rgba(59,130,246,.8);width:16px;height:16px;left:' + (x - 8) + 'px;top:' + (y - 8) + 'px;transition:transform 400ms ease-out,opacity 400ms';
    (document.documentElement || document.body).appendChild(ring);
    requestAnimationFrame(() => { ring.style.transform = 'scale(2.6)'; ring.style.opacity = '0'; });
    setTimeout(() => ring.remove(), 450);
  }
  clearTimeout(window.__ochreCursorTimer);
  window.__ochreCursorTimer = setTimeout(() => { c.style.opacity = '0'; }, 5000);
})"##;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    fn name(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Right => "right",
            Button::Middle => "middle",
        }
    }
    fn mask(self) -> u32 {
        match self {
            Button::Left => 1,
            Button::Right => 2,
            Button::Middle => 4,
        }
    }
}

fn quote_js(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
}

impl Run {
    fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    fn timed_out(&self) -> AutomationError {
        AutomationError::timeout(self.op, self.timeout_ms, &[], None)
    }

    /// Sends a protocol command within the operation's deadline.
    pub async fn cdp(&self, method: &str, params: Value) -> Result<Value, AutomationError> {
        let left = self.remaining();
        if left.is_zero() {
            return Err(self.timed_out());
        }
        match tokio::time::timeout(left, self.link.send(method, params)).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(AutomationError::execution(self.op, error)),
            Err(_) => Err(self.timed_out()),
        }
    }

    /// The deadline applies, but a protocol error is the caller's to read.
    async fn try_cdp(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, String>, AutomationError> {
        let left = self.remaining();
        if left.is_zero() {
            return Err(self.timed_out());
        }
        tokio::time::timeout(left, self.link.send(method, params))
            .await
            .map_err(|_| self.timed_out())
    }

    /// `Runtime.evaluate` by value; a thrown error is an execution error.
    pub async fn eval(&self, expression: &str) -> Result<Value, AutomationError> {
        let result = self
            .cdp(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true, "awaitPromise": false}),
            )
            .await?;
        if let Some(d) = result.get("exceptionDetails") {
            return Err(AutomationError::execution(self.op, exception_text(d)));
        }
        Ok(result["result"]["value"].clone())
    }

    async fn call_on(
        &self,
        object_id: &str,
        function: &str,
        args: &[Value],
    ) -> Result<Value, AutomationError> {
        let result = self
            .cdp(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object_id,
                    "functionDeclaration": function,
                    "arguments": args.iter().map(|a| json!({"value": a})).collect::<Vec<_>>(),
                    "returnByValue": true,
                    "awaitPromise": true,
                }),
            )
            .await?;
        if let Some(d) = result.get("exceptionDetails") {
            return Err(AutomationError::execution(self.op, exception_text(d)));
        }
        Ok(result["result"]["value"].clone())
    }

    fn dialog_open(&self) -> bool {
        self.tab.data().dialog.is_some()
    }

    // --- targets ------------------------------------------------------------------------------

    /// The element a selector names, waiting for it to appear until the deadline.
    pub async fn resolve(&self, sel: &Selector, wait: bool) -> Result<Target, AutomationError> {
        let text = sel
            .text()
            .ok_or_else(|| AutomationError::execution(self.op, "No target was given."))?;
        if let Some(ref_id) = aria_ref(text) {
            let backend = self.tab.data().refs.get(&ref_id).copied();
            let Some(backend) = backend else {
                return Err(AutomationError::stale_ref());
            };
            let resolved = self
                .try_cdp("DOM.resolveNode", json!({"backendNodeId": backend}))
                .await?;
            return match resolved {
                Ok(v) if v["object"]["objectId"].is_string() => Ok(Target {
                    object_id: v["object"]["objectId"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                    backend: Some(backend),
                }),
                _ => Err(AutomationError::stale_ref()),
            };
        }
        loop {
            match self.find_all(sel, text).await? {
                Found::One(target) => return Ok(target),
                Found::Many(n) => {
                    return Err(AutomationError::execution(
                        self.op,
                        format!(
                            "strict mode violation: {} resolved to {n} elements. Use a more specific target, or take a fresh snapshot and use its aria-ref.",
                            truncate_target(text)
                        ),
                    ));
                }
                Found::None if wait && !self.expired() => {
                    tokio::time::sleep(WAIT_POLL.min(self.remaining())).await;
                }
                Found::None => {
                    return Err(AutomationError::timeout(
                        self.op,
                        self.timeout_ms,
                        &[],
                        None,
                    ));
                }
            }
        }
    }

    /// How many elements a selector matches now (0 when none or it is stale).
    pub async fn count(&self, sel: &Selector) -> Result<usize, AutomationError> {
        let Some(text) = sel.text() else { return Ok(0) };
        if let Some(ref_id) = aria_ref(text) {
            let backend = self.tab.data().refs.get(&ref_id).copied();
            return Ok(match backend {
                Some(b) => usize::from(
                    self.try_cdp("DOM.resolveNode", json!({"backendNodeId": b}))
                        .await?
                        .is_ok(),
                ),
                None => 0,
            });
        }
        Ok(match self.find_all(sel, text).await? {
            Found::None => 0,
            Found::One(_) => 1,
            Found::Many(n) => n,
        })
    }

    async fn find_all(&self, sel: &Selector, text: &str) -> Result<Found, AutomationError> {
        let kind = parse_locator(text);
        match kind {
            LocatorKind::Role { role, name } => {
                let doc = self.cdp("DOM.getDocument", json!({"depth": 0})).await?;
                let root = doc["root"]["backendNodeId"].as_i64().unwrap_or_default();
                let found = self
                    .cdp(
                        "Accessibility.queryAXTree",
                        json!({"backendNodeId": root, "role": role}),
                    )
                    .await?;
                let wanted = name.map(|n| n.to_lowercase());
                let nodes: Vec<i64> = found["nodes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|n| !n["ignored"].as_bool().unwrap_or(false))
                    .filter(|n| {
                        wanted.as_ref().is_none_or(|w| {
                            n["name"]["value"]
                                .as_str()
                                .is_some_and(|name| name.to_lowercase().contains(w.as_str()))
                        })
                    })
                    .filter_map(|n| n["backendDOMNodeId"].as_i64())
                    .collect();
                match nodes.as_slice() {
                    [] => Ok(Found::None),
                    [one] => {
                        let r = self
                            .cdp("DOM.resolveNode", json!({"backendNodeId": one}))
                            .await?;
                        Ok(r["object"]["objectId"].as_str().map_or(Found::None, |id| {
                            Found::One(Target {
                                object_id: id.to_owned(),
                                backend: Some(*one),
                            })
                        }))
                    }
                    many => Ok(Found::Many(many.len())),
                }
            }
            other => {
                let expression = other.expression();
                let result = self
                    .cdp(
                        "Runtime.evaluate",
                        json!({"expression": expression, "returnByValue": false}),
                    )
                    .await?;
                if let Some(d) = result.get("exceptionDetails") {
                    let _ = d;
                    return Err(AutomationError::invalid_selector(
                        self.op,
                        sel.kind(),
                        text.chars().count(),
                    ));
                }
                let object = &result["result"];
                if object["type"] == "number" {
                    let n = object["value"].as_u64().unwrap_or(0) as usize;
                    return Ok(if n == 0 { Found::None } else { Found::Many(n) });
                }
                match object["objectId"].as_str() {
                    Some(id) => Ok(Found::One(Target {
                        object_id: id.to_owned(),
                        backend: None,
                    })),
                    None => Ok(Found::None),
                }
            }
        }
    }

    /// Scrolls to the target and waits until it is visible, enabled, still and not covered;
    /// the point to act on. On timeout, what was last wrong.
    async fn actionable(
        &self,
        target: &Target,
        needs_enabled: bool,
    ) -> Result<(f64, f64), (AutomationError, Option<String>)> {
        let mut last: Option<String> = None;
        loop {
            // A node without layout cannot scroll; the check below says why.
            let _ = self
                .link
                .send(
                    "DOM.scrollIntoViewIfNeeded",
                    json!({"objectId": target.object_id}),
                )
                .await;
            match self
                .call_on(&target.object_id, ACTIONABLE_FN, &[json!(needs_enabled)])
                .await
            {
                Ok(v) if v["reason"].is_string() => {
                    last = v["reason"].as_str().map(str::to_owned);
                }
                Ok(v) => {
                    return Ok((
                        v["x"].as_f64().unwrap_or(0.0),
                        v["y"].as_f64().unwrap_or(0.0),
                    ));
                }
                Err(error) if error.tag == "PreviewAutomationTimeoutError" => {
                    return Err((error, last));
                }
                Err(_) => last = Some("element is not attached to the DOM".to_owned()),
            }
            if self.expired() {
                return Err((self.timed_out(), last));
            }
            tokio::time::sleep(Duration::from_millis(100).min(self.remaining())).await;
        }
    }

    async fn point_of(
        &self,
        sel: &Selector,
        x: Option<f64>,
        y: Option<f64>,
        needs_enabled: bool,
        action: &str,
    ) -> Result<(f64, f64), AutomationError> {
        if !sel.is_some() {
            return Ok((x.unwrap_or(0.0), y.unwrap_or(0.0)));
        }
        let target = match self.resolve(sel, true).await {
            Ok(target) => target,
            Err(error) => return Err(self.named_timeout(sel, action, error, None).await),
        };
        match self.actionable(&target, needs_enabled).await {
            Ok(point) => Ok(point),
            Err((error, last)) => Err(self.named_timeout(sel, action, error, last).await),
        }
    }

    /// T3's `namedTargetTimeout`: a timeout on a click says the click may have happened.
    async fn named_timeout(
        &self,
        sel: &Selector,
        action: &str,
        error: AutomationError,
        last: Option<String>,
    ) -> AutomationError {
        if error.tag != "PreviewAutomationTimeoutError" || action != "click" {
            return error;
        }
        let target = truncate_target(sel.text().unwrap_or_default());
        // Counting must not outlive the host's reply: a short, separate allowance.
        let matches =
            match tokio::time::timeout(Duration::from_millis(250), self.count_unbounded(sel)).await
            {
                Ok(Ok(n)) => Some(n),
                _ => None,
            };
        let reason = match matches {
            None => format!(
                "The click may have happened; check the page before retrying. Whether {target} still matches an element is unknown."
            ),
            Some(0) => format!(
                "The click may have happened and removed its target or navigated; check the page before retrying. No element matches {target} after the timeout; take a fresh snapshot and use its locator."
            ),
            Some(_) => format!(
                "The click may have happened; check the page before retrying. {target} still matches an element after the timeout."
            ),
        };
        let reason = match last {
            Some(last) => format!("{reason} Ochre last saw: {last}."),
            None => reason,
        };
        AutomationError::timeout(self.op, self.timeout_ms, &[], Some(&reason))
    }

    async fn count_unbounded(&self, sel: &Selector) -> Result<usize, AutomationError> {
        let spare = Run {
            tab: self.tab.clone(),
            link: self.link.clone(),
            op: self.op,
            deadline: Instant::now() + Duration::from_millis(250),
            timeout_ms: 250,
        };
        spare.count(sel).await
    }

    /// Draws the agent's pointer; the page may refuse, which is no matter.
    async fn show_pointer(&self, x: f64, y: f64, click: bool) {
        let (primary, background) = crate::recording::theme();
        let (primary, background) = (
            crate::recording::hex(primary),
            crate::recording::hex(background),
        );
        let expression =
            format!("({CURSOR_SCRIPT})({x}, {y}, {click}, \"{primary}\", \"{background}\")");
        let _ = tokio::time::timeout(
            Duration::from_millis(400),
            self.link.send(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true}),
            ),
        )
        .await;
    }

    // --- input --------------------------------------------------------------------------------

    pub async fn click(
        &self,
        sel: &Selector,
        x: Option<f64>,
        y: Option<f64>,
        button: Button,
        click_count: u32,
    ) -> Result<(f64, f64), AutomationError> {
        let (px, py) = self.point_of(sel, x, y, true, "click").await?;
        self.show_pointer(px, py, true).await;
        self.tab.control.agent_input();
        let link = self.link.clone();
        // A click can open a dialog, which holds the dispatch until it is answered.
        let dispatch = tokio::spawn(async move {
            let base = |kind: &str, count: u32| json!({"type": kind, "x": px, "y": py, "button": button.name(), "buttons": if kind == "mouseReleased" { 0 } else { button.mask() }, "clickCount": count});
            let _ = link
                .send(
                    "Input.dispatchMouseEvent",
                    json!({"type": "mouseMoved", "x": px, "y": py}),
                )
                .await;
            for count in 1..=click_count {
                link.send("Input.dispatchMouseEvent", base("mousePressed", count))
                    .await?;
                link.send("Input.dispatchMouseEvent", base("mouseReleased", count))
                    .await?;
            }
            Ok::<(), String>(())
        });
        let abort = dispatch.abort_handle();
        let outcome = self.until_dialog(dispatch).await;
        if let Some(joined) = outcome {
            match joined {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return Err(AutomationError::execution(self.op, error)),
                Err(_) => {
                    return Err(AutomationError::execution(
                        self.op,
                        "the click was cancelled",
                    ));
                }
            }
        } else {
            // The dialog holds the dispatch; it finishes once the dialog is answered.
            let _ = abort;
        }
        Ok((px, py))
    }

    /// Runs `work`, or gives up waiting for it once a dialog opens.
    async fn until_dialog<T>(&self, work: impl std::future::Future<Output = T>) -> Option<T> {
        tokio::pin!(work);
        loop {
            tokio::select! {
                out = &mut work => return Some(out),
                () = tokio::time::sleep(Duration::from_millis(30)) => {
                    if self.dialog_open() { return None; }
                    if self.expired() { return None; }
                }
            }
        }
    }

    pub async fn hover(
        &self,
        sel: &Selector,
        x: Option<f64>,
        y: Option<f64>,
    ) -> Result<(), AutomationError> {
        let (px, py) = self.point_of(sel, x, y, false, "hover").await?;
        self.show_pointer(px, py, false).await;
        self.tab.control.agent_input();
        self.cdp(
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": px, "y": py}),
        )
        .await?;
        Ok(())
    }

    pub async fn drag(&self, source: &Selector, target: &Selector) -> Result<(), AutomationError> {
        let (sx, sy) = self.point_of(source, None, None, false, "drag").await?;
        let (tx, ty) = self.point_of(target, None, None, false, "drag").await?;
        self.show_pointer(sx, sy, false).await;
        self.tab.control.agent_input();
        let mouse = |kind: &str, x: f64, y: f64, buttons: u32| json!({"type": kind, "x": x, "y": y, "button": if kind == "mouseMoved" && buttons == 0 { "none" } else { "left" }, "buttons": buttons, "clickCount": 1});
        self.cdp("Input.dispatchMouseEvent", mouse("mouseMoved", sx, sy, 0))
            .await?;
        self.cdp("Input.dispatchMouseEvent", mouse("mousePressed", sx, sy, 1))
            .await?;
        // Chromium delivers one move before dragstart; steps give the page moves during the drag.
        for step in 1..=5 {
            let f = f64::from(step) / 5.0;
            self.cdp(
                "Input.dispatchMouseEvent",
                mouse("mouseMoved", sx + (tx - sx) * f, sy + (ty - sy) * f, 1),
            )
            .await?;
        }
        self.show_pointer(tx, ty, false).await;
        self.cdp(
            "Input.dispatchMouseEvent",
            mouse("mouseReleased", tx, ty, 0),
        )
        .await?;
        Ok(())
    }

    pub async fn scroll(&self, sel: &Selector, dx: f64, dy: f64) -> Result<(), AutomationError> {
        if sel.is_some() {
            let target = self.resolve(sel, true).await?;
            self.call_on(
                &target.object_id,
                "function(x, y) { this.scrollBy(x, y); }",
                &[json!(dx), json!(dy)],
            )
            .await?;
        } else {
            self.eval(&format!("scrollBy({dx}, {dy})")).await?;
        }
        Ok(())
    }

    pub async fn press(&self, key: &str, modifiers: &[String]) -> Result<(), AutomationError> {
        let mut mods: Vec<String> = modifiers.to_vec();
        let mut main = key.to_owned();
        if key.len() > 1 && key.contains('+') && !key.ends_with("++") {
            let parts: Vec<&str> = key.split('+').collect();
            main = parts[parts.len() - 1].to_owned();
            mods.extend(parts[..parts.len() - 1].iter().map(|s| (*s).to_owned()));
        }
        let mask = mods.iter().fold(0u32, |m, name| {
            m | match name.as_str() {
                "Alt" => 1,
                "Control" | "ControlOrMeta" | "Ctrl" => 2,
                "Meta" => 4,
                "Shift" => 8,
                _ => 0,
            }
        });
        let def = key_definition(&main);
        let text_allowed = mask & !8 == 0;
        let mut down = json!({
            "type": if text_allowed && !def.text.is_empty() { "keyDown" } else { "rawKeyDown" },
            "modifiers": mask, "key": def.key, "code": def.code,
            "windowsVirtualKeyCode": def.vk,
        });
        if text_allowed && !def.text.is_empty() {
            down["text"] = json!(def.text);
            down["unmodifiedText"] = json!(def.text);
        }
        if mask & 2 != 0
            && let Some(command) = ctrl_command(&def.key)
        {
            down["commands"] = json!([command]);
        }
        self.tab.control.agent_input();
        self.cdp("Input.dispatchKeyEvent", down).await?;
        self.cdp(
            "Input.dispatchKeyEvent",
            json!({"type": "keyUp", "modifiers": mask, "key": def.key, "code": def.code, "windowsVirtualKeyCode": def.vk}),
        )
        .await?;
        Ok(())
    }

    /// Types literal text into the target (or the focused field), as T3's `type`.
    pub async fn type_text(
        &self,
        sel: &Selector,
        text: &str,
        clear: bool,
    ) -> Result<(), AutomationError> {
        let kind = (sel.kind(), sel.text().map_or(0, |t| t.chars().count()));
        if sel.is_some() {
            let target = self.resolve(sel, true).await?;
            if let Err((error, _)) = self.actionable(&target, true).await {
                return Err(error);
            }
            if clear && self.call_on(&target.object_id, VALUE_ONLY_FN, &[]).await? == json!(true) {
                // Pickers and sliders take a value such as 2026-01-31 only by setting it.
                self.call_on(&target.object_id, SET_VALUE_FN, &[json!(text)])
                    .await?;
                return Ok(());
            }
            let editable = self
                .call_on(&target.object_id, FOCUS_TEXT_FN, &[json!(false)])
                .await?;
            if editable != json!(true) {
                return Err(AutomationError::not_editable(self.op, Some(kind)));
            }
            if clear {
                self.call_on(&target.object_id, CLEAR_FN, &[]).await?;
                self.press_raw("Delete").await?;
            }
        } else {
            let editable = self
                .eval(&format!("({FOCUS_TEXT_FN}).call(null, true)"))
                .await?;
            if editable != json!(true) {
                return Err(AutomationError::not_editable(
                    self.op,
                    Some(("focused-element", 0)),
                ));
            }
            if clear {
                self.eval("document.activeElement && document.activeElement.select && document.activeElement.select()")
                    .await?;
                self.press_raw("Delete").await?;
            }
        }
        self.type_keys(text).await
    }

    async fn press_raw(&self, key: &str) -> Result<(), AutomationError> {
        self.press(key, &[]).await
    }

    /// Keys reach pages that build their value from keydown; line breaks stay text.
    async fn type_keys(&self, text: &str) -> Result<(), AutomationError> {
        let total = text.chars().count();
        self.tab.control.agent_input();
        for (typed, ch) in text.chars().enumerate() {
            if self.expired() {
                let reason = format!(
                    "Typing stopped after {typed} of {total} characters, which the field now holds. Type the rest in another call or raise timeoutMs."
                );
                return Err(AutomationError::timeout(
                    self.op,
                    self.timeout_ms,
                    &[],
                    Some(&reason),
                ));
            }
            if ch == '\n' || ch == '\r' || !ch.is_ascii() || ch.is_ascii_control() {
                self.cdp("Input.insertText", json!({"text": ch.to_string()}))
                    .await?;
            } else {
                let def = key_definition(&ch.to_string());
                self.cdp(
                    "Input.dispatchKeyEvent",
                    json!({"type": "keyDown", "key": def.key, "code": def.code, "text": ch.to_string(), "unmodifiedText": ch.to_string(), "windowsVirtualKeyCode": def.vk, "modifiers": if ch.is_ascii_uppercase() { 8 } else { 0 }}),
                )
                .await?;
                self.cdp(
                    "Input.dispatchKeyEvent",
                    json!({"type": "keyUp", "key": def.key, "code": def.code, "windowsVirtualKeyCode": def.vk}),
                )
                .await?;
            }
        }
        Ok(())
    }

    pub async fn select(
        &self,
        sel: &Selector,
        values: &[String],
    ) -> Result<Vec<String>, AutomationError> {
        let target = self.resolve(sel, true).await?;
        let result = self
            .call_on(&target.object_id, SELECT_FN, &[json!(values)])
            .await?;
        if result.is_null() {
            return Err(AutomationError::not_editable(self.op, None));
        }
        Ok(result
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect())
    }

    pub async fn upload(&self, paths: &[String], sel: &Selector) -> Result<(), AutomationError> {
        if let Some(relative) = paths
            .iter()
            .find(|p| !std::path::Path::new(p).is_absolute())
        {
            return Err(AutomationError::execution(
                self.op,
                format!("Upload paths must be absolute: {relative}"),
            ));
        }
        if sel.is_some() {
            let target = self.resolve(sel, true).await?;
            let mut params = json!({"files": paths, "objectId": target.object_id});
            if let Some(b) = target.backend {
                params = json!({"files": paths, "backendNodeId": b});
            }
            self.cdp("DOM.setFileInputFiles", params).await?;
            return Ok(());
        }
        let chooser = self.tab.data().chooser.clone();
        let Some(chooser) = chooser else {
            return Err(AutomationError::execution(
                self.op,
                "No file picker is open. Click the page's upload control first, or pass the file input's locator.",
            ));
        };
        if paths.len() > 1 && !chooser.multiple {
            return Err(AutomationError::execution(
                self.op,
                "This file picker accepts one file.",
            ));
        }
        if !paths.is_empty() {
            let Some(node) = chooser.backend_node_id else {
                return Err(AutomationError::execution(
                    self.op,
                    "The file picker has no input to fill.",
                ));
            };
            self.cdp(
                "DOM.setFileInputFiles",
                json!({"files": paths, "backendNodeId": node}),
            )
            .await?;
        }
        self.tab.data().chooser = None;
        Ok(())
    }

    // --- evaluate and waits -------------------------------------------------------------------

    pub async fn evaluate(
        &self,
        expression: &str,
        await_promise: bool,
    ) -> Result<Value, AutomationError> {
        let params =
            json!({"expression": expression, "awaitPromise": await_promise, "returnByValue": true});
        let first = self.try_cdp("Runtime.evaluate", params.clone()).await;
        let mut result = match first {
            Ok(Ok(v)) => v,
            Ok(Err(error)) => return Err(AutomationError::execution(self.op, error)),
            Err(_) => {
                // Stops a busy script; an awaited promise is abandoned.
                let _ = tokio::time::timeout(
                    Duration::from_millis(300),
                    self.link.send("Runtime.terminateExecution", json!({})),
                )
                .await;
                return Err(AutomationError::timeout(
                    self.op,
                    self.timeout_ms,
                    &[],
                    Some(&format!(
                        "Evaluation did not finish within {}ms and was stopped.",
                        self.timeout_ms
                    )),
                ));
            }
        };
        // The devtools console's replMode allows top-level await; retry only what the parser refused.
        let d = &result["exceptionDetails"];
        if d["exception"]["className"] == "SyntaxError"
            && d["scriptId"].is_string()
            && d.get("stackTrace").is_none()
            && expression.contains("await")
        {
            let mut again = params;
            again["replMode"] = json!(true);
            if let Ok(v) = self.cdp("Runtime.evaluate", again).await {
                result = v;
            }
        }
        if let Some(d) = result.get("exceptionDetails") {
            return Err(AutomationError::execution(self.op, exception_text(d)));
        }
        let object = &result["result"];
        let value = if object.get("value").is_some() {
            object["value"].clone()
        } else {
            object["description"].clone()
        };
        let bytes = serde_json::to_string(&value).map_or(0, |s| s.len());
        if bytes > MAX_EVALUATION_BYTES {
            return Err(AutomationError::too_large(self.op, MAX_EVALUATION_BYTES));
        }
        Ok(value)
    }

    pub async fn wait_for(
        &self,
        sel: &Selector,
        text: Option<&str>,
        url_includes: Option<&str>,
    ) -> Result<(), AutomationError> {
        loop {
            let mut all = true;
            if sel.is_some() && self.count(sel).await? == 0 {
                all = false;
            }
            if all && let Some(text) = text {
                let found = self
                    .eval(&format!(
                        "(document.body ? document.body.innerText : '').includes({})",
                        quote_js(text)
                    ))
                    .await
                    .unwrap_or(Value::Bool(false));
                all = found == json!(true);
            }
            if all && let Some(part) = url_includes {
                let href = self.eval("location.href").await.unwrap_or(Value::Null);
                all = href.as_str().is_some_and(|h| h.contains(part));
            }
            if all {
                return Ok(());
            }
            if self.expired() {
                return Err(self.timed_out());
            }
            tokio::time::sleep(WAIT_POLL.min(self.remaining())).await;
        }
    }

    /// The page's size in CSS pixels, read in an isolated world so the page cannot lie.
    pub async fn viewport(&self) -> Result<(u32, u32), AutomationError> {
        let m = self.metrics().await?;
        Ok((m.width.round() as u32, m.height.round() as u32))
    }

    async fn isolated_world(&self, name: &str) -> Result<i64, AutomationError> {
        let tree = self.cdp("Page.getFrameTree", json!({})).await?;
        let frame = tree["frameTree"]["frame"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let world = self
            .cdp(
                "Page.createIsolatedWorld",
                json!({"frameId": frame, "worldName": name}),
            )
            .await?;
        world["executionContextId"]
            .as_i64()
            .ok_or_else(|| AutomationError::execution(self.op, "The page has no frame to read."))
    }

    async fn metrics(&self) -> Result<Metrics, AutomationError> {
        let context = self.isolated_world("ochre-preview-metrics").await?;
        let mut layout = self.cdp("Page.getLayoutMetrics", json!({})).await?;
        for _ in 0..3 {
            let zoom = layout["cssVisualViewport"]["zoom"].as_f64().unwrap_or(1.0);
            let read = self
                .cdp(
                    "Runtime.evaluate",
                    json!({"expression": "({ ratio: devicePixelRatio, width: innerWidth, height: innerHeight })", "contextId": context, "returnByValue": true}),
                )
                .await?;
            layout = self.cdp("Page.getLayoutMetrics", json!({})).await?;
            if layout["cssVisualViewport"]["zoom"].as_f64().unwrap_or(1.0) == zoom {
                let v = &read["result"]["value"];
                return Ok(Metrics {
                    ratio: v["ratio"].as_f64().unwrap_or(1.0),
                    width: v["width"].as_f64().unwrap_or(0.0) * zoom,
                    height: v["height"].as_f64().unwrap_or(0.0) * zoom,
                    zoom,
                });
            }
        }
        Err(AutomationError::execution(
            self.op,
            "The page's zoom kept changing while the snapshot read its size. Try the snapshot again.",
        ))
    }

    // --- snapshot -----------------------------------------------------------------------------

    /// The page as an agent reads it. `pixels` false takes a cheap frame for the size only.
    pub async fn snapshot(&self, pixels: bool, full: bool) -> Result<Value, AutomationError> {
        let stages = std::sync::Mutex::new(vec![
            "metrics",
            "page state",
            "screenshot",
            "accessibility tree",
        ]);
        let attempt = || self.capture(pixels, full, &stages);
        let run = async {
            match attempt().await {
                Ok(v) => Ok(v),
                Err(first) if first.tag != "PreviewAutomationTimeoutError" => attempt().await,
                Err(first) => Err(first),
            }
        };
        match tokio::time::timeout(SNAPSHOT_TIMEOUT, run).await {
            Ok(result) => result,
            Err(_) => {
                let pending: Vec<&str> = stages.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let mut error = AutomationError::timeout(
                    "snapshot",
                    SNAPSHOT_TIMEOUT.as_millis() as u64,
                    &pending,
                    None,
                );
                error.message = format!(
                    "Preview automation snapshot timed out after {}ms. Waiting for: {}.",
                    SNAPSHOT_TIMEOUT.as_millis(),
                    pending.join(", ")
                );
                Err(error)
            }
        }
    }

    async fn capture(
        &self,
        pixels: bool,
        full: bool,
        stages: &std::sync::Mutex<Vec<&'static str>>,
    ) -> Result<Value, AutomationError> {
        let done = |stage: &str| {
            stages
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retain(|s| *s != stage);
        };
        let metrics = self.metrics().await?;
        done("metrics");
        let render_scale = metrics.ratio / metrics.zoom;
        let scale = (MAX_SCREENSHOT_WIDTH / (metrics.width * render_scale)).min(1.0);
        self.tab.invalidate_refs();
        let generation = self.tab.data().ref_generation.clone();

        let page = self.eval(SNAPSHOT_SCRIPT).await?;
        done("page state");
        let before = self.hidden_values().await;

        let (shot, shot_full) = self.screenshot(pixels, scale, full).await?;
        done("screenshot");
        let _ = self.cdp("Accessibility.enable", json!({})).await;
        let ax_nodes = self.ax_nodes().await?;
        let dom = self
            .cdp(
                "DOMSnapshot.captureSnapshot",
                json!({"computedStyles": ["cursor"], "includeDOMRects": true}),
            )
            .await
            .unwrap_or(Value::Null);
        done("accessibility tree");
        let after = self.hidden_values().await;
        if before != after {
            return Err(AutomationError::execution(
                self.op,
                "The page changed while capturing its snapshot. Take another snapshot.",
            ));
        }

        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("OCHRE_DEBUG_AX_DUMP") {
            let _ = std::fs::write(path, json!({"ax": ax_nodes, "dom": dom}).to_string());
        }
        let url = page["url"].as_str().unwrap_or_default();
        let extras = extras_from_dom_snapshot(&dom, url);
        let nodes = ax_nodes;
        let tree = format_tree(&nodes, &extras);
        let redacted = without_tree_data_payloads(&tree.text);
        let masked = mask_values(&redacted, &after);
        let cut = cut_chars(&masked, MAX_VISIBLE_TEXT_LENGTH);
        // Refs are namespaced by generation; only those left in the text can be used.
        let mut refs = std::collections::HashMap::new();
        let mut text = String::with_capacity(cut.len() + 64);
        let mut rest = cut.as_str();
        while let Some(at) = rest.find("[ref=") {
            text.push_str(&rest[..at]);
            let tail = &rest[at + 5..];
            let end = tail.find(']').unwrap_or(0);
            let native = &tail[..end];
            let public = format!("ochre-{generation}-{native}");
            if let Some(backend) = tree.refs.get(native) {
                refs.insert(public.clone(), *backend);
            }
            text.push_str(&format!("[ref={public}"));
            rest = &tail[end..];
        }
        text.push_str(rest);
        if self.tab.data().ref_generation != generation {
            return Err(AutomationError::execution(
                self.op,
                "The page changed while capturing its snapshot. Take another snapshot.",
            ));
        }
        self.tab.data().refs = refs;

        let visible = mask_values(page["visibleText"].as_str().unwrap_or_default(), &after);
        let data = self.tab.data();
        let mut out = json!({
            "url": without_data_payload(url),
            "title": page["title"],
            "loading": page["loading"],
            "visibleText": cut_chars(&visible, MAX_VISIBLE_TEXT_LENGTH),
            "accessibilityTree": text,
            "consoleEntries": data.console.iter().cloned().collect::<Vec<_>>(),
            "networkEntries": data.network.iter().cloned().collect::<Vec<_>>(),
            "actionTimeline": data.timeline.iter().cloned().collect::<Vec<_>>(),
        });
        drop(data);
        out["screenshot"] = shot;
        if let Some(full) = shot_full {
            out["fullScreenshot"] = full;
        }
        Ok(out)
    }

    /// The page's accessibility nodes, with the content of its frames under their iframes.
    async fn ax_nodes(&self) -> Result<Vec<Value>, AutomationError> {
        const MAX_FRAMES: usize = 12;
        let main = self.cdp("Accessibility.getFullAXTree", json!({})).await?;
        let mut nodes = main["nodes"].as_array().cloned().unwrap_or_default();
        let mut frames = 0;
        let mut i = 0;
        while i < nodes.len() && frames < MAX_FRAMES {
            let is_iframe = matches!(
                nodes[i]["role"]["value"].as_str(),
                Some("Iframe" | "IframePresentational")
            );
            let backend = nodes[i]["backendDOMNodeId"].as_i64();
            i += 1;
            let (true, Some(backend)) = (is_iframe, backend) else {
                continue;
            };
            let Ok(Ok(described)) = self
                .try_cdp("DOM.describeNode", json!({"backendNodeId": backend}))
                .await
            else {
                continue;
            };
            let Some(frame) = described["node"]["frameId"].as_str() else {
                continue;
            };
            // A frame in another process answers with an error and stays an empty iframe.
            let Ok(Ok(inner)) = self
                .try_cdp("Accessibility.getFullAXTree", json!({"frameId": frame}))
                .await
            else {
                continue;
            };
            frames += 1;
            let prefix = format!("f{frames}:");
            let mut inner_nodes = inner["nodes"].as_array().cloned().unwrap_or_default();
            let Some(root) = inner_nodes
                .first()
                .and_then(|n| n["nodeId"].as_str())
                .map(str::to_owned)
            else {
                continue;
            };
            for node in &mut inner_nodes {
                if let Some(id) = node["nodeId"].as_str() {
                    node["nodeId"] = json!(format!("{prefix}{id}"));
                }
                if let Some(children) = node["childIds"].as_array_mut() {
                    for child in children {
                        if let Some(id) = child.as_str() {
                            *child = json!(format!("{prefix}{id}"));
                        }
                    }
                }
            }
            nodes[i - 1]["childIds"] = json!([format!("{prefix}{root}")]);
            nodes.extend(inner_nodes);
        }
        Ok(nodes)
    }

    async fn hidden_values(&self) -> Vec<String> {
        self.eval(DOTTED_SCRIPT)
            .await
            .ok()
            .and_then(|v| v.as_array().cloned())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn capture_viewport(
        &self,
        format: &str,
        quality: Option<u32>,
    ) -> Result<String, AutomationError> {
        let mut params = json!({"format": format});
        if let Some(q) = quality {
            params["quality"] = json!(q);
        }
        match tokio::time::timeout(
            SCREENSHOT_TIMEOUT,
            self.link.send("Page.captureScreenshot", params),
        )
        .await
        {
            Ok(Ok(v)) => Ok(v["data"].as_str().unwrap_or_default().to_owned()),
            Ok(Err(error)) => Err(AutomationError::execution(self.op, error)),
            Err(_) => Err(AutomationError::execution(
                self.op,
                "The browser is not producing screenshot frames. Show or restore the Ochre window and try again.",
            )),
        }
    }

    /// The agent's screenshot (capped at 1280 px wide) and, for a saved one, the full capture.
    async fn screenshot(
        &self,
        pixels: bool,
        scale: f64,
        full: bool,
    ) -> Result<(Value, Option<Value>), AutomationError> {
        if !pixels {
            let data = self.capture_viewport("jpeg", Some(10)).await?;
            let (w, h) = jpeg_size(&data)
                .ok_or_else(|| AutomationError::execution(self.op, "Invalid JPEG screenshot."))?;
            let (w, h) = if scale < 1.0 {
                (
                    (f64::from(w) * scale).round() as u32,
                    (f64::from(h) * scale).round() as u32,
                )
            } else {
                (w, h)
            };
            return Ok((json!({"width": w, "height": h}), None));
        }
        let png = self.capture_viewport("png", None).await?;
        let (w, h) = png_size(&png)
            .ok_or_else(|| AutomationError::execution(self.op, "Invalid PNG screenshot."))?;
        if scale >= 1.0 {
            return Ok((
                json!({"mimeType": "image/png", "data": png, "width": w, "height": h}),
                None,
            ));
        }
        let context = self.isolated_world("ochre-preview-screenshot").await?;
        let (nw, nh) = (
            (f64::from(w) * scale).round() as u32,
            (f64::from(h) * scale).round() as u32,
        );
        let shrunk = self
            .cdp(
                "Runtime.callFunctionOn",
                json!({
                    "functionDeclaration": SHRINK_PNG,
                    "executionContextId": context,
                    "arguments": [{"value": png}, {"value": nw}, {"value": nh}],
                    "awaitPromise": true, "returnByValue": true,
                }),
            )
            .await?;
        if shrunk.get("exceptionDetails").is_some() {
            return Err(AutomationError::execution(
                self.op,
                "The snapshot could not shrink its screenshot.",
            ));
        }
        let data = shrunk["result"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let (sw, sh) = png_size(&data).unwrap_or((nw, nh));
        let full_shot = full.then(|| json!({"data": png, "width": w, "height": h}));
        Ok((
            json!({"mimeType": "image/png", "data": data, "width": sw, "height": sh}),
            full_shot,
        ))
    }
}

struct Metrics {
    ratio: f64,
    width: f64,
    height: f64,
    zoom: f64,
}

enum Found {
    None,
    One(Target),
    Many(usize),
}

/// What a page threw, from `exceptionDetails`: the first line of an `Error`, or the protocol's
/// "Uncaught" with the thrown string, boolean or null, which carry no description.
pub(super) fn exception_text(details: &Value) -> String {
    let exception = &details["exception"];
    if let Some(description) = exception["description"].as_str() {
        return description.lines().next().unwrap_or_default().to_owned();
    }
    let text = details["text"]
        .as_str()
        .unwrap_or("The page threw an error.");
    match exception.get("value") {
        Some(Value::String(value)) => format!("{text} {value}"),
        Some(value) => format!("{text} {value}"),
        None => text.to_owned(),
    }
}

fn truncate_target(text: &str) -> String {
    let quoted = quote_js(text);
    if quoted.chars().count() > MAX_TARGET_CHARS {
        format!("{}...", cut_chars(&quoted, MAX_TARGET_CHARS))
    } else {
        quoted
    }
}

/// `aria-ref=<ref>` as T3's locators write it.
pub fn aria_ref(text: &str) -> Option<String> {
    let rest = text
        .trim()
        .strip_prefix("aria-ref")?
        .trim_start()
        .strip_prefix('=')?;
    let rest = rest.trim();
    (!rest.is_empty() && !rest.contains(char::is_whitespace)).then(|| rest.to_owned())
}

enum LocatorKind {
    Css(String),
    Xpath(String),
    Text(String),
    Role {
        role: String,
        name: Option<String>,
    },
    /// Playwright's `a >> b` chains and `:has-text("...")`: each step searches inside what the
    /// one before found. Steps are `css`, `xpath`, `text` and `has` (keep those holding text).
    Chain(Vec<(&'static str, String)>),
    /// A chain with a role in it: roles come from the accessibility tree, which a chain cannot use.
    Unsupported,
}

/// Splits `a >> b` outside quotes and brackets.
fn split_chain(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let (mut parts, mut current) = (Vec::new(), String::new());
    let (mut quote, mut depth, mut i) = (None::<char>, 0i32, 0);
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) => {
                if c == '\\' && i + 1 < chars.len() {
                    current.push(c);
                    i += 1;
                    current.push(chars[i]);
                } else {
                    if c == q {
                        quote = None;
                    }
                    current.push(c);
                }
            }
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                current.push(c);
            }
            None if c == '[' || c == '(' => {
                depth += 1;
                current.push(c);
            }
            None if c == ']' || c == ')' => {
                depth -= 1;
                current.push(c);
            }
            None if depth <= 0 && c == '>' && chars.get(i + 1) == Some(&'>') => {
                parts.push(std::mem::take(&mut current).trim().to_owned());
                i += 1;
            }
            None => current.push(c),
        }
        i += 1;
    }
    parts.push(current.trim().to_owned());
    parts
}

/// A CSS selector cut at its first `:has-text("...")`: what comes before, the text, and the rest.
fn split_has_text(css: &str) -> Option<(String, String, String)> {
    const MARK: &str = ":has-text(";
    let at = css.find(MARK)?;
    let after = &css[at + MARK.len()..];
    let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut text = String::new();
    let mut chars = after[1..].char_indices();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            if let Some((_, next)) = chars.next() {
                text.push(next);
            }
        } else if c == quote {
            let rest = after[1 + i + 1..].trim_start().strip_prefix(')')?;
            return Some((css[..at].to_owned(), text, rest.to_owned()));
        } else {
            text.push(c);
        }
    }
    None
}

fn css_steps(css: &str, steps: &mut Vec<(&'static str, String)>) {
    match split_has_text(css) {
        Some((before, text, rest)) => {
            if !before.trim().is_empty() {
                steps.push(("css", before));
            }
            steps.push(("has", text));
            let rest = rest.trim_start();
            if rest.starts_with(":has-text(") {
                css_steps(rest, steps);
            } else if !rest.is_empty() {
                // What follows searches inside the element that held the text.
                css_steps(&format!(":scope {rest}"), steps);
            }
        }
        None => steps.push(("css", css.to_owned())),
    }
}

fn parse_locator(text: &str) -> LocatorKind {
    let t = text.trim();
    let parts = split_chain(t);
    let has_text = t.contains(":has-text(");
    if parts.len() == 1 && !(has_text && !t.starts_with("xpath=") && !t.starts_with("text=")) {
        return parse_single(t);
    }
    let mut steps = Vec::new();
    for part in parts {
        match parse_single(&part) {
            LocatorKind::Css(css) => css_steps(&css, &mut steps),
            LocatorKind::Xpath(xp) => steps.push(("xpath", xp)),
            LocatorKind::Text(text) => steps.push(("text", text)),
            _ => return LocatorKind::Unsupported,
        }
    }
    LocatorKind::Chain(steps)
}

fn parse_single(t: &str) -> LocatorKind {
    let t = t.trim();
    if let Some(rest) = t.strip_prefix("role=") {
        let (role, tail) = match rest.find('[') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let name = tail
            .strip_prefix("[name=")
            .and_then(|n| n.strip_suffix(']'))
            .map(|n| n.trim_matches(|c| c == '"' || c == '\'').to_owned());
        return LocatorKind::Role {
            role: role.trim().to_owned(),
            name,
        };
    }
    if let Some(rest) = t.strip_prefix("text=") {
        return LocatorKind::Text(rest.trim_matches(|c| c == '"' || c == '\'').to_owned());
    }
    if let Some(rest) = t
        .strip_prefix("xpath=")
        .or_else(|| t.strip_prefix("//").map(|_| t))
    {
        return LocatorKind::Xpath(rest.to_owned());
    }
    if let Some(rest) = t.strip_prefix("css=") {
        return LocatorKind::Css(rest.to_owned());
    }
    LocatorKind::Css(t.to_owned())
}

impl LocatorKind {
    /// An expression that is the element when one matches, else how many do.
    fn expression(&self) -> String {
        match self {
            LocatorKind::Css(css) => format!(
                "(() => {{ const l = [...document.querySelectorAll({})]; return l.length === 1 ? l[0] : l.length; }})()",
                quote_js(css)
            ),
            LocatorKind::Xpath(xp) => format!(
                "(() => {{ const r = document.evaluate({}, document, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null); return r.snapshotLength === 1 ? r.snapshotItem(0) : r.snapshotLength; }})()",
                quote_js(xp)
            ),
            LocatorKind::Text(text) => format!(
                "(() => {{ const needle = {}.toLowerCase().replace(/\\s+/g, ' ').trim(); const all = [...document.querySelectorAll('body *')].filter((e) => !['SCRIPT','STYLE','NOSCRIPT'].includes(e.tagName) && (e.innerText || e.textContent || '').toLowerCase().replace(/\\s+/g, ' ').includes(needle)); const l = all.filter((e) => ![...e.children].some((c) => all.includes(c))); return l.length === 1 ? l[0] : l.length; }})()",
                quote_js(text)
            ),
            LocatorKind::Role { .. } => "0".to_owned(),
            LocatorKind::Unsupported => {
                "(() => { throw new Error('role cannot be chained'); })()".to_owned()
            }
            LocatorKind::Chain(steps) => {
                let steps = serde_json::to_string(steps).unwrap_or_else(|_| "[]".into());
                format!(
                    "(() => {{ const norm = (s) => (s || '').toLowerCase().replace(/\\s+/g, ' ').trim(); \
let cur = [document]; \
for (const [k, v] of {steps}) {{ \
if (k === 'has') {{ const n = norm(v); cur = cur.filter((e) => e !== document && norm(e.innerText || e.textContent).includes(n)); continue; }} \
const next = new Set(); \
for (const s of cur) {{ let found = []; \
if (k === 'css') found = [...s.querySelectorAll(v)]; \
else if (k === 'xpath') {{ const r = document.evaluate(v, s, null, XPathResult.ORDERED_NODE_SNAPSHOT_TYPE, null); for (let i = 0; i < r.snapshotLength; i++) found.push(r.snapshotItem(i)); }} \
else {{ const n = norm(v); const all = [...s.querySelectorAll('*')].filter((e) => !['SCRIPT','STYLE','NOSCRIPT'].includes(e.tagName) && norm(e.innerText || e.textContent).includes(n)); found = all.filter((e) => ![...e.children].some((c) => all.includes(c))); }} \
for (const f of found) next.add(f); }} \
cur = [...next]; }} \
return cur.length === 1 ? cur[0] : cur.length; }})()"
                )
            }
        }
    }
}

struct KeyDef {
    key: String,
    code: String,
    vk: u32,
    text: String,
}

fn key_definition(key: &str) -> KeyDef {
    let named = |key: &str, code: &str, vk: u32, text: &str| KeyDef {
        key: key.to_owned(),
        code: code.to_owned(),
        vk,
        text: text.to_owned(),
    };
    match key {
        "Enter" => named("Enter", "Enter", 13, "\r"),
        "Tab" => named("Tab", "Tab", 9, ""),
        "Escape" | "Esc" => named("Escape", "Escape", 27, ""),
        "Backspace" => named("Backspace", "Backspace", 8, ""),
        "Delete" => named("Delete", "Delete", 46, ""),
        "Insert" => named("Insert", "Insert", 45, ""),
        "ArrowLeft" => named("ArrowLeft", "ArrowLeft", 37, ""),
        "ArrowUp" => named("ArrowUp", "ArrowUp", 38, ""),
        "ArrowRight" => named("ArrowRight", "ArrowRight", 39, ""),
        "ArrowDown" => named("ArrowDown", "ArrowDown", 40, ""),
        "Home" => named("Home", "Home", 36, ""),
        "End" => named("End", "End", 35, ""),
        "PageUp" => named("PageUp", "PageUp", 33, ""),
        "PageDown" => named("PageDown", "PageDown", 34, ""),
        "Space" | " " => named(" ", "Space", 32, " "),
        k if k.len() > 1
            && k.starts_with('F')
            && k[1..].parse::<u32>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            let n: u32 = k[1..].parse().unwrap_or(1);
            named(k, k, 111 + n, "")
        }
        k if k.chars().count() == 1 => {
            let ch = k.chars().next().unwrap_or(' ');
            let upper = ch.to_ascii_uppercase();
            let (code, vk) = if ch.is_ascii_alphabetic() {
                (format!("Key{upper}"), upper as u32)
            } else if ch.is_ascii_digit() {
                (format!("Digit{ch}"), ch as u32)
            } else {
                (String::new(), 0)
            };
            KeyDef {
                key: k.to_owned(),
                code,
                vk,
                text: k.to_owned(),
            }
        }
        other => named(other, other, 0, ""),
    }
}

fn ctrl_command(key: &str) -> Option<&'static str> {
    match key.to_ascii_lowercase().as_str() {
        "a" => Some("selectAll"),
        "c" => Some("copy"),
        "v" => Some("paste"),
        "x" => Some("cut"),
        "z" => Some("undo"),
        "y" => Some("redo"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aria_refs_are_read_from_locators() {
        assert_eq!(
            aria_ref("aria-ref=ochre-ab12-e7"),
            Some("ochre-ab12-e7".into())
        );
        assert_eq!(aria_ref(" aria-ref = e3 "), Some("e3".into()));
        assert_eq!(aria_ref("aria-ref=a b"), None);
        assert_eq!(aria_ref("button.save"), None);
    }

    #[test]
    fn a_thrown_value_is_named_in_the_error() {
        let thrown =
            |exception: Value| exception_text(&json!({"text": "Uncaught", "exception": exception}));
        assert_eq!(
            thrown(json!({"type": "string", "value": "boom"})),
            "Uncaught boom"
        );
        assert_eq!(
            thrown(json!({"type": "object", "subtype": "null", "value": null})),
            "Uncaught null"
        );
        assert_eq!(thrown(json!({"type": "undefined"})), "Uncaught");
        assert_eq!(
            thrown(json!({"type": "object", "description": "Error: no\n    at <anonymous>:1:7"})),
            "Error: no"
        );
    }

    #[test]
    fn keys_map_to_protocol_definitions() {
        let enter = key_definition("Enter");
        assert_eq!((enter.vk, enter.text.as_str()), (13, "\r"));
        let a = key_definition("a");
        assert_eq!((a.code.as_str(), a.vk), ("KeyA", 65));
        assert_eq!(key_definition("F5").vk, 116);
        assert_eq!(ctrl_command("A"), Some("selectAll"));
    }

    #[test]
    fn locators_are_css_role_text_or_xpath() {
        assert!(
            matches!(parse_locator("role=button[name=\"Save\"]"), LocatorKind::Role { role, name } if role == "button" && name.as_deref() == Some("Save"))
        );
        assert!(matches!(parse_locator("text=Save"), LocatorKind::Text(t) if t == "Save"));
        assert!(matches!(parse_locator("//div"), LocatorKind::Xpath(_)));
        assert!(matches!(parse_locator("#go"), LocatorKind::Css(c) if c == "#go"));
    }

    #[test]
    fn chains_and_has_text_become_steps() {
        let steps = |t: &str| match parse_locator(t) {
            LocatorKind::Chain(steps) => steps
                .into_iter()
                .map(|(k, v)| format!("{k}:{v}"))
                .collect::<Vec<_>>(),
            _ => panic!("not a chain: {t}"),
        };
        assert_eq!(steps("#list >> text=Save"), ["css:#list", "text:Save"]);
        assert_eq!(
            steps("css=.card >> xpath=.//a"),
            ["css:.card", "xpath:.//a"]
        );
        assert_eq!(
            steps("article:has-text(\"Hello there\")"),
            ["css:article", "has:Hello there"]
        );
        assert_eq!(
            steps("li:has-text('A >> B') > button"),
            ["css:li", "has:A >> B", "css::scope > button"]
        );
        assert_eq!(
            steps("div >> li:has-text(\"x\")"),
            ["css:div", "css:li", "has:x"]
        );
        // A `>>` inside quotes stays text; a child combinator stays CSS.
        assert!(matches!(parse_locator("a > b"), LocatorKind::Css(_)));
        assert!(matches!(
            parse_locator("[title='a >> b']"),
            LocatorKind::Css(_)
        ));
        assert!(matches!(
            parse_locator("role=button >> text=Ok"),
            LocatorKind::Unsupported
        ));
    }
}
