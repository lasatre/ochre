//! The administrator's managed policy (T3's `apps/server/src/policy`): a machine-wide file or
//! registry value, read once at startup. A policy this build cannot fully enforce stops Ochre
//! instead of leaving it looking managed.
//!
//! What Ochre enforces: `limits.maxRuntimeMode` (permission modes), `limits.providers`
//! (allowed drivers, pinned launch settings), `limits.webhookTasks` (scheduled-task webhooks)
//! and locked or default `settings`. The limits for T3 Connect, remote clients, the preview
//! tunnel, browser cookie import, worktree layout commands, telemetry and updates parse and
//! validate, so a T3 policy loads, but have nothing to restrict in Ochre today.

#[cfg(windows)]
mod registry;
mod source;
mod templates;

use std::path::{Path, PathBuf};

pub use ochre_wire::policy::*;
pub use source::{
    EXIT_CODE_MANAGED_POLICY, Found, PolicyEnvironment, REGISTRY_KEY, RegistryData, RegistryKey,
    RegistryValue, SystemEnvironment, policy_file_path, read_policy, read_policy_file,
};
pub use templates::{windows_adml, windows_admx};

/// Reads the machine's policy: the registry key or the policy file. `OCHRE_DEV_MANAGED_POLICY_PATH`
/// names a file to read instead in debug builds only, so a policy can be tried without
/// admin rights; release builds never read it, since any override a user can set is a way
/// around the policy.
pub fn load_system() -> Result<ManagedPolicy, PolicyError> {
    load_with(&SystemEnvironment, &dev_policy_path())
}

pub fn load_with(
    env: &dyn PolicyEnvironment,
    dev_path: &Option<PathBuf>,
) -> Result<ManagedPolicy, PolicyError> {
    let drivers: Vec<&str> = KNOWN_DRIVERS.iter().map(|(id, _)| *id).collect();
    if let Some(path) = dev_path {
        return load_file_with(env, path);
    }
    let found = read_policy(env, &policy_file_path(), &drivers)?;
    match found {
        Some(found) => ManagedPolicy::from_document(&found.source, Some(found.document)),
        None => ManagedPolicy::from_document(&policy_file_path().display().to_string(), None),
    }
}

/// Reads and validates the policy at `path`; a missing file means no policy.
pub fn load_file(path: &Path) -> Result<ManagedPolicy, PolicyError> {
    load_file_with(&SystemEnvironment, path)
}

pub fn load_file_with(
    env: &dyn PolicyEnvironment,
    path: &Path,
) -> Result<ManagedPolicy, PolicyError> {
    let document = read_policy_file(env, path)?;
    ManagedPolicy::from_document(&path.display().to_string(), document)
}

#[cfg(debug_assertions)]
fn dev_policy_path() -> Option<PathBuf> {
    std::env::var_os("OCHRE_DEV_MANAGED_POLICY_PATH").map(PathBuf::from)
}

#[cfg(not(debug_assertions))]
fn dev_policy_path() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests;
