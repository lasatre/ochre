//! Who may drive a tab (T3's `SessionControl`). A tab an agent opened belongs to that agent's
//! thread; a tab the user opened is unclaimed and any agent may use it while no human does.
//!
//! T3's desktop browser has no "take control" button for a native tab: the human just uses the
//! page. So a human's own input in the page is what takes control, for a short window after the
//! last input; the generation moves when control changes hands, which kills refs and interrupts
//! an action that was running.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use ochre_core::ThreadId;

use super::errors::{AutomationError, ControlReason};

/// How long after the human's last input in the page they still control it.
pub const HUMAN_WINDOW: Duration = Duration::from_secs(5);
/// Input the page reports this soon after the agent's own is the agent's echo, not a human's.
const ECHO_WINDOW: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Agent,
    Human,
    Unclaimed,
}

impl Owner {
    pub fn name(self) -> &'static str {
        match self {
            Owner::Agent => "agent",
            Owner::Human => "human",
            Owner::Unclaimed => "unclaimed",
        }
    }
}

struct Inner {
    epoch: u64,
    human_until: Option<Instant>,
    agent_until: Option<Instant>,
    agent_running: u32,
    closed: bool,
}

pub struct Control {
    /// The thread whose agent opened the tab; none when the user did.
    pub agent_id: Option<ThreadId>,
    inner: Mutex<Inner>,
}

impl Control {
    pub fn new(agent_id: Option<ThreadId>) -> Self {
        Self {
            agent_id,
            inner: Mutex::new(Inner {
                epoch: 0,
                human_until: None,
                agent_until: None,
                agent_running: 0,
                closed: false,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Ends an elapsed human window; control changing hands moves the generation.
    fn settle(inner: &mut Inner, now: Instant) {
        if inner.human_until.is_some_and(|until| now >= until) {
            inner.human_until = None;
            inner.epoch += 1;
        }
    }

    /// Moves whenever control changes hands; refs from before it are dead.
    pub fn generation(&self) -> u64 {
        self.generation_at(Instant::now())
    }

    pub fn generation_at(&self, now: Instant) -> u64 {
        let mut inner = self.lock();
        Self::settle(&mut inner, now);
        inner.epoch
    }

    pub fn owner(&self) -> Owner {
        self.owner_at(Instant::now())
    }

    pub fn owner_at(&self, now: Instant) -> Owner {
        let mut inner = self.lock();
        Self::settle(&mut inner, now);
        if inner.human_until.is_some() {
            Owner::Human
        } else if self.agent_id.is_some() {
            Owner::Agent
        } else {
            Owner::Unclaimed
        }
    }

    /// Whether `agent` is the tab's own agent.
    pub fn owned_by(&self, agent: &ThreadId) -> bool {
        self.agent_id.as_ref() == Some(agent)
    }

    /// An unclaimed tab, or the agent's own.
    pub fn agent_may_act(&self, agent: &ThreadId) -> bool {
        self.agent_id.as_ref().is_none_or(|owner| owner == agent)
    }

    /// The page saw a person's input.
    pub fn human_input(&self) {
        self.human_input_at(Instant::now());
    }

    pub fn human_input_at(&self, now: Instant) {
        let mut inner = self.lock();
        Self::settle(&mut inner, now);
        if inner.closed
            || inner.agent_running > 0
            || inner.agent_until.is_some_and(|until| now < until)
        {
            return;
        }
        if inner.human_until.is_none() {
            inner.epoch += 1;
        }
        inner.human_until = Some(now + HUMAN_WINDOW);
    }

    /// Whether the agent is working the page now, or just was (its input is on screen).
    pub fn agent_active(&self) -> bool {
        let inner = self.lock();
        inner.agent_running > 0
            || inner
                .agent_until
                .is_some_and(|until| Instant::now() < until)
    }

    /// The agent is about to send the page input (its echo is not a human's).
    pub fn agent_input(&self) {
        self.agent_input_at(Instant::now());
    }

    pub fn agent_input_at(&self, now: Instant) {
        self.lock().agent_until = Some(now + ECHO_WINDOW);
    }

    /// An agent action begins; held while it runs.
    pub fn begin_action(&self) -> ActionGuard<'_> {
        self.lock().agent_running += 1;
        ActionGuard(self)
    }

    /// Whether the agent may act now, and under which generation.
    pub fn admit(&self, agent: &ThreadId) -> Result<u64, AutomationError> {
        self.admit_at(agent, Instant::now())
    }

    pub fn admit_at(&self, agent: &ThreadId, now: Instant) -> Result<u64, AutomationError> {
        if self.lock().closed {
            return Err(AutomationError::control(ControlReason::Closed));
        }
        if !self.agent_may_act(agent) {
            return Err(AutomationError::control(ControlReason::AgentMismatch));
        }
        if self.owner_at(now) == Owner::Human {
            return Err(AutomationError::control(ControlReason::HumanControl));
        }
        Ok(self.generation_at(now))
    }

    /// An action that was admitted under `generation` goes on only while control stays put.
    pub fn still(&self, generation: u64) -> Result<(), AutomationError> {
        if self.lock().closed {
            return Err(AutomationError::control(ControlReason::Closed));
        }
        if self.generation() != generation {
            return Err(AutomationError::control(ControlReason::Interrupted));
        }
        Ok(())
    }

    pub fn close(&self) {
        let mut inner = self.lock();
        if !inner.closed {
            inner.closed = true;
            inner.human_until = None;
            inner.epoch += 1;
        }
    }

    pub fn is_closed(&self) -> bool {
        self.lock().closed
    }
}

pub struct ActionGuard<'a>(&'a Control);

impl Drop for ActionGuard<'_> {
    fn drop(&mut self) {
        let mut inner = self.0.lock();
        inner.agent_running = inner.agent_running.saturating_sub(1);
        // What the action sent is still arriving.
        inner.agent_until = Some(Instant::now() + ECHO_WINDOW);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me() -> ThreadId {
        ThreadId::from("thr_me")
    }

    #[test]
    fn a_tab_belongs_to_the_thread_that_opened_it() {
        let own = Control::new(Some(me()));
        let other = ThreadId::from("thr_other");
        assert_eq!(own.owner(), Owner::Agent);
        assert!(own.admit(&me()).is_ok());
        let error = own.admit(&other).expect_err("another agent's tab");
        assert_eq!(error.detail, Some("agentMismatch".into()));
        let unclaimed = Control::new(None);
        assert_eq!(unclaimed.owner(), Owner::Unclaimed);
        assert!(
            unclaimed.admit(&other).is_ok(),
            "any agent may use a user's tab"
        );
    }

    #[test]
    fn a_humans_input_takes_control_and_the_window_returns_it() {
        let control = Control::new(Some(me()));
        let t0 = Instant::now();
        let before = control.generation_at(t0);
        control.human_input_at(t0);
        assert_eq!(control.owner_at(t0), Owner::Human);
        assert_eq!(control.generation_at(t0), before + 1);
        let error = control.admit_at(&me(), t0).expect_err("human control");
        assert_eq!(error.detail, Some("humanControl".into()));
        // More input inside the window keeps it, with no new generation.
        control.human_input_at(t0 + Duration::from_secs(3));
        assert_eq!(
            control.generation_at(t0 + Duration::from_secs(3)),
            before + 1
        );
        let later = t0 + Duration::from_secs(3) + HUMAN_WINDOW;
        assert_eq!(control.owner_at(later), Owner::Agent);
        assert_eq!(
            control.generation_at(later),
            before + 2,
            "release moves it again"
        );
        assert!(control.admit_at(&me(), later).is_ok());
    }

    #[test]
    fn an_action_in_flight_is_interrupted_when_control_changes() {
        let control = Control::new(Some(me()));
        let generation = control.admit(&me()).expect("admitted");
        assert!(control.still(generation).is_ok());
        control.human_input();
        let error = control.still(generation).expect_err("interrupted");
        assert_eq!(error.detail, Some("interrupted".into()));
    }

    #[test]
    fn the_agents_own_input_is_not_a_humans() {
        let control = Control::new(Some(me()));
        let t0 = Instant::now();
        control.agent_input_at(t0);
        control.human_input_at(t0 + Duration::from_millis(100));
        assert_eq!(
            control.owner_at(t0 + Duration::from_millis(100)),
            Owner::Agent
        );
        control.human_input_at(t0 + Duration::from_millis(500));
        assert_eq!(
            control.owner_at(t0 + Duration::from_millis(500)),
            Owner::Human
        );
        let running = Control::new(Some(me()));
        let _action = running.begin_action();
        running.human_input();
        assert_eq!(
            running.owner(),
            Owner::Agent,
            "input while an action runs is its echo"
        );
    }

    #[test]
    fn a_closed_tab_admits_nothing() {
        let control = Control::new(Some(me()));
        control.close();
        let error = control.admit(&me()).expect_err("closed");
        assert_eq!(error.detail, Some("closed".into()));
    }
}
