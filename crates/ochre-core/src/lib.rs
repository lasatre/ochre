//! Ochre's domain: ids, entities, commands, events, effects, the read model and the pure
//! decider. No I/O lives here (ADR-014).

mod decide;
mod event;
pub mod goal;
pub mod handoff;
pub mod marker;
pub mod merge;
mod model;
pub mod side_chat;
mod state;
pub mod time;

pub use decide::{CONTINUE_PROMPT, decide, recovery, same_path};
pub use event::{Command, CommandError, Decision, Effect, Event, HandoffDeliveryRecord};
pub use goal::*;
pub use model::*;
pub use state::State;

#[cfg(test)]
mod handoff_tests;
#[cfg(test)]
mod tests;
