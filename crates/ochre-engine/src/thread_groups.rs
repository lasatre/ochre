//! T3's thread groups on the facade. The rules are `ochre_core`'s; the "Thread groups" switch
//! (Settings, Labs) is checked where every command passes ([`Ochre::check_groups`]).

use super::{Ochre, OchreError};
use ochre_core::{Command, CommandError, ThreadGroup, ThreadId};

impl Ochre {
    pub fn thread_groups_enabled(&self) -> bool {
        self.settings().thread_groups_enabled
    }

    /// While the switch is off no thread joins, leaves or renames a group. A new thread starts
    /// without one instead of failing (as T3).
    pub(super) fn check_groups(&self, command: &mut Command) -> Result<(), CommandError> {
        match command {
            Command::CreateThread { group: Some(_), .. }
            | Command::ForkThread { grouped: true, .. }
            | Command::SetThreadGroup { .. }
            | Command::EditThreadGroup { .. }
            | Command::JoinSpawnedThread { .. }
                if !self.thread_groups_enabled() => {}
            _ => return Ok(()),
        }
        match command {
            Command::CreateThread { group, .. } => *group = None,
            Command::ForkThread { grouped, .. } => *grouped = false,
            _ => {
                return Err(CommandError::Conflict(
                    "Thread groups is off on this machine. Turn it on in its Settings → Labs."
                        .into(),
                ));
            }
        }
        Ok(())
    }

    /// Puts the thread in `group`, or takes it out (`None`). `expected` is the group the caller
    /// saw it in; when it is in another by now, nothing changes.
    pub async fn set_thread_group(
        &self,
        thread_id: &ThreadId,
        group: Option<ThreadGroup>,
        expected: Option<Option<ThreadGroup>>,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::SetThreadGroup {
            thread_id: thread_id.clone(),
            group,
            expected,
        })
        .await
    }

    /// Renames a group, changes its icon, or ungroups its threads (`None`), for every member.
    pub async fn edit_thread_group(
        &self,
        group_id: &str,
        group: Option<ThreadGroup>,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::EditThreadGroup {
            group_id: group_id.to_owned(),
            group,
        })
        .await
    }

    /// `parent`'s agent started `child`: it joins its parent's group. Never fails the launch.
    pub async fn join_spawned_thread(&self, parent: &ThreadId, child: &ThreadId) {
        if !self.thread_groups_enabled() {
            return;
        }
        let joined = self
            .dispatch(Command::JoinSpawnedThread {
                parent: parent.clone(),
                child: child.clone(),
            })
            .await;
        if let Err(error) = joined {
            tracing::warn!(%error, %parent, %child, "a started thread joined no group");
        }
    }
}
