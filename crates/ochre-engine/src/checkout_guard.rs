//! T3's `sharedCheckoutGuard.ts`: switching the branch of a checkout moves every thread that
//! works in it, in the middle of a turn too, so it waits until they are done.

use std::path::{Path, PathBuf};

use super::Ochre;
use crate::workspace_folders::real_path;

impl Ochre {
    /// Refuses, in T3's words, while a thread works in the checkout `cwd` is part of: in the same
    /// folder under any name, a folder inside it, or one of the repositories a thread reaches.
    /// Archiving does not stop a turn, so archived threads count. Runs git; call it off the
    /// async threads.
    pub(crate) fn assert_checkout_idle(&self, cwd: &Path) -> Result<(), String> {
        let working: Vec<_> = self.read(|s| {
            s.threads
                .values()
                .filter(|t| s.open_turn(&t.id).is_some())
                .filter_map(|t| Some((t.id.clone(), t.title.clone(), s.thread_cwd(&t.id)?)))
                .collect()
        });
        if working.is_empty() {
            return Ok(());
        }
        let checkout = |folder: &Path| -> PathBuf {
            let top = ochre_git::work_tree_root(folder).ok().flatten();
            real_path(top.as_deref().unwrap_or(folder))
        };
        let wanted = checkout(cwd);
        let busy: Vec<String> = working
            .into_iter()
            .filter(|(id, _, folder)| {
                let shares =
                    |folder: &str| ochre_git::same_folder(&checkout(Path::new(folder)), &wanted);
                shares(folder) || self.thread_repositories(id).iter().any(|r| shares(&r.path))
            })
            .map(|(_, title, _)| format!("'{title}'"))
            .collect();
        let names = match busy.as_slice() {
            [] => return Ok(()),
            [one] => {
                return Err(format!(
                    "{one} is still working in this checkout. Wait for it to finish, or use a worktree for a separate branch."
                ));
            }
            [a, b] => format!("{a} and {b}"),
            [a, b, more @ ..] => format!("{a}, {b} and {} more", more.len()),
        };
        Err(format!(
            "{names} are still working in this checkout. Wait for them to finish, or use a worktree for a separate branch."
        ))
    }
}
