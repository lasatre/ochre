//! Questions about the host's disk, for a window that is not on the host's machine (ADR-031).

use crate::client::{Client, ClientError};
use ochre_wire::host_files::{
    AssetStat, CommitProbe, FolderList, FolderListParams, LinkProbeParams, LinkProbed, Skills,
    SkillsParams,
};
use ochre_wire::method;
use ochre_wire::workspace::AssetRef;

impl Client {
    /// The folders under `path` on the host (`~` is its home folder).
    pub async fn folder_list(&self, path: &str) -> Result<FolderList, ClientError> {
        self.call::<method::FolderListMethod>(FolderListParams {
            path: path.to_owned(),
        })
        .await
    }

    /// An attachment's or workspace file's size on the host, without its bytes.
    pub async fn asset_stat(&self, asset: AssetRef) -> Result<AssetStat, ClientError> {
        self.call::<method::AssetStatMethod>(asset).await
    }

    /// Opens an attachment or workspace file with the host's default editor.
    pub async fn open_asset_on_host(&self, asset: AssetRef) -> Result<(), ClientError> {
        self.call::<method::OpenAssetOnHost>(asset)
            .await
            .map(|_| ())
    }

    /// Which host paths exist, and which commits the repositories have.
    pub async fn link_probe(
        &self,
        paths: Vec<String>,
        commits: Vec<CommitProbe>,
    ) -> Result<LinkProbed, ClientError> {
        self.call::<method::LinkProbeMethod>(LinkProbeParams { paths, commits })
            .await
    }

    /// The descriptions of the host's skills, the project's included.
    pub async fn skill_descriptions(
        &self,
        project_root: Option<&str>,
    ) -> Result<Skills, ClientError> {
        self.call::<method::SkillDescriptionsMethod>(SkillsParams {
            project_root: project_root.map(str::to_owned),
        })
        .await
    }
}
