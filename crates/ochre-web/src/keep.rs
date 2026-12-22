//! What the page keeps in the browser (7.4 W11): whose it is, when it is written, and when it
//! goes. The format is `ochre_client::cache`, the database `dev/web/store.js`, which the loader
//! has asked whether anything kept may be shown before the app starts.
//!
//! Every way access ends comes through here or the loader: a refused ticket (a revoked or expired
//! session, also one revoked while the page was closed), signing out, and a ticket for another
//! session or home than the page started with.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ochre_client::cache::{Keeper, Kept, tag};
use ochre_client::{Client, ClientUpdate};
use ochre_ui::MemoryFiles;
use tokio::sync::broadcast::error::RecvError;
use wasm_bindgen::prelude::*;

use crate::transport::{Timers, reload, window};
use ochre_client::supervisor::Clock;

#[wasm_bindgen]
extern "C" {
    /// `dev/web/store.js`, handed over by the loader.
    pub type Store;
    #[wasm_bindgen(method)]
    fn claim(this: &Store, home: &str, session: &str);
    #[wasm_bindgen(method)]
    async fn clear(this: &Store);
    #[wasm_bindgen(method)]
    async fn release(this: &Store, who: &JsValue);
    #[wasm_bindgen(method)]
    async fn save(this: &Store, who: &JsValue, put: &JsValue, scope: &str, keep: &JsValue);
}

/// Key prefixes: the client's records, and the page's own files.
const KEPT: &str = "kept:";
const FILE: &str = "file:";
/// The largest file of its own a page writes to the browser's disk.
const FILE_MAX: usize = 1024 * 1024;
/// A change is written this long after it happened, with what followed it.
const SETTLE: Duration = Duration::from_secs(3);
const FILES_SETTLE: Duration = Duration::from_millis(300);
/// Writing takes at most about this part of the page's time.
const DUTY: u32 = 40;

/// The home and the session this page is for.
pub(crate) struct Who {
    pub(crate) home: String,
    pub(crate) session: String,
}

pub(crate) struct Keep {
    who: Who,
    store: Store,
    build: String,
    client: RefCell<Option<(Client, Keeper)>>,
    files: Arc<MemoryFiles>,
    files_due: Cell<bool>,
    /// The host refused this session: nothing more is written.
    ended: Cell<bool>,
}

fn pairs(records: impl IntoIterator<Item = (String, String)>) -> JsValue {
    records
        .into_iter()
        .map(|(key, text)| js_sys::Array::of2(&key.into(), &text.into()))
        .collect::<js_sys::Array>()
        .into()
}

fn list(keys: impl IntoIterator<Item = String>) -> JsValue {
    keys.into_iter()
        .map(JsValue::from)
        .collect::<js_sys::Array>()
        .into()
}

impl Keep {
    /// `records` are what the loader read for this home and session, as `[key, text]` pairs.
    #[expect(
        clippy::arc_with_non_send_sync,
        reason = "a page has one thread; the platform holds its files in an Arc"
    )]
    pub(crate) fn new(
        who: Who,
        store: Store,
        build: String,
        records: &js_sys::Array,
    ) -> (Rc<Self>, BTreeMap<String, String>) {
        let (mut kept, mut files) = (BTreeMap::new(), Vec::new());
        for pair in records.iter() {
            let pair = js_sys::Array::from(&pair);
            let (Some(key), Some(text)) = (pair.get(0).as_string(), pair.get(1).as_string()) else {
                continue;
            };
            if let Some(key) = key.strip_prefix(KEPT) {
                kept.insert(key.to_owned(), text);
            } else if let Some(path) = key.strip_prefix(FILE) {
                files.push((PathBuf::from(path), text.into_bytes()));
            }
        }
        let this = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let weak = weak.clone();
            let changed = move || {
                if let Some(keep) = weak.upgrade() {
                    keep.files_changed();
                }
            };
            Self {
                who,
                store,
                build,
                client: RefCell::new(None),
                files: Arc::new(MemoryFiles::new(files, changed)),
                files_due: Cell::new(false),
                ended: Cell::new(false),
            }
        });
        (this, kept)
    }

    pub(crate) fn files(&self) -> Arc<MemoryFiles> {
        self.files.clone()
    }

    fn who_js(&self) -> JsValue {
        let who = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&who, &"home".into(), &self.who.home.as_str().into());
        let _ = js_sys::Reflect::set(&who, &"session".into(), &self.who.session.as_str().into());
        who.into()
    }

    /// Fills `client` with what an earlier visit kept and writes down what it holds from now on.
    pub(crate) fn follow(self: &Rc<Self>, client: &Client, records: &BTreeMap<String, String>) {
        let tag = tag(&self.build);
        let kept = Kept::read(&tag, &self.who.home, records);
        let keeper = Keeper::new(tag, kept.as_ref());
        if let Some(kept) = kept {
            client.restore(kept);
        } else if !records.is_empty() {
            // Another build's copy, or a broken one: nobody will read it again.
            let this = self.clone();
            wasm_bindgen_futures::spawn_local(async move {
                let none = js_sys::Array::new().into();
                this.store.save(&this.who_js(), &none, KEPT, &none).await;
            });
        }
        *self.client.borrow_mut() = Some((client.clone(), keeper));
        let this = self.clone();
        let mut updates = client.listen();
        wasm_bindgen_futures::spawn_local(async move {
            let mut rest = SETTLE;
            loop {
                match updates.recv().await {
                    Ok(
                        ClientUpdate::Committed(_)
                        | ClientUpdate::Summaries(_)
                        | ClientUpdate::Resync
                        | ClientUpdate::Slices
                        | ClientUpdate::Reread(_),
                    )
                    | Err(RecvError::Lagged(_)) => {}
                    Ok(_) => continue,
                    Err(RecvError::Closed) => return,
                }
                Timers.sleep(rest).await;
                // What piled up meanwhile is in this write too.
                updates = updates.resubscribe();
                let before = Timers.now();
                this.write_records().await;
                rest = SETTLE.max(Timers.now().saturating_sub(before) * DUTY);
            }
        });
    }

    async fn write_records(&self) {
        if self.ended.get() {
            return;
        }
        let records = match &mut *self.client.borrow_mut() {
            Some((client, keeper)) => keeper.records(client, js_sys::Date::now() as i64),
            None => None,
        };
        let Some(records) = records else {
            return;
        };
        let named = |key: String| format!("{KEPT}{key}");
        let put = pairs(
            records
                .put
                .into_iter()
                .map(|(key, text)| (named(key), text)),
        );
        let keep = list(records.keep.into_iter().map(named));
        self.store.save(&self.who_js(), &put, KEPT, &keep).await;
    }

    fn files_changed(self: &Rc<Self>) {
        if self.files_due.replace(true) {
            return;
        }
        let this = self.clone();
        wasm_bindgen_futures::spawn_local(async move {
            Timers.sleep(FILES_SETTLE).await;
            this.write_files().await;
        });
    }

    async fn write_files(&self) {
        if !self.files_due.replace(false) || self.ended.get() {
            return;
        }
        let files: Vec<(String, String)> = self
            .files
            .all()
            .into_iter()
            .filter(|(_, bytes)| bytes.len() <= FILE_MAX)
            .filter_map(|(path, bytes)| {
                let text = String::from_utf8(bytes).ok()?;
                Some((format!("{FILE}{}", path.to_string_lossy()), text))
            })
            .collect();
        let keep = list(files.iter().map(|(key, _)| key.clone()));
        let put = pairs(files);
        self.store.save(&self.who_js(), &put, FILE, &keep).await;
    }

    /// The page goes to the background, maybe for good: its timers may never fire again.
    pub(crate) fn write_now(self: &Rc<Self>) {
        let this = self.clone();
        wasm_bindgen_futures::spawn_local(async move {
            this.write_files().await;
            this.write_records().await;
        });
    }

    /// The host gave this browser a ticket for `home` and `session`. False when they are not the
    /// ones the page started with: the page starts over as the new ones.
    pub(crate) async fn accepted(&self, home: &str, session: &str) -> bool {
        if home == self.who.home && session == self.who.session {
            self.ended.set(false);
            self.store.claim(home, session);
            return true;
        }
        self.ended.set(true);
        self.store.release(&self.who_js()).await;
        reload();
        false
    }

    /// The host refused this browser: what it kept and what is on screen go.
    pub(crate) async fn refused(&self) {
        self.ended.set(true);
        if let Some((client, _)) = &*self.client.borrow() {
            client.forget();
        }
        self.store.clear().await;
    }

    /// The person signs out. The copy goes first, so it is gone whatever the host answers.
    pub(crate) async fn sign_out(&self) {
        self.refused().await;
        let init = web_sys::RequestInit::new();
        init.set_method("POST");
        init.set_credentials(web_sys::RequestCredentials::SameOrigin);
        init.set_headers(&ochre_ui::page_key_header());
        let request = window().fetch_with_str_and_init("/api/auth/sign-out", &init);
        let _ = wasm_bindgen_futures::JsFuture::from(request).await;
        // Without its key the cookie opens nothing here, even if the host was away just now.
        ochre_ui::forget_page_key();
        reload();
    }
}
