//! One running browser as the UI thread sees it: answers go to whoever asked, events to the
//! page whose session they name.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use serde_json::{Value, json};

use super::find;
use super::page::Page;
use super::process::{Arrived, Process, Wake};
use super::saves;
use crate::CdpReply;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Own,
    /// A frame of the page that runs in a process of its own.
    Framed,
    Public,
    /// A target the view's owner attached to by itself.
    PublicChild,
}

pub struct Browser {
    process: Process,
    waiting: RefCell<HashMap<u64, CdpReply>>,
    sessions: RefCell<HashMap<String, (Weak<Page>, Side)>>,
    pages: RefCell<Vec<Weak<Page>>>,
    /// What the pages say they are: a browser a person uses.
    pub user_agent: RefCell<String>,
    spoke: Cell<bool>,
    ended: Cell<bool>,
    screens: Cell<i32>,
    /// Files on their way, by the name the browser gives them until they are whole.
    saving: RefCell<HashMap<String, PathBuf>>,
}

/// The switches every browser gets. `proxy` is a sandboxed view's: every request goes through
/// the loopback proxy (loopback included), and WebRTC has no UDP, which no proxy carries.
fn switches(shell: bool, proxy: Option<u16>) -> Vec<String> {
    let mut args: Vec<String> = [
        "--no-first-run",
        "--no-default-browser-check",
        "--no-startup-window",
        "--block-new-web-contents",
        "--disable-background-networking",
        "--disable-component-update",
        "--disable-default-apps",
        "--disable-extensions",
        // A page that comes back from it tells of no new document.
        "--disable-features=BackForwardCache",
        "--disable-sync",
        "--disable-breakpad",
        "--disable-search-engine-choice-screen",
        "--hide-crash-restore-bubble",
        "--metrics-recording-only",
        "--password-store=basic",
        "--force-color-profile=srgb",
        "--font-render-hinting=slight",
    ]
    .map(str::to_owned)
    .into();
    if !shell {
        args.push("--headless=new".to_owned());
    }
    if let Some(port) = proxy {
        args.extend([
            format!("--proxy-server=socks5://127.0.0.1:{port}"),
            "--proxy-bypass-list=<-loopback>".to_owned(),
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_owned(),
        ]);
    }
    args
}

/// Keeps WebRTC off UDP in a whole Chrome, which reads this from the profile and passes over the
/// switch that tells the headless shell.
fn no_udp(profile: &Path) -> std::io::Result<()> {
    let file = profile.join("Default/Preferences");
    let kept = std::fs::read(&file).ok();
    let mut all: Value = kept
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    if !all["webrtc"].is_object() {
        all["webrtc"] = json!({});
    }
    all["webrtc"]["ip_handling_policy"] = json!("disable_non_proxied_udp");
    std::fs::create_dir_all(profile.join("Default"))?;
    std::fs::write(file, all.to_string())
}

impl Browser {
    pub fn start(
        program: PathBuf,
        dir: PathBuf,
        proxy: Option<u16>,
        wake: Wake,
    ) -> Result<Rc<Self>, String> {
        let shell = find::is_shell(&program);
        if proxy.is_some() && !shell {
            // Without it the page could reach the network past the proxy.
            no_udp(&dir).map_err(|e| e.to_string())?;
        }
        let browser = Rc::new(Self {
            process: Process::start(program, dir, switches(shell, proxy), wake),
            waiting: RefCell::default(),
            sessions: RefCell::default(),
            pages: RefCell::default(),
            user_agent: RefCell::default(),
            spoke: Cell::new(false),
            ended: Cell::new(false),
            screens: Cell::new(0),
            saving: RefCell::default(),
        });
        let me = Rc::downgrade(&browser);
        browser.call(
            "Browser.getVersion",
            json!({}),
            None,
            Box::new(move |answer| {
                if let (Some(me), Ok(version)) = (me.upgrade(), answer) {
                    let agent = version["userAgent"].as_str().unwrap_or_default();
                    *me.user_agent.borrow_mut() = agent.replace("HeadlessChrome", "Chrome");
                }
            }),
        );
        // Crashes are told of targets.
        browser.tell("Target.setDiscoverTargets", json!({"discover": true}), None);
        Ok(browser)
    }

    pub fn call(&self, method: &str, params: Value, session: Option<&str>, reply: CdpReply) {
        if self.ended.get() {
            return reply(Err("the browser has ended".to_owned()));
        }
        let id = self.process.link.send(method, &params, session);
        self.waiting.borrow_mut().insert(id, reply);
    }

    /// Sends a command nobody waits for.
    pub fn tell(&self, method: &str, params: Value, session: Option<&str>) {
        self.process.link.send(method, &params, session);
    }

    pub fn frames(&self) -> &super::frames::Frames {
        &self.process.frames
    }

    pub fn join(&self, page: &Rc<Page>) {
        self.pages.borrow_mut().push(Rc::downgrade(page));
    }

    pub fn listen(&self, session: &str, page: &Weak<Page>, side: Side) {
        self.sessions
            .borrow_mut()
            .insert(session.to_owned(), (page.clone(), side));
    }

    pub fn ended(&self) -> bool {
        self.ended.get()
    }

    /// Where a new page's own screen begins: beside those of the others.
    pub fn next_screen(&self) -> i32 {
        let n = self.screens.get() % 10_000 + 1;
        self.screens.set(n);
        n * 20_000
    }

    #[cfg(test)]
    pub fn pid(&self) -> Option<i32> {
        self.process.pid()
    }

    /// Hands over what arrived. A browser that ended before it ever spoke gives its last words.
    pub fn pump(self: &Rc<Self>) -> Option<String> {
        for arrived in self.process.take() {
            match arrived {
                Arrived::Message(message) => self.message(message),
                Arrived::Ended(words) => {
                    self.ended.set(true);
                    let waiting = std::mem::take(&mut *self.waiting.borrow_mut());
                    for reply in waiting.into_values() {
                        reply(Err("the browser has ended".to_owned()));
                    }
                    for page in self.pages.take().iter().filter_map(Weak::upgrade) {
                        page.browser_ended();
                    }
                    return (!self.spoke.get()).then_some(words);
                }
            }
        }
        None
    }

    fn message(self: &Rc<Self>, mut message: Value) {
        self.spoke.set(true);
        if let Some(id) = message["id"].as_u64() {
            let reply = self.waiting.borrow_mut().remove(&id);
            if let Some(reply) = reply {
                reply(match message.get_mut("error") {
                    Some(error) => Err(error["message"]
                        .as_str()
                        .unwrap_or("the call failed")
                        .to_owned()),
                    None => Ok(message["result"].take()),
                });
            }
            return;
        }
        let params = message["params"].take();
        let method = message["method"].as_str().unwrap_or_default();
        let Some(session) = message["sessionId"].as_str() else {
            return self.about_a_target(method, &params);
        };
        let found = self.sessions.borrow().get(session).cloned();
        if let Some((page, side)) = found
            && let Some(page) = page.upgrade()
        {
            page.event(side, method, params, session);
        }
        if method == "Target.detachedFromTarget"
            && let Some(gone) = message["params"]["sessionId"].as_str()
        {
            self.sessions.borrow_mut().remove(gone);
        }
    }

    fn about_a_target(&self, method: &str, params: &Value) {
        if let Some(what) = method.strip_prefix("Browser.download") {
            return self.about_a_file(what, params);
        }
        if method != "Target.targetCrashed" {
            return;
        }
        self.pages.borrow_mut().retain(|p| p.strong_count() > 0);
        let page = self
            .pages
            .borrow()
            .iter()
            .filter_map(Weak::upgrade)
            .find(|p| params["targetId"].as_str().is_some_and(|t| p.is_target(t)));
        if let Some(page) = page {
            page.crashed();
        }
    }
}

impl Browser {
    fn about_a_file(&self, what: &str, params: &Value) {
        let guid = params["guid"].as_str().unwrap_or_default();
        if what == "WillBegin" {
            let pages: Vec<Rc<Page>> = self
                .pages
                .borrow()
                .iter()
                .filter_map(Weak::upgrade)
                .collect();
            let Some(page) = pages.first() else {
                return;
            };
            let taken: Vec<PathBuf> = self.saving.borrow().values().cloned().collect();
            let name = params["suggestedFilename"].as_str().unwrap_or_default();
            let to = saves::free(page.saves(), name, &|p| {
                p.exists() || taken.iter().any(|t| t == p)
            });
            self.saving.borrow_mut().insert(guid.to_owned(), to.clone());
            let url = params["url"].as_str().unwrap_or_default();
            let frame = params["frameId"].as_str().unwrap_or_default();
            // One a frame of a page began is told by the first page.
            if !pages.iter().any(|p| p.downloads(frame, url, &to)) {
                page.downloaded(url, &to);
            }
            return;
        }
        let done = params["state"] == "completed";
        if done || params["state"] == "canceled" {
            let to = self.saving.borrow_mut().remove(guid);
            if let (true, Some(to)) = (done, to)
                && let Some(folder) = to.parent()
            {
                let _ = std::fs::rename(folder.join(guid), &to);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_keeps_its_preferences_and_loses_udp() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("Default/Preferences");
        no_udp(dir.path()).expect("a new profile");
        std::fs::write(&file, r#"{"a":1,"webrtc":{"b":2}}"#).expect("write");
        no_udp(dir.path()).expect("an old one");
        let all: Value =
            serde_json::from_slice(&std::fs::read(&file).expect("read")).expect("json");
        let wanted =
            json!({"a": 1, "webrtc": {"b": 2, "ip_handling_policy": "disable_non_proxied_udp"}});
        assert_eq!(all, wanted);
    }

    #[test]
    fn a_sandboxed_view_reaches_the_network_only_through_the_proxy() {
        let args = switches(true, Some(4242));
        for wanted in [
            "--proxy-server=socks5://127.0.0.1:4242",
            "--proxy-bypass-list=<-loopback>",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--block-new-web-contents",
        ] {
            assert!(args.iter().any(|a| a == wanted), "{wanted}");
        }
    }

    #[test]
    fn no_browser_runs_without_its_own_sandbox() {
        for args in [switches(false, None), switches(true, Some(1))] {
            assert!(!args.iter().any(|a| a.contains("no-sandbox")));
        }
    }
}
