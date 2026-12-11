//! GitCafe, Cursor Origin and TanStack Source (not built yet in this commit).
use std::path::Path;
use std::sync::Arc;

use super::detect::ForgeEnv;
use super::{Forge, ForgeKind};

pub fn rest_forge(env: &ForgeEnv, kind: ForgeKind, cwd: &Path) -> Arc<dyn Forge> {
    // Hosts without a built forge read as GitHub's, which refuses their remotes by name.
    env.forge_of(
        if kind == ForgeKind::GitHub {
            kind
        } else {
            ForgeKind::GitHub
        },
        cwd,
    )
}
