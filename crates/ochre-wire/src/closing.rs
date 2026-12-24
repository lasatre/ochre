//! What closing Ochre's own window would stop: the engine lists it, the window asks about it.

use serde::{Deserialize, Serialize};

/// What keeps going on a [`Work`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkKind {
    /// A turn runs, or waits for an answer.
    Turn,
    /// Only a queued message is left to start.
    Queued,
    /// The agent left a command or a subagent running after its turn.
    Background,
    Workflow,
    Terminal,
}

/// One thing that would stop. `name` is a thread's or a run's title, empty when it has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    pub kind: WorkKind,
    pub name: String,
}

/// Whether closing the window asks first. `stops` is what ends with this window: `None` when it
/// is only attached to a host that lives on.
pub fn asks_first(enabled: bool, stops: Option<&[Work]>) -> bool {
    enabled && stops.is_some_and(|work| !work.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_asks_only_when_the_window_owns_running_work_and_the_setting_is_on() {
        let work = [Work {
            kind: WorkKind::Turn,
            name: "Fix it".into(),
        }];
        assert!(asks_first(true, Some(&work)));
        assert!(!asks_first(false, Some(&work)), "the setting is off");
        assert!(!asks_first(true, Some(&[])), "nothing runs");
        assert!(!asks_first(true, None), "the host lives on");
    }
}
