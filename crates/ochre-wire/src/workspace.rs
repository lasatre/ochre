//! Workspace search shapes: the file index search and the content search.

use crate::Entry;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Search {
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

/// T3's `projects.searchContents` options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentMatch {
    pub path: String,
    /// 1-based.
    pub line_number: usize,
    /// At most 512 characters.
    pub line_content: String,
    /// Byte ranges of the matches in `line_content`.
    pub match_ranges: Vec<(usize, usize)>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ContentSearch {
    pub matches: Vec<ContentMatch>,
    pub truncated: bool,
    /// The pattern is not a valid regular expression.
    pub regex_error: bool,
}

/// Which workspace a request means: a thread's (its worktree, else its project), one of a
/// thread's repositories, or a project's root. The host resolves it, so a client never names a
/// path of the host's disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Root {
    #[serde(default, alias = "thread_id")]
    pub thread: Option<ochre_core::ThreadId>,
    #[serde(default)]
    pub project: Option<ochre_core::ProjectId>,
    /// With `thread`: one of the thread's repositories, by the folder `thread_repositories`
    /// lists. The host refuses a folder the thread does not reach.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
}

impl Root {
    pub fn thread(
        thread: Option<ochre_core::ThreadId>,
        project: Option<ochre_core::ProjectId>,
    ) -> Self {
        Self {
            thread,
            project,
            repo: None,
        }
    }

    pub fn project(project: ochre_core::ProjectId) -> Self {
        Self::thread(None, Some(project))
    }
}

/// A file the host holds that a client shows: an image, an icon, a thumbnail. `asset_get` reads
/// it, so the client never names a path of the host's disk.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum AssetRef {
    /// A message attachment, by its file name in the attachments folder.
    Attachment { file: String },
    /// The image that stands for a project (the chosen one, else one found in its files).
    /// `chosen` is the project's current choice and only keeps a changed choice from reusing a
    /// cached image: the host reads its own record.
    Favicon {
        project: ochre_core::ProjectId,
        #[serde(default)]
        chosen: Option<String>,
    },
    /// A file of a workspace.
    Workspace { root: Root, path: String },
    /// The icon a page named (an http(s) or `data:` address), fetched once by the host.
    BrowserIcon { href: String },
    /// A picture, video or audio file outside the workspace, by its absolute path: anything on
    /// the host's own disks for the owner, only what lies in a known folder for a paired session.
    Media { path: String },
    /// The icon of a program "Open in" lists, read from the program by the host. `revision` is
    /// [`crate::editors::EditorInfo::icon`] and only keeps a changed program from reusing a
    /// cached image.
    ProgramIcon { id: String, revision: String },
    /// A picture on the web that a reply of `thread` shows, fetched by the host.
    Remote {
        thread: Option<ochre_core::ThreadId>,
        url: String,
    },
}

/// `asset_get`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    /// The file's name, whose extension tells how to decode it.
    pub name: String,
    /// Base64 of the file's bytes.
    pub data: String,
}

/// The most `asset_get` reads: a bigger file is refused rather than sent whole.
pub const ASSET_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// `attachment_put`: stores a file as a message attachment on the host, named after `name`'s
/// extension. A Snap Shot sends the captured-window data too, which lands beside the image.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentPut {
    pub name: String,
    /// Base64 of the file's bytes (at most [`ASSET_MAX_BYTES`]).
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snap_shot: Option<crate::snapshot::Source>,
}

/// `attachment_put`'s answer: the stored file's name, for an [`AssetRef::Attachment`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentSaved {
    pub file: String,
}

/// `workspace_search`: files and folders matching `query`, best first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchParams {
    pub root: Root,
    pub query: String,
    #[serde(default)]
    pub kind: Option<crate::EntryKind>,
    pub limit: usize,
}

/// `workspace_tree`: the whole file index, built again first, and what git ignores.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tree {
    pub files: Vec<Entry>,
    pub ignored: Vec<Entry>,
}

/// `workspace_read`, with a path relative to the root, or an absolute one for a file outside it
/// (held to the rule of [`AssetRef::Media`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathParams {
    pub root: Root,
    pub path: String,
}

/// `workspace_write` and `workspace_create`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteParams {
    pub root: Root,
    pub path: String,
    pub contents: String,
    /// The [`revision`] of each text this write may replace. A file with any other text than
    /// these and `contents`, or a deleted one, stays as it is and the write fails with
    /// [`CHANGED`]. Left out, it replaces what is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Vec<String>>,
}

/// `workspace_create`'s answer: the path the file got (a free name when `path` was taken).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Created {
    pub path: String,
}

/// `workspace_content_search`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentParams {
    pub root: Root,
    pub query: String,
    pub options: ContentOptions,
}

/// `workspace_root`'s answer: the folder, for display and for what runs on the host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootPath {
    pub path: Option<String>,
}

/// The error code `workspace_read` answers with for a file that does not exist; the message is
/// its path.
pub const MISSING: &str = "missing";

/// The error code `workspace_write` answers with when the file's text is none of
/// [`WriteParams::replaces`]; the message is its path.
pub const CHANGED: &str = "changed-on-disk";

/// Names a file's text (T3's `fileContentRevision`).
#[must_use]
pub fn revision(contents: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(contents.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}:{hex}", contents.len())
}

/// Image types a project icon may be (T3's `PROJECT_FAVICON_EXTENSIONS`).
pub const ICON_EXTENSIONS: [&str; 14] = [
    "avif", "bmp", "gif", "heic", "heif", "icns", "ico", "jpeg", "jpg", "png", "svg", "tif",
    "tiff", "webp",
];
