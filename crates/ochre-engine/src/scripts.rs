//! T3's project action lifecycle around a thread (`ProjectSetupScriptRunner`,
//! `ThreadSettlementService`): a setup action the agent waits for, the action that runs when a
//! thread settles, and the terminals that stop when it does.

use std::collections::HashMap;
use std::time::Duration;

use ochre_core::{ProjectScript, ThreadId};

use super::{CommandError, Ochre, OchreError, Update, cleanup};

/// How long a settle action may hold the queue before the next one runs anyway.
const SETTLE_SLOT: Duration = Duration::from_secs(300);

impl Ochre {
    /// The environment T3 gives a project action.
    fn script_env(&self, thread_id: &ThreadId) -> HashMap<String, String> {
        self.read(|s| {
            let t = s.threads.get(thread_id);
            let mut env = HashMap::new();
            if let Some(p) = t.and_then(|t| s.projects.get(&t.project_id)) {
                env.insert("T3CODE_PROJECT_ROOT".to_owned(), p.root.clone());
            }
            if let Some(w) = t.and_then(|t| t.worktree.as_ref()) {
                env.insert("T3CODE_WORKTREE_PATH".to_owned(), w.path.clone());
            }
            env
        })
    }

    /// Runs `script` once in a new terminal of the thread and waits for it to exit; its status.
    async fn run_to_exit(
        &self,
        thread_id: &ThreadId,
        script: &ProjectScript,
        terminal_id: &str,
    ) -> Result<i32, OchreError> {
        let root = self
            .read(|s| s.thread_cwd(thread_id))
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")))?;
        let updates = self.inner.updates.clone();
        let (id, term) = (thread_id.clone(), terminal_id.to_owned());
        let terminal = self
            .inner
            .terminals
            .open(
                thread_id,
                terminal_id,
                crate::terminals::NewShell {
                    cwd: root.into(),
                    cols: 120,
                    rows: 30,
                    env: self.script_env(thread_id),
                    command: Some(script.command.clone()),
                },
                Box::new(move || {
                    let _ = updates.send(Update::Terminal {
                        thread_id: id.clone(),
                        terminal_id: term.clone(),
                    });
                }),
            )
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        loop {
            if let Some(code) = terminal.exit_status() {
                return Ok(code);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// T3's setup action on a new worktree: in terminal `setup-<id>` while the agent starts, or,
    /// with "Wait for it to finish before the agent starts", before it; then a failure stops
    /// the thread from starting.
    pub(crate) async fn run_setup(
        &self,
        thread_id: &ThreadId,
        setup: Option<&crate::ochre::worktree_setup::SetupHandle>,
    ) -> Result<(), OchreError> {
        use crate::ochre::worktree_setup::{SetupStageId as Stage, SetupStatus as Status};
        let Some(script) = self.read(|s| {
            let t = s.threads.get(thread_id)?;
            s.projects
                .get(&t.project_id)?
                .scripts
                .iter()
                .find(|x| x.run_on_worktree_create)
                .cloned()
        }) else {
            return Ok(());
        };
        if let Some(setup) = setup {
            setup.set_script(&script.name, &script.command);
            setup.stage(Stage::Script, Status::Running, None);
        }
        let terminal_id = format!("setup-{}", script.id);
        if !script.wait_for_setup {
            match self.run_project_script(thread_id, &script.id, &terminal_id) {
                Ok(_) => {
                    if let Some(setup) = setup {
                        setup.stage(Stage::Script, Status::Done, Some("started".into()));
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "setup script did not start");
                    if let Some(setup) = setup {
                        setup.stage(Stage::Script, Status::Failed, Some(error.to_string()));
                    }
                }
            }
            return Ok(());
        }
        let code = self.run_to_exit(thread_id, &script, &terminal_id).await?;
        if let Some(setup) = setup {
            setup.stage(
                Stage::Script,
                if code == 0 {
                    Status::Done
                } else {
                    Status::Failed
                },
                Some(format!("exited with {code}")),
            );
        }
        if code != 0 {
            return Err(CommandError::Invalid(format!(
                "Setup action \u{201c}{}\u{201d} exited with code {code}, so the agent did not start.",
                script.name
            ))
            .into());
        }
        Ok(())
    }

    /// Remembers a terminal of an action that stops when its thread settles.
    pub(crate) fn note_stop_on_settle(&self, thread_id: &ThreadId, terminal_id: &str) {
        self.inner
            .stop_on_settle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(thread_id.clone())
            .or_default()
            .insert(terminal_id.to_owned());
    }

    /// What T3 does when a thread settles: close the terminals of "Stop this action when the
    /// thread settles" actions, then run the project's settle action in the thread's worktree,
    /// one settle action at a time across Ochre. Its terminal closes when it succeeds.
    pub(crate) fn on_settled(&self, thread_id: &ThreadId) {
        let stops = self
            .inner
            .stop_on_settle
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(thread_id)
            .unwrap_or_default();
        for terminal in stops {
            self.inner.terminals.close(thread_id, &terminal);
        }
        self.run_settle_action(thread_id);
    }

    fn held_settle_actions(&self) -> std::sync::MutexGuard<'_, HashMap<ThreadId, String>> {
        self.inner
            .held_settle_actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Runs the project's settle action in the thread's worktree, once for all who settled
    /// there. It may tear down what another open thread in the worktree still needs, so it waits
    /// for the last one to leave (T3 #55841). A subagent or side chat leaves it to its parent.
    fn run_settle_action(&self, thread_id: &ThreadId) {
        let Some((script, path)) = self.read(|s| {
            let t = s.threads.get(thread_id)?;
            let path = t.worktree.as_ref()?.path.clone();
            let script = s
                .projects
                .get(&t.project_id)?
                .scripts
                .iter()
                .find(|x| x.run_on_settle)?;
            Some((script.clone(), path))
        }) else {
            return;
        };
        if !std::path::Path::new(&path).is_dir() {
            tracing::warn!(%path, "settle action skipped: the worktree is gone");
            return;
        }
        let key = cleanup::worktree_key(&path);
        let (has_parent, in_use) = self.read(|s| {
            let sharing: Vec<_> = s
                .threads
                .values()
                .filter(|t| {
                    t.worktree
                        .as_ref()
                        .is_some_and(|w| cleanup::worktree_key(&w.path) == key)
                })
                .collect();
            let parent_here = |t: &ochre_core::Thread| {
                cleanup::parent_of(t).is_some_and(|p| sharing.iter().any(|x| x.id == p))
            };
            (
                sharing.iter().any(|t| &t.id == thread_id && parent_here(t)),
                sharing.iter().any(|t| {
                    &t.id != thread_id
                        && !t.archived
                        && t.shelf.settled_at.is_none()
                        && !parent_here(t)
                }),
            )
        });
        if has_parent {
            return;
        }
        if in_use {
            self.held_settle_actions().insert(thread_id.clone(), path);
            return;
        }
        self.held_settle_actions()
            .retain(|_, held| cleanup::worktree_key(held) != key);
        let (ochre, thread_id) = (self.clone(), thread_id.clone());
        self.inner.runtime.spawn(async move {
            let _slot = tokio::time::timeout(SETTLE_SLOT, ochre.inner.settle_slot.lock()).await;
            let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
            let terminal_id = format!("settle-{}-{suffix}", script.id);
            match ochre.run_to_exit(&thread_id, &script, &terminal_id).await {
                Ok(0) => ochre.inner.terminals.close(&thread_id, &terminal_id),
                Ok(code) => tracing::warn!(code, "settle action failed"),
                Err(error) => tracing::warn!(%error, "settle action did not start"),
            }
        });
    }

    /// A thread settled, moved or went: it may be the last one a held settle action waited for.
    pub(crate) fn retry_held_settle_actions(&self) {
        let held = self.held_settle_actions().clone();
        for (thread_id, path) in held {
            // One that was unsettled or moved since has nothing to wait for.
            let current = self.read(|s| {
                s.threads.get(&thread_id).is_some_and(|t| {
                    t.shelf.settled_at.is_some()
                        && t.worktree.as_ref().is_some_and(|w| w.path == path)
                })
            });
            if !current {
                self.held_settle_actions().remove(&thread_id);
            } else if self.held_settle_actions().contains_key(&thread_id) {
                self.run_settle_action(&thread_id);
            }
        }
    }
}
