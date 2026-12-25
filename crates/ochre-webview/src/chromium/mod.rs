//! Pages on Linux: a headless Chromium as a child process (see [`process`]), one page target per
//! view, its pictures painted by the UI and a person's input sent to it. That works alike on X11
//! and Wayland, and the UI's own menus can lie over a page.
//!
//! A page has two protocol sessions. `own` is this module's: it paints, reports navigation and
//! answers sign-ins. `public` carries the protocol calls of the view's owner, so that an agent's
//! recording or interception cannot disturb what a person sees.

mod browser;
mod find;
mod frames;
mod input;
mod install;
mod page;
mod process;
#[cfg(test)]
mod real_tests;
mod saves;
mod unzip;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use crate::{EventSink, Install, Problem, View, ViewFactory, ViewSpec};
use browser::Browser;
use page::{Page, PageView};
use process::{Wake, locked};

/// A browser runs on one profile folder, and with the switches a sandboxed view needs.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    dir: PathBuf,
    proxy: Option<u16>,
}

/// What every view shares.
pub(crate) struct Shared {
    /// Where the views' folders are; a downloaded browser goes there too.
    home: PathBuf,
    /// Where files the pages download go.
    saves: PathBuf,
    wake: Wake,
    /// A browser runs for as long as a view uses it.
    browsers: RefCell<HashMap<Key, Weak<Browser>>>,
    problem: RefCell<Option<Problem>>,
    install: Arc<Mutex<Install>>,
}

impl Shared {
    fn downloads(&self) -> PathBuf {
        self.home.join("chromium")
    }

    /// The browser for a view, started when none runs for it.
    fn browser(&self, spec: &ViewSpec) -> Result<Rc<Browser>, String> {
        let key = Key {
            dir: spec
                .data_dir
                .clone()
                .unwrap_or_else(|| self.home.join("default")),
            proxy: spec.sandbox.as_ref().map(|s| s.proxy_port),
        };
        let mut browsers = self.browsers.borrow_mut();
        browsers.retain(|_, browser| browser.strong_count() > 0);
        if let Some(browser) = browsers.get(&key).and_then(Weak::upgrade)
            && !browser.ended()
        {
            return Ok(browser);
        }
        let named = std::env::var_os("OCHRE_CHROMIUM_BIN");
        let path = std::env::var_os("PATH");
        let Some(program) = find::browser(named.as_deref(), path.as_deref(), &self.downloads())
        else {
            *self.problem.borrow_mut() = Some(Problem::Missing);
            return Err("No Chromium browser was found.".to_owned());
        };
        *self.problem.borrow_mut() = None;
        let browser = Browser::start(program, key.dir.clone(), key.proxy, self.wake.clone())?;
        browsers.insert(key, Rc::downgrade(&browser));
        Ok(browser)
    }

    /// A browser ended before it said anything: why the next one would too.
    fn did_not_start(&self, words: &str) {
        let sandbox = [
            "No usable sandbox",
            "without --no-sandbox",
            "namespace sandbox",
        ];
        *self.problem.borrow_mut() = Some(if sandbox.iter().any(|s| words.contains(s)) {
            Problem::NoSandbox
        } else {
            Problem::Failed(short(words))
        });
    }
}

/// The last line that says something, cut to what a tab can show.
fn short(words: &str) -> String {
    let line = words
        .lines()
        .rev()
        .find(|l| l.contains("error while loading") || l.contains("FATAL"))
        .or_else(|| words.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or_default();
    line.trim().chars().take(300).collect()
}

/// Makes views that run in a Chromium of the system, or in one Ochre downloaded.
pub struct ChromiumFactory(Rc<Shared>);

impl ChromiumFactory {
    /// `home` is the folder of the views' profiles; `wake` is called from any thread when
    /// [`ViewFactory::pump`] has something to deliver.
    pub fn new(home: PathBuf, wake: Wake) -> Self {
        Self(Rc::new(Shared {
            saves: saves::folder(
                std::env::var_os("HOME").as_deref(),
                std::env::var_os("XDG_CONFIG_HOME").as_deref(),
            )
            .unwrap_or_else(|| home.join("downloads")),
            home,
            wake,
            browsers: RefCell::default(),
            problem: RefCell::default(),
            install: Arc::default(),
        }))
    }
}

impl ViewFactory for ChromiumFactory {
    fn create(&self, spec: ViewSpec, sink: EventSink) -> Result<Box<dyn View>, String> {
        Ok(Box::new(PageView(Page::open(self.0.clone(), spec, sink)?)))
    }

    fn pump(&self) {
        let browsers: Vec<Rc<Browser>> = self
            .0
            .browsers
            .borrow()
            .values()
            .filter_map(Weak::upgrade)
            .collect();
        for browser in browsers {
            if let Some(words) = browser.pump() {
                self.0.did_not_start(&words);
            }
        }
    }

    fn problem(&self) -> Option<Problem> {
        self.0.problem.borrow().clone()
    }

    fn install(&self) {
        if !matches!(*locked(&self.0.install), Install::Running { .. }) {
            install::start(
                self.0.downloads(),
                self.0.install.clone(),
                self.0.wake.clone(),
            );
        }
    }

    fn installing(&self) -> Install {
        let state = locked(&self.0.install).clone();
        if state == Install::Idle
            && self.problem() == Some(Problem::Missing)
            && install::installed(&self.0.downloads()).is_some()
        {
            *self.0.problem.borrow_mut() = None;
        }
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_sandbox_is_told_apart_from_a_missing_library() {
        let factory = ChromiumFactory::new("/nowhere".into(), Arc::new(|| {}));
        factory.0.did_not_start(
            "[1:1:FATAL:zygote_host_impl_linux.cc(132)] No usable sandbox! If you are running on Ubuntu 23.10+",
        );
        assert_eq!(factory.problem(), Some(Problem::NoSandbox));
        let line = "chrome: error while loading shared libraries: libnss3.so: cannot open";
        factory.0.did_not_start(&format!("{line}\n\n"));
        assert_eq!(factory.problem(), Some(Problem::Failed(line.into())));
    }
}
