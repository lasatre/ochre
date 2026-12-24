//! Ochre's domain: ids, entities, commands, events, effects, the read model and the pure
//! decider. No I/O lives here (ADR-014).

mod decide;
mod event;
pub mod goal;
pub mod handoff;
pub mod marker;
pub mod merge;
mod model;
pub mod queue;
mod scheduled_session;
pub mod side_chat;
mod state;
pub mod task_news;
mod thread_group;
pub mod time;
pub mod workspace;

pub use decide::MODE_DURING_TURN;
pub use decide::{CONTINUE_PROMPT, decide, recovery, same_path};
pub use event::{Command, CommandError, Decision, Effect, Event, HandoffDeliveryRecord};
pub use goal::*;
pub use model::*;
pub use state::State;
pub use thread_group::{GROUP_NAME_MAX, ThreadGroup, group_name};

#[cfg(test)]
mod group_workspace_tests;
#[cfg(test)]
mod handoff_tests;
#[cfg(test)]
mod scheduled_session_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod turn_tests;
