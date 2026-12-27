//! The folders a paired session may name by path. A client from another machine speaks about the
//! projects and threads Ochre already works in; a path of its own choosing could be a folder
//! someone prepared (git obeys the configuration it finds in one) or a network share (opening one
//! signs this user in to that server). So a path is compared, as text, with the folders Ochre
//! knows before anything touches it. The owner's own window is not held to this.

use crate::methods::Ctx;
use ochre_wire::WireError;
use std::path::{Component, Path, Prefix};

/// A path as it is compared: `/` between segments and, on Windows, one letter case. None when a
/// segment could lead somewhere else (`..`, or only dots and spaces, which Windows drops).
fn plain(path: &str) -> Option<String> {
    let mut path = if cfg!(windows) {
        path.replace('\\', "/").to_lowercase()
    } else {
        path.to_owned()
    };
    path.truncate(path.trim_end_matches('/').len());
    let vague = |s: &str| !s.is_empty() && s.trim_end_matches(['.', ' ']).is_empty();
    (!path.is_empty() && !path.contains('\0') && !path.split('/').any(vague)).then_some(path)
}

/// What a request may name.
pub(crate) struct Known {
    /// `None` for the owner, who may name anything.
    folders: Option<Vec<String>>,
}

impl Known {
    pub(crate) fn to(ctx: &Ctx) -> Self {
        let folders = ctx.session_id.is_some().then(|| {
            let known = ctx.ochre.known_folders();
            known.iter().filter_map(|f| plain(f)).collect()
        });
        Self { folders }
    }

    /// One of the folders itself: where git may run.
    pub(crate) fn is_folder(&self, path: &str) -> bool {
        let Some(folders) = &self.folders else {
            return true;
        };
        plain(path).is_some_and(|path| folders.contains(&path))
    }

    /// Refuses a folder a request names that is none of these.
    pub(crate) fn check(&self, folder: Option<&str>) -> Result<(), WireError> {
        if folder.is_none_or(|folder| self.holds(folder)) {
            return Ok(());
        }
        Err(WireError::new(
            "forbidden",
            "Only the folders of this Ochre's projects and threads can be read.",
        ))
    }

    /// Something in one of the folders, or the `.git` of a folder above one (how a window finds
    /// out that a project lies inside a repository).
    pub(crate) fn holds(&self, path: &str) -> bool {
        let Some(folders) = &self.folders else {
            return true;
        };
        let Some(path) = plain(path) else {
            return false;
        };
        let below = |path: &str, folder: &str| {
            path.strip_prefix(folder)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        folders.iter().any(|folder| {
            below(&path, folder)
                || path
                    .strip_suffix("/.git")
                    .is_some_and(|up| below(folder, up))
        })
    }
}

/// Refuses a path that is not on one of this machine's own drives (`C:\...`): a share
/// (`\\server\...`, `//server/...`) or a device path, which can name one too.
pub(crate) fn on_this_disk(path: &Path) -> Result<(), WireError> {
    let mut parts = path.components();
    let local = match parts.next() {
        Some(Component::Prefix(p)) => {
            matches!(p.kind(), Prefix::Disk(_)) && parts.next() == Some(Component::RootDir)
        }
        first => !cfg!(windows) && first == Some(Component::RootDir),
    };
    if local {
        Ok(())
    } else {
        Err(WireError::new(
            "forbidden",
            "Network folders cannot be opened from another device.",
        ))
    }
}

/// What every read of a path a request named passes in tests: one that got past its guard fails
/// there instead of signing in to a server. Elsewhere than on Windows such a path is a local one.
#[cfg(test)]
#[track_caller]
pub(crate) fn never_a_share(path: &str) {
    assert!(
        !cfg!(windows) || !ochre_wire::media::is_network_path(path),
        "a test looks at a share: {path}"
    );
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn known(folders: &[&str]) -> Known {
        Known {
            folders: Some(folders.iter().map(|f| plain(f).unwrap()).collect()),
        }
    }

    #[test]
    fn a_path_is_known_by_its_segments_and_never_by_a_way_around_them() {
        let k = known(&["/code/app/"]);
        assert!(k.is_folder("/code/app"));
        assert!(
            !k.is_folder("/code/app/vendor/x"),
            "git runs in the folder itself"
        );
        assert!(k.holds("/code/app/src/main.rs") && k.holds("/code/app/.git"));
        assert!(k.holds("/code/.git"), "is the project inside a repository");
        for path in [
            "/code",
            "/code/application",
            "/code/app/../secret",
            "/code/app/.. /secret",
            "/code/other/.git",
            "//server/share/code/app",
            "",
            "/",
        ] {
            assert!(!k.holds(path), "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_share_is_told_by_its_spelling() {
        let k = known(&["C:\\Code\\App", "\\\\wsl.localhost\\Ubuntu\\home\\me\\app"]);
        assert!(k.holds("c:/code/app\\src"));
        assert!(
            k.holds("\\\\wsl.localhost\\Ubuntu\\home\\me\\app\\x"),
            "a project of the owner's"
        );
        assert!(!k.holds("\\\\wsl.localhost\\Ubuntu\\etc"));
        assert!(on_this_disk(Path::new("C:\\Users")).is_ok());
        for path in [
            "\\\\server\\share",
            "//server/share",
            "/\\server\\share",
            "\\\\?\\UNC\\server\\share",
            "\\\\.\\UNC\\server\\share",
            "\\??\\UNC\\server\\share",
            "C:relative",
            "\\rooted",
        ] {
            assert!(on_this_disk(Path::new(path)).is_err(), "{path}");
        }
    }
}
