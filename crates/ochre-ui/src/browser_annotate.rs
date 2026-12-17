//! T3's Annotate tool of the Browser tab: the toolbar button, the overlay in the page, and what
//! it sends back.
//!
//! T3 (`PreviewView.tsx` `handlePickElement`, `Manager.ts` `pickElement`) starts the overlay in
//! the guest's preload and takes the screenshot in the main process. Ochre does both over the
//! page's protocol connection: an isolated world is made in the main frame, the overlay
//! (`annotate/overlay.js`) runs in it and its promise settles when the person submits or
//! cancels; the page's own world gets `annotate/page_world.js` for React's fibers. Then the
//! viewport is captured, cropped (`annotation::crop_png`), the overlay taken down, and the
//! annotation goes into the composer as a chip with the crop as an image attachment.

use ochre_i18n::t;
use serde_json::{Value, json};

use crate::annotation::{PreviewAnnotation, Submitted};
use crate::app::{AppState, Incoming};
use rune::Tx;

const OVERLAY_JS: &str = include_str!("annotate/overlay.js");
const PAGE_WORLD_JS: &str = include_str!("annotate/page_world.js");
const OVERLAY_CSS: &str = include_str!("annotate/overlay.css");
const WORLD_NAME: &str = "ochre-annotate";
/// Where the page world keeps its undo, and where the overlay keeps its controls.
const PAGE_WORLD_DISPOSE: &str = "window[Symbol.for('ochre.annotate.pageWorld')]?.()";

/// One protocol answer of an annotation, on its way back to the window.
#[derive(Debug)]
pub(crate) enum Step {
    Frame(Result<Value, String>),
    World(Result<Value, String>),
    /// The overlay's promise settled.
    Result(Result<Value, String>),
    Screenshot(Result<Value, String>),
}

/// The annotation in progress.
pub(crate) struct Annotate {
    pub(crate) tab: String,
    pub(crate) seq: u64,
    nonce: String,
    /// The overlay's isolated world, once made.
    context: Option<i64>,
    send_enabled: bool,
    /// What the overlay returned, while the viewport is being captured.
    submitted: Option<Box<Submitted>>,
}

impl crate::browser_tools::BrowserTools {
    /// Whether an annotation is running on the tab.
    pub(crate) fn annotating(&self, tab: &str) -> bool {
        self.annotate.as_ref().is_some_and(|a| a.tab == tab)
    }
}

/// T3's default annotation theme, from the window's palette (T3 reads its own CSS variables).
fn overlay_theme(kit: &rune_kit::Kit) -> Value {
    let c = &kit.c;
    let css = |color: rune::Color| color.hex();
    json!({
        "colorScheme": if kit.dark { "dark" } else { "light" },
        "radius": "0.625rem",
        "background": css(c.bg_base),
        "foreground": css(c.text_base),
        "popover": css(c.bg_base),
        "popoverForeground": css(c.text_base),
        "primary": css(c.bg_accent),
        "primaryForeground": "white",
        "muted": css(c.text_base.alpha(0.05)),
        "mutedForeground": css(c.text_muted),
        "accent": css(c.hover),
        "accentForeground": css(c.text_base),
        "border": css(c.border_base),
        "input": css(c.border_strong),
        "ring": css(c.bg_accent),
        "fontSans": "system-ui, sans-serif",
        "fontMono": "ui-monospace, monospace",
    })
}

/// The expression that starts the overlay in its world.
fn overlay_expression(theme: &Value, send_enabled: bool, nonce: &str) -> String {
    let options = json!({
        "theme": theme,
        "sendEnabled": send_enabled,
        "nonce": nonce,
        "css": OVERLAY_CSS,
    });
    format!("({OVERLAY_JS})({options})")
}

/// The expression that installs the page's own half.
fn page_world_expression(nonce: &str) -> String {
    format!("({PAGE_WORLD_JS})({})", json!(nonce))
}

/// What a `Runtime.evaluate` answer holds: its value, or why there is none.
fn evaluated(answer: Result<Value, String>) -> Result<Value, String> {
    let answer = answer?;
    if let Some(details) = answer.get("exceptionDetails") {
        let text = details
            .pointer("/exception/description")
            .or_else(|| details.get("text"))
            .and_then(Value::as_str)
            .unwrap_or("the script failed");
        return Err(text.to_owned());
    }
    Ok(answer
        .pointer("/result/value")
        .cloned()
        .unwrap_or(Value::Null))
}

impl AppState {
    fn annotate_call(
        &self,
        tab: &str,
        seq: u64,
        method: &str,
        params: Value,
        step: impl FnOnce(Result<Value, String>) -> Step + 'static,
    ) {
        let Some(page) = self.browser.pages.get(tab) else {
            return;
        };
        let (sender, wake, tab) = (self.sender.clone(), self.wake.clone(), tab.to_owned());
        page.view().cdp_send(
            method,
            params,
            None,
            Box::new(move |answer| {
                if sender
                    .send(Incoming::Annotate {
                        tab,
                        seq,
                        step: step(answer),
                    })
                    .is_ok()
                {
                    wake();
                }
            }),
        );
    }

    /// Runs `expression` in the overlay's world or, without a context, the page's own, and
    /// forgets the answer.
    fn annotate_run(&self, tab: &str, context: Option<i64>, expression: &str) {
        let Some(page) = self.browser.pages.get(tab) else {
            return;
        };
        let mut params = json!({"expression": expression, "silent": true});
        if let Some(context) = context {
            params["contextId"] = json!(context);
        }
        page.view()
            .cdp_send("Runtime.evaluate", params, None, Box::new(|_| {}));
    }

    /// T3's `handlePickElement`: the toolbar button starts an annotation, or cancels the one
    /// running.
    pub(crate) fn annotate_toggle(&mut self, tab: &str) {
        if self.browser.tools.annotating(tab) {
            self.annotate_cancel();
            return;
        }
        // One at a time: starting here replaces another tab's.
        self.annotate_cancel();
        let Some(page) = self.browser.pages.get(tab) else {
            return;
        };
        self.browser.tools.annotate_seq += 1;
        let seq = self.browser.tools.annotate_seq;
        let session = Annotate {
            tab: tab.to_owned(),
            seq,
            nonce: format!("ochre-annotate-{}", uuid::Uuid::new_v4().simple()),
            context: None,
            // T3: only where the thread may be sent to.
            send_enabled: self.browser_thread().is_some(),
            submitted: None,
        };
        let nonce = session.nonce.clone();
        self.browser.tools.annotate = Some(Box::new(session));
        // The overlay takes keys, so the page gets the keyboard (T3 focuses the guest).
        page.view().focus();
        self.annotate_run(tab, None, &page_world_expression(&nonce));
        self.annotate_call(tab, seq, "Page.getFrameTree", json!({}), Step::Frame);
    }

    /// Stops the running annotation and takes its overlay down (T3's `cancelPickElement`).
    pub(crate) fn annotate_cancel(&mut self) {
        let Some(session) = self.browser.tools.annotate.take() else {
            return;
        };
        self.annotate_cleanup(&session, "cancel");
    }

    /// The page navigated away: its overlay is gone with it.
    pub(crate) fn annotate_dropped(&mut self, tab: &str) {
        if self.browser.tools.annotating(tab) {
            self.browser.tools.annotate = None;
        }
    }

    fn annotate_cleanup(&self, session: &Annotate, end: &str) {
        if let Some(context) = session.context {
            self.annotate_run(
                &session.tab,
                Some(context),
                &format!("globalThis.__ochreAnnotateControl?.{end}()"),
            );
        }
        self.annotate_run(&session.tab, None, PAGE_WORLD_DISPOSE);
    }

    /// One protocol answer of the running annotation; the composer takes the keyboard when the
    /// annotation lands in it.
    pub(crate) fn annotate_step(&mut self, tab: &str, seq: u64, step: Step, tx: &mut Tx) {
        if self.annotate_advance(tab, seq, step) {
            tx.focus("composer", false);
        }
    }

    /// [`Self::annotate_step`] without the focus: whether the annotation went into the composer.
    pub(crate) fn annotate_advance(&mut self, tab: &str, seq: u64, step: Step) -> bool {
        let current = self
            .browser
            .tools
            .annotate
            .as_ref()
            .is_some_and(|a| a.tab == tab && a.seq == seq);
        if !current {
            return false;
        }
        match step {
            Step::Frame(answer) => {
                let frame = answer
                    .ok()
                    .and_then(|v| v.pointer("/frameTree/frame/id").cloned());
                let Some(frame) = frame else {
                    self.annotate_cancel();
                    return false;
                };
                self.annotate_call(
                    tab,
                    seq,
                    "Page.createIsolatedWorld",
                    json!({"frameId": frame, "worldName": WORLD_NAME}),
                    Step::World,
                );
            }
            Step::World(answer) => {
                let context = answer
                    .ok()
                    .and_then(|v| v.get("executionContextId").and_then(Value::as_i64));
                let (Some(context), Some(session)) =
                    (context, self.browser.tools.annotate.as_mut())
                else {
                    self.annotate_cancel();
                    return false;
                };
                session.context = Some(context);
                let (nonce, send) = (session.nonce.clone(), session.send_enabled);
                let look = crate::theme::look(&self.settings.appearance, self.system_dark.get());
                let expression = overlay_expression(&overlay_theme(&look.kit), send, &nonce);
                self.annotate_call(
                    tab,
                    seq,
                    "Runtime.evaluate",
                    json!({
                        "expression": expression,
                        "contextId": context,
                        "awaitPromise": true,
                        "returnByValue": true,
                    }),
                    |answer| Step::Result(evaluated(answer)),
                );
                #[cfg(debug_assertions)]
                self.debug_annotate_begin(tab);
            }
            Step::Result(answer) => {
                // A cancel, a navigation (the world is gone) and a failure all end the pick.
                let Some(value) = answer.ok().filter(|v| v["status"] == "submitted") else {
                    self.annotate_cancel();
                    return false;
                };
                let Ok(submitted) = serde_json::from_value::<Submitted>(value) else {
                    self.annotate_cancel();
                    return false;
                };
                if let Some(session) = self.browser.tools.annotate.as_mut() {
                    session.submitted = Some(Box::new(submitted));
                }
                self.annotate_call(
                    tab,
                    seq,
                    "Page.captureScreenshot",
                    json!({"format": "png", "fromSurface": true}),
                    Step::Screenshot,
                );
            }
            Step::Screenshot(answer) => {
                let Some(session) = self.browser.tools.annotate.take() else {
                    return false;
                };
                let Some(submitted) = session.submitted.clone() else {
                    return false;
                };
                // The overlay stayed up for the capture: its marks are in the picture.
                self.annotate_cleanup(&session, "finish");
                let crop = answer.ok().and_then(|v| {
                    use base64::Engine;
                    let png = base64::engine::general_purpose::STANDARD
                        .decode(v.get("data")?.as_str()?)
                        .ok()?;
                    crate::annotation::crop_png(&png, &submitted)
                });
                self.annotation_attached(&submitted, crop);
                return true;
            }
        }
        false
    }

    /// T3's `handlePickElement` after the pick: the annotation joins the composer, with the
    /// crop as an image, and is sent when it was submitted with Ctrl+Enter.
    fn annotation_attached(&mut self, submitted: &Submitted, crop: Option<Vec<u8>>) {
        let annotation = &submitted.annotation;
        // Send annotations even if the optional crop fails; a failed one is dropped so the
        // record cannot claim an attachment.
        if crop.is_none() {
            self.toast(
                t!("Could not capture the picked element"),
                Some(t!("The annotation was kept without the screenshot.")),
                true,
                ochre_wire::source_control::Cta::None,
            );
        }
        let record = PreviewAnnotation::new(annotation, crop.is_some());
        self.insert_chip(
            record.element(),
            &PreviewAnnotation::label_of(annotation),
            true,
        );
        if let Some(png) = crop {
            let name = crate::annotation::screenshot_name(&annotation.id);
            #[cfg(not(target_arch = "wasm32"))]
            match crate::client_calls::save_attachment(&self.client, &name, &png) {
                Ok(file) => self.attached(
                    None,
                    Ok(vec![crate::attachments::Pending {
                        file,
                        name,
                        size: png.len() as u64,
                    }]),
                ),
                Err(error) => self.say(error),
            }
            #[cfg(target_arch = "wasm32")]
            {
                let (client, size) = (self.client.clone(), png.len() as u64);
                let saved_as = name.clone();
                self.ask_then(
                    async move {
                        crate::client_calls::save_attachment_async(&client, &saved_as, &png).await
                    },
                    move |state, saved| match saved {
                        Ok(file) => state.attached(
                            None,
                            Ok(vec![crate::attachments::Pending { file, name, size }]),
                        ),
                        Err(error) => state.say(error),
                    },
                );
            }
        }
        if submitted.submission == "send" && self.browser_thread().is_some() {
            self.send_composer_as(false);
        }
    }

    /// Whether the toolbar button can start an annotation: the page is there and rendered.
    pub(crate) fn annotate_available(&self, tab: &ochre_wire::preview::PreviewTab) -> bool {
        use ochre_wire::preview::NavStatus;
        !matches!(tab.nav, NavStatus::Idle | NavStatus::LoadFailed { .. })
            && self.browser.pages.contains_key(&tab.tab_id)
    }
}

// --- the debug driver ----------------------------------------------------------------------------

/// `OCHRE_DEBUG_ANNOTATE=<file>`: a JSON list of protocol calls (`{"method", "params", "wait"}`,
/// the wait in milliseconds after the call; `{"shot": <png path>}` saves a viewport capture) sent to the page once the overlay is up, so a
/// real-window check can drive it with protocol input events and no OS input (debug builds).
#[cfg(debug_assertions)]
pub(crate) struct DebugScript {
    steps: std::collections::VecDeque<(String, Value, f64, Option<String>)>,
    next_at: f64,
}

#[cfg(debug_assertions)]
impl AppState {
    /// The debug hook starts the annotation of the first page that loads.
    pub(crate) fn debug_annotate_tick(&mut self, tab: &str, tx: &mut Tx) {
        use ochre_wire::preview::NavStatus;
        if self.browser.tools.debug_annotate.is_none()
            && self.platform.env("OCHRE_DEBUG_ANNOTATE").is_some()
            && !self.browser.tools.debug_annotate_started
            && self
                .browser
                .tab(tab)
                .is_some_and(|t| matches!(t.nav, NavStatus::Success { .. }))
            && self.browser.pages.get(tab).is_some_and(|p| p.visible.get())
        {
            self.browser.tools.debug_annotate_started = true;
            self.annotate_toggle(tab);
        }
        let now = self.clock;
        if self.platform.env("OCHRE_DEBUG_ANNOTATE").is_some() {
            tx.wake_at(now + 0.25);
        }
        let ready = self
            .browser
            .tools
            .debug_annotate
            .as_ref()
            .is_some_and(|s| now >= s.next_at);
        if !ready {
            return;
        }
        let Some(script) = self.browser.tools.debug_annotate.as_mut() else {
            return;
        };
        let Some((method, params, wait, shot)) = script.steps.pop_front() else {
            self.browser.tools.debug_annotate = None;
            return;
        };
        script.next_at = now + wait / 1000.0;
        let platform = self.platform.clone();
        if let Some(page) = self.browser.pages.get(tab) {
            let name = method.clone();
            page.view().cdp_send(
                &method,
                params,
                None,
                Box::new(move |answer| match (answer, shot) {
                    (Err(error), _) => eprintln!("debug annotate {name}: {error}"),
                    (Ok(value), Some(path)) => {
                        use base64::Engine;
                        if let Some(png) = value["data"]
                            .as_str()
                            .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
                        {
                            let _ = platform.write(std::path::Path::new(&path), &png);
                        }
                    }
                    _ => {}
                }),
            );
        }
    }

    fn debug_annotate_begin(&mut self, _tab: &str) {
        let Some(path) = self.platform.env("OCHRE_DEBUG_ANNOTATE") else {
            return;
        };
        let Ok(text) = self
            .platform
            .read(std::path::Path::new(&path))
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        else {
            return;
        };
        let Ok(Value::Array(steps)) = serde_json::from_str::<Value>(&text) else {
            return;
        };
        let steps = steps
            .into_iter()
            .filter_map(|s| {
                let shot = s.get("shot").and_then(Value::as_str).map(str::to_owned);
                let method = match &shot {
                    Some(_) => "Page.captureScreenshot",
                    None => s.get("method")?.as_str()?,
                };
                let default = if shot.is_some() {
                    json!({"format": "png"})
                } else {
                    json!({})
                };
                Some((
                    method.to_owned(),
                    s.get("params").cloned().unwrap_or(default),
                    s.get("wait").and_then(Value::as_f64).unwrap_or(100.0),
                    shot,
                ))
            })
            .collect();
        self.browser.tools.debug_annotate = Some(Box::new(DebugScript {
            steps,
            next_at: self.clock + 0.8,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_overlay_expression_is_a_call_with_its_options() {
        let theme = json!({"colorScheme": "dark"});
        let text = overlay_expression(&theme, true, "n1");
        assert!(text.starts_with("(// Ochre's Annotate overlay"));
        assert!(text.contains("\"sendEnabled\":true"));
        assert!(text.contains("\"nonce\":\"n1\""));
        assert!(text.contains("data-ochre-annotation-ui"));
        assert!(page_world_expression("n2").ends_with("(\"n2\")"));
        // The overlay's stylesheet travels in the call, renamed away from T3's variables.
        assert!(OVERLAY_CSS.contains("--ochre-primary"));
        assert!(!OVERLAY_CSS.contains("--t3-"));
    }

    #[test]
    fn evaluated_answers_give_their_value_or_the_exception() {
        assert_eq!(
            evaluated(Ok(
                json!({"result": {"type": "object", "value": {"status": "cancelled"}}})
            ))
            .expect("a value"),
            json!({"status": "cancelled"})
        );
        let error = evaluated(Ok(json!({
            "result": {"type": "object"},
            "exceptionDetails": {"text": "Uncaught", "exception": {"description": "Error: boom"}}
        })))
        .expect_err("an exception");
        assert_eq!(error, "Error: boom");
        assert!(evaluated(Err("gone".into())).is_err());
    }
}
