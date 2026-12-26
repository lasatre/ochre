//! What is on the host's disk, for the window's links, folder browser and attachment cards. A
//! window beside its host looks at the disk itself. A page (or any window whose host is
//! elsewhere) asks: painting reads the last answer, a question that has none is sent in a batch,
//! and the answer paints again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ochre_client::Client;
use ochre_core::time::Instant;
use ochre_wire::host_files::{AssetStat, PathKind};
use ochre_wire::workspace::AssetRef;

use crate::app::Incoming;
use crate::platform::Platform;

/// How long an answer stands before the next look at it asks again.
const FRESH: Duration = Duration::from_secs(30);
/// Paints that ask one after the other within this go to the host as one question.
const GATHER: Duration = Duration::from_millis(30);
/// Paths in one question.
const BATCH: usize = 400;
/// Answers kept; past it the cache starts over.
const KEPT: usize = 4000;

/// A folder's sub-folders, or why they cannot be listed.
pub(crate) type Folders = Result<Vec<String>, String>;

struct Known<T> {
    /// `None` while the first answer is on its way.
    value: Option<T>,
    asked: Instant,
}

/// One kind of question and its answers.
struct Answers<T>(HashMap<String, Known<T>>);

impl<T> Default for Answers<T> {
    fn default() -> Self {
        Self(HashMap::new())
    }
}

impl<T: Clone> Answers<T> {
    /// The last answer, and whether to ask (again) now.
    fn look(&mut self, key: &str) -> (Option<T>, bool) {
        if let Some(known) = self.0.get_mut(key) {
            let stale = known.asked.elapsed() > FRESH;
            if stale {
                known.asked = Instant::now();
            }
            return (known.value.clone(), stale);
        }
        if self.0.len() >= KEPT {
            self.0.clear();
        }
        self.0.insert(
            key.to_owned(),
            Known {
                value: None,
                asked: Instant::now(),
            },
        );
        (None, true)
    }

    fn learn(&mut self, key: String, value: T) {
        self.0.insert(
            key,
            Known {
                value: Some(value),
                asked: Instant::now(),
            },
        );
    }

    /// The question went unanswered: the next look asks again.
    fn forget(&mut self, key: &str) {
        if self.0.get(key).is_some_and(|k| k.value.is_none()) {
            self.0.remove(key);
        }
    }
}

#[derive(Default)]
struct Seen {
    paths: Answers<PathKind>,
    /// Paths to ask about with the next question.
    wanted: Vec<String>,
    folders: Answers<Folders>,
    /// `None` when the attachment is gone.
    stats: Answers<Option<AssetStat>>,
    /// The host's home folder, once a listing named it.
    home: Option<PathBuf>,
}

struct Inner {
    platform: Arc<dyn Platform>,
    /// The host to ask; `None` when its disk is this machine's.
    host: Option<Client>,
    seen: Mutex<Seen>,
    tell: Mutex<Option<(Sender<Incoming>, rune::Waker)>>,
}

#[derive(Clone)]
pub(crate) struct HostFs(Arc<Inner>);

/// `text`, a path as the host wrote it. Where `\` is no separator, a Windows host's is read with
/// `/`, which it takes as well; a page cannot tell whose it is and reads every one so.
pub(crate) fn host_path(text: &str) -> PathBuf {
    if cfg!(target_arch = "wasm32") || (!cfg!(windows) && on_a_drive(text)) {
        PathBuf::from(text.replace('\\', "/"))
    } else {
        PathBuf::from(text)
    }
}

/// Whether `path` is absolute on the host that `beside` is a folder of. One that this system would
/// not call absolute is of a host with another system.
pub(crate) fn is_absolute(path: &Path, beside: &Path) -> bool {
    path.is_absolute() || (!beside.is_absolute() && absolute_text(&path.to_string_lossy()))
}

fn on_a_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphabetic)
        && bytes.get(1) == Some(&b':')
        && matches!(bytes.get(2), Some(b'/' | b'\\'))
}

fn absolute_text(text: &str) -> bool {
    on_a_drive(text) || text.starts_with(['/', '\\'])
}

/// `path` for a host elsewhere: joining on Windows puts a `\` in it, which only a Windows host
/// reads as a separator, and that one takes `/` too.
fn sent(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        text.replace('\\', "/")
    } else {
        text.into_owned()
    }
}

impl HostFs {
    pub(crate) fn new(platform: Arc<dyn Platform>, client: &Client) -> Self {
        let host = (!platform.host_is_local()).then(|| client.clone());
        Self::over(platform, host)
    }

    fn over(platform: Arc<dyn Platform>, host: Option<Client>) -> Self {
        Self(Arc::new(Inner {
            platform,
            host,
            seen: Mutex::default(),
            tell: Mutex::new(None),
        }))
    }

    /// This machine's disk, for tests.
    #[cfg(test)]
    pub(crate) fn local(platform: Arc<dyn Platform>) -> Self {
        Self::over(platform, None)
    }

    /// Where an answer that arrives later is announced.
    pub(crate) fn tell(&self, sender: Sender<Incoming>, wake: rune::Waker) {
        *self.0.tell.lock().unwrap_or_else(|e| e.into_inner()) = Some((sender, wake));
    }

    pub(crate) fn is_local(&self) -> bool {
        self.0.host.is_none()
    }

    /// Whether `path` is absolute on the host.
    pub(crate) fn is_absolute(&self, path: &Path) -> bool {
        path.is_absolute() || (!self.is_local() && absolute_text(&path.to_string_lossy()))
    }

    fn seen(&self) -> MutexGuard<'_, Seen> {
        self.0.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn arrived(&self) {
        let tell = self.0.tell.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((sender, wake)) = &*tell
            && sender.send(Incoming::HostFsRead).is_ok()
        {
            wake();
        }
    }

    /// The home folder of the host; unknown to a page until it listed a folder.
    pub(crate) fn home(&self) -> Option<PathBuf> {
        match self.0.host {
            None => self.0.platform.home_dir(),
            Some(_) => self.seen().home.clone(),
        }
    }

    /// What is at `path`. A page's first look says `Missing` until the host has answered.
    pub(crate) fn kind(&self, path: &Path) -> PathKind {
        let Some(client) = &self.0.host else {
            return if self.0.platform.is_file(path) {
                PathKind::File
            } else if self.0.platform.is_dir(path) {
                PathKind::Dir
            } else {
                PathKind::Missing
            };
        };
        if !client.connection().is_connected() {
            let seen = self.seen();
            let known = seen.paths.0.get(&sent(path));
            return known.and_then(|k| k.value).unwrap_or_default();
        }
        let key = sent(path);
        let mut seen = self.seen();
        let (value, ask) = seen.paths.look(&key);
        if ask {
            seen.wanted.push(key);
            if seen.wanted.len() == 1 {
                self.ask_paths(client.clone());
            }
        }
        value.unwrap_or_default()
    }

    pub(crate) fn exists(&self, path: &Path) -> bool {
        match self.0.host {
            None => self.0.platform.exists(path),
            Some(_) => self.kind(path) != PathKind::Missing,
        }
    }

    pub(crate) fn is_file(&self, path: &Path) -> bool {
        self.kind(path) == PathKind::File
    }

    pub(crate) fn is_dir(&self, path: &Path) -> bool {
        match self.0.host {
            None => self.0.platform.is_dir(path),
            Some(_) => self.kind(path) == PathKind::Dir,
        }
    }

    /// Whether `folder` lies in a git checkout.
    pub(crate) fn in_git_folder(&self, folder: &Path) -> bool {
        if folder.as_os_str().is_empty() {
            return false;
        }
        // Every folder is asked about, not only up to the first hit, so one question settles it.
        let mut found = false;
        for dir in folder.ancestors().filter(|d| !d.as_os_str().is_empty()) {
            found |= self.exists(&dir.join(".git"));
            if found && self.is_local() {
                break;
            }
        }
        found
    }

    fn ask_paths(&self, client: Client) {
        let this = self.clone();
        self.0.platform.spawn(Box::pin(async move {
            crate::sleep::sleep(GATHER).await;
            loop {
                let paths: Vec<String> = {
                    let mut seen = this.seen();
                    let rest = seen.wanted.len().min(BATCH);
                    seen.wanted.drain(..rest).collect()
                };
                if paths.is_empty() {
                    return;
                }
                let answer = client.link_probe(paths.clone(), Vec::new()).await;
                {
                    let mut seen = this.seen();
                    match answer {
                        Ok(probed) => {
                            for (path, kind) in paths.into_iter().zip(probed.paths) {
                                seen.paths.learn(path, kind);
                            }
                        }
                        // A session that may not ask is not asked for: the answer stays "missing".
                        Err(ochre_client::ClientError::Wire(_)) => {
                            for path in paths {
                                seen.paths.learn(path, PathKind::Missing);
                            }
                        }
                        Err(_) => paths.iter().for_each(|path| seen.paths.forget(path)),
                    }
                }
                this.arrived();
            }
        }));
    }

    /// The sub-folders of `dir`; `None` while the host is asked.
    pub(crate) fn folders(&self, dir: &Path) -> Option<Folders> {
        let Some(client) = &self.0.host else {
            return Some(crate::folders::list(&*self.0.platform, dir).map_err(|e| e.to_string()));
        };
        let key = sent(dir);
        let (value, ask) = self.seen().folders.look(&key);
        if ask {
            let (this, client) = (self.clone(), client.clone());
            self.0.platform.spawn(Box::pin(async move {
                let answer = client.folder_list(&key).await;
                {
                    let mut seen = this.seen();
                    match answer {
                        Ok(list) => {
                            seen.home = Some(host_path(&list.home));
                            seen.folders.learn(key, Ok(list.folders));
                        }
                        Err(error) => seen.folders.learn(key, Err(error.message())),
                    }
                }
                this.arrived();
            }));
        }
        value
    }

    /// Lists folders anew the next time they are looked at (a browser was opened again).
    pub(crate) fn forget_folders(&self) {
        self.seen().folders.0.clear();
    }

    /// The size of an attachment: `None` while the host is asked, `Some(None)` when it is gone.
    pub(crate) fn attachment_size(&self, file: &str) -> Option<Option<u64>> {
        if self.0.host.is_none() {
            let path = self.0.platform.attachments_dir().join(file);
            return Some(self.0.platform.file_len(&path));
        }
        Some(self.stat(file)?.map(|stat| stat.size))
    }

    /// The width and height of an attached image; `None` while the host is asked or when the
    /// file does not say.
    pub(crate) fn image_size(&self, file: &str) -> Option<(u32, u32)> {
        self.stat(file)??.image
    }

    fn stat(&self, file: &str) -> Option<Option<AssetStat>> {
        let (value, ask) = self.seen().stats.look(file);
        let Some(client) = &self.0.host else {
            if !ask {
                return value;
            }
            let path = self.0.platform.attachments_dir().join(file);
            let stat = self.0.platform.file_len(&path).map(|size| AssetStat {
                size,
                image: ochre_wire::attachments::image_type(file)
                    .and_then(|_| {
                        let limit = ochre_wire::attachments::IMAGE_HEAD_BYTES;
                        self.0.platform.read_head(&path, limit).ok()
                    })
                    .and_then(|head| ochre_wire::attachments::image_size(&head)),
            });
            self.seen().stats.learn(file.to_owned(), stat);
            return Some(stat);
        };
        if ask {
            let (this, client, file) = (self.clone(), client.clone(), file.to_owned());
            self.0.platform.spawn(Box::pin(async move {
                let asset = AssetRef::Attachment { file: file.clone() };
                let answer = client.asset_stat(asset).await;
                {
                    let mut seen = this.seen();
                    match answer {
                        Ok(stat) => seen.stats.learn(file, Some(stat)),
                        Err(ochre_client::ClientError::Wire(_)) => seen.stats.learn(file, None),
                        Err(_) => seen.stats.forget(&file),
                    }
                }
                this.arrived();
            }));
        }
        value
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::platform::{Capabilities, StubPlatform};
    use ochre_client::Link;
    use ochre_wire::host_files::{FolderList, LinkProbed};
    use ochre_wire::{ClientMessage, ServerMessage};

    fn page(rt: &tokio::runtime::Runtime) -> (HostFs, ochre_client::LinkEnd) {
        let (link, end) = Link::pair();
        let client = Client::over(link, rt.handle());
        let handle = rt.handle().clone();
        let platform = StubPlatform::new(PathBuf::from("/page"), move |task| {
            handle.spawn(task);
        })
        .with_capabilities(Capabilities::BROWSER);
        (HostFs::new(Arc::new(platform), &client), end)
    }

    /// The next request that is not one of the client's own at connect.
    async fn request(end: &mut ochre_client::LinkEnd) -> (u64, String, serde_json::Value) {
        loop {
            if let Some(ClientMessage::Request {
                id, method, params, ..
            }) = end.incoming.recv().await
                && method != "bootstrap"
            {
                return (id, method, params);
            }
        }
    }

    #[test]
    fn a_page_asks_the_host_once_for_every_path_a_paint_looks_at() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (fs, mut end) = page(&rt);
        let (answered, waiting) = std::sync::mpsc::channel();
        fs.tell(answered, Arc::new(|| {}));
        let (file, gone) = (Path::new("/repo/a.rs"), Path::new("/repo/b.rs"));
        assert!(!fs.exists(file) && !fs.exists(gone) && !fs.exists(file));
        rt.block_on(async {
            let (id, method, params) = request(&mut end).await;
            assert_eq!(method, "link_probe");
            assert_eq!(
                params["paths"],
                serde_json::json!(["/repo/a.rs", "/repo/b.rs"])
            );
            let answer = LinkProbed {
                paths: vec![PathKind::File, PathKind::Missing],
                commits: vec![],
            };
            end.outgoing
                .send(ServerMessage::ok(id, serde_json::to_value(answer).unwrap()))
                .await
                .unwrap();
        });
        assert!(matches!(
            waiting.recv_timeout(Duration::from_secs(5)).unwrap(),
            Incoming::HostFsRead
        ));
        assert!(fs.is_file(file) && !fs.exists(gone));
        // Answered questions are not asked again for a while.
        assert!(fs.seen().wanted.is_empty());
    }

    #[test]
    fn a_folder_listing_names_the_hosts_home() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (fs, mut end) = page(&rt);
        let (answered, waiting) = std::sync::mpsc::channel();
        fs.tell(answered, Arc::new(|| {}));
        assert_eq!(fs.folders(Path::new("~/")), None);
        assert_eq!(fs.home(), None);
        rt.block_on(async {
            let (id, method, params) = request(&mut end).await;
            assert_eq!(
                (method.as_str(), &params["path"]),
                ("folder_list", &"~/".into())
            );
            let answer = FolderList {
                path: "/home/ada".into(),
                parent: Some("/home".into()),
                home: "/home/ada".into(),
                folders: vec!["code".into()],
            };
            end.outgoing
                .send(ServerMessage::ok(id, serde_json::to_value(answer).unwrap()))
                .await
                .unwrap();
        });
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(fs.folders(Path::new("~/")), Some(Ok(vec!["code".into()])));
        assert_eq!(fs.home(), Some(PathBuf::from("/home/ada")));
    }

    #[test]
    fn drives_and_roots_are_absolute_on_any_host() {
        assert!(absolute_text("C:/repo") && absolute_text(r"d:\x") && absolute_text("/srv"));
        assert!(!absolute_text("C:repo") && !absolute_text("src/a.rs") && !absolute_text(""));
    }
}
