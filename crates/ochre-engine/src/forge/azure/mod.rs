//! Azure DevOps (not built yet in this commit).
use std::path::{Path, PathBuf};

use super::ForgeKind;
use super::generic::{Cr, Host, ListQuery};

#[derive(Clone, Debug)]
pub struct AzureHost {
    pub az: Option<PathBuf>,
    pub cwd: PathBuf,
}

impl AzureHost {
    pub fn new(az: Option<PathBuf>, cwd: PathBuf) -> Self {
        Self { az, cwd }
    }
}

impl Host for AzureHost {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Azure
    }
    fn cwd(&self) -> &Path {
        &self.cwd
    }
    fn check_auth(&self, _: &str) -> Result<(), String> {
        Err(self.unsupported("check_auth"))
    }
    fn viewer(&self, _: &str) -> Result<String, String> {
        Err(self.unsupported("viewer"))
    }
    fn default_branch(&self, _: &str, _: &str) -> Result<Option<String>, String> {
        Err(self.unsupported("default_branch"))
    }
    fn list(&self, _: &str, _: &str, _: &ListQuery<'_>) -> Result<(Vec<Cr>, bool), String> {
        Err(self.unsupported("list"))
    }
    fn get(&self, _: &str, _: &str, _: u64) -> Result<Cr, String> {
        Err(self.unsupported("get"))
    }
    fn diff(&self, _: &str, _: &str, _: u64) -> Result<String, String> {
        Err(self.unsupported("diff"))
    }
}
