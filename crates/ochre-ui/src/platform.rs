//! What the window needs from the machine it runs on, apart from the engine: the seam ADR-033
//! keeps for the browser build, where a page has no folders of its own. Only the native
//! implementation exists; later steps move the client-private files, sound, voice and views
//! behind it.

use std::path::{Path, PathBuf};

pub trait Platform: Send + Sync {
    /// Where files private to this client live (drafts, layouts, remembered choices).
    fn data_dir(&self) -> &Path;

    /// Whether the host's files are on this machine, so a path it names can be opened directly.
    fn host_is_local(&self) -> bool;
}

/// The client and platform of a window that runs the owner in-process: the client talks to the
/// engine over the in-process link, as a remote window would over a socket.
pub(crate) fn local_window(
    ochre: &ochre_engine::Ochre,
    rt: &tokio::runtime::Handle,
) -> (ochre_client::Client, std::sync::Arc<dyn Platform>) {
    let link = ochre_host::local::link(ochre.clone(), ochre_host::Scopes::owner(), rt);
    let client = ochre_client::Client::over(link, rt);
    // The first frame reads key rules and themes, so they are in before the window exists.
    client.refresh_blocking();
    (
        client,
        std::sync::Arc::new(NativePlatform::new(ochre.config().home.clone())),
    )
}

/// The desktop window: its data folder is the host's own, because the owner runs in-process.
pub struct NativePlatform {
    data_dir: PathBuf,
}

impl NativePlatform {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }
}

impl Platform for NativePlatform {
    fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn host_is_local(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_native_platform_keeps_its_data_folder_and_is_local() {
        let platform = NativePlatform::new(PathBuf::from("data"));
        assert_eq!(platform.data_dir(), Path::new("data"));
        assert!(platform.host_is_local());
    }

    #[test]
    fn a_window_state_has_a_client_that_syncs_and_a_platform() {
        use crate::app::AppState;
        use ochre_engine::{Config, Ochre};
        let rt: &'static tokio::runtime::Runtime =
            Box::leak(Box::new(tokio::runtime::Runtime::new().expect("runtime")));
        let home = tempfile::tempdir().expect("home");
        let ochre = rt
            .block_on(Ochre::open(Config {
                home: home.path().to_path_buf(),
                claude_binary: None,
                opencode_binary: None,
                gh_binary: None,
                glab_binary: None,
                mcp_port: 0,
            }))
            .expect("ochre");
        let state = AppState::new(ochre, rt.handle().clone());
        rt.block_on(state.client.synced());
        assert!(state.client.list_projects().is_empty());
        assert_eq!(state.platform.data_dir(), home.path());
    }
}
