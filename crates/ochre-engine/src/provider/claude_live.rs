//! Changing a running Claude session (T3's `applyModelSelection` and `canApplyClaudeSelectionLive`).
//! Background commands, monitors and wake-ups live in the process, so it is asked to change and
//! replaced only when it cannot. The control requests are the Claude Agent SDK's `set_model`,
//! `apply_flag_settings` and `set_permission_mode`.

use super::{SessionConfig, SessionSettings, claude};
use ochre_core::PermissionMode;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

/// How long Claude Code may take to answer.
const ANSWER: Duration = Duration::from_secs(10);

/// T3's `ClaudeBackgroundWorkBlocksQueryReplacementError`.
pub const BLOCKED_TURN: &str = "Claude has background or scheduled work that this model or setting change would cancel. Wait for it to finish, or press Stop, then send the message again.";
/// T3's refusal of a runtime mode change that would end background work.
const BLOCKED_MODE: &str = "The current session is still running background agents or commands, and this change would end them. Wait for them to finish, or press Stop, then try again.";

pub type Reply = oneshot::Sender<Result<(), String>>;

struct Applying {
    waiting: HashSet<String>,
    to: SessionSettings,
    refused: bool,
    deadline: Instant,
    reply: Option<Reply>,
}

/// What a process has to do to run with other settings.
#[derive(Debug, PartialEq)]
pub enum Change {
    Nothing,
    Ask(Vec<Value>),
    Restart,
}

/// What the session is to run with besides what it does run with, which is its config.
#[derive(Default)]
pub struct Live {
    wanted: Option<SessionSettings>,
    /// Changes someone waits for, to be made only while no turn runs.
    asked: VecDeque<(SessionSettings, Reply)>,
    applying: Option<Applying>,
    /// Claude Code refused or never answered: it may have taken part of the change, so it is
    /// told everything again before its next turn.
    unsure: bool,
    /// It refused what is wanted: only a new process can run with it.
    restart: bool,
}

/// What the start of a queue finds.
pub enum Next {
    /// The queue may go on.
    Ready,
    /// Claude Code has been asked, or is to be: `(request id, request)`.
    Write(Vec<(String, Value)>),
    /// The process has to end first; then [`Live::replaced`].
    Close,
    /// Nothing can start until Claude Code answers.
    Wait,
}

fn mode_flag(mode: PermissionMode) -> &'static str {
    match mode {
        // T3 maps approval-required to the SDK's `default`.
        PermissionMode::Supervised => "default",
        PermissionMode::AcceptEdits => "acceptEdits",
        PermissionMode::FullAccess => "bypassPermissions",
        PermissionMode::Plan => "plan",
    }
}

pub fn permission_mode(config: &SessionConfig) -> &'static str {
    mode_flag(config.permission_mode)
}

/// From what `config` runs with to `to`; all of it again when `unsure`.
pub fn change(config: &SessionConfig, to: &SessionSettings, unsure: bool) -> Change {
    let mut next = config.clone();
    to.clone().adopt(&mut next);
    let (from, into) = (claude::selection(config), claude::selection(&next));
    let mut requests = Vec::new();
    if from != into || unsure {
        // Thinking is read at the start, and there is no way back to "whatever Claude Code picks".
        if from.thinking != into.thinking
            || (into.effort.is_none() && from.effort.is_some())
            || (into.model.is_none() && from.model.is_some())
        {
            return Change::Restart;
        }
        if from.model != into.model || (unsure && into.model.is_some()) {
            requests.push(json!({ "subtype": "set_model", "model": into.model }));
        }
        let mut settings = serde_json::Map::new();
        if let Some(effort) = &into.effort {
            settings.insert("effortLevel".into(), effort.as_str().into());
        }
        settings.insert("fastMode".into(), into.fast_mode.into());
        settings.insert("ultracode".into(), into.ultracode.then_some(true).into());
        requests.push(json!({ "subtype": "apply_flag_settings", "settings": settings }));
    }
    if config.permission_mode != to.permission_mode || unsure {
        requests.push(json!({
            "subtype": "set_permission_mode",
            "mode": mode_flag(to.permission_mode),
        }));
    }
    if requests.is_empty() {
        Change::Nothing
    } else {
        Change::Ask(requests)
    }
}

/// Whether a running turn takes the change over. It keeps its model. Another permission mode
/// can only be the one the thread shows, after a change that came too late.
fn fits_the_turn(config: &SessionConfig, to: &SessionSettings) -> bool {
    let mut next = config.clone();
    to.clone().adopt(&mut next);
    claude::selection(config).model == claude::selection(&next).model
}

impl Live {
    /// The settings the thread has now. With a `reply` somebody waits until they hold.
    pub fn want(&mut self, to: SessionSettings, reply: Option<Reply>) {
        match reply {
            Some(reply) => self.asked.push_back((to, reply)),
            None => {
                self.restart &= self.wanted.as_ref().is_some_and(|w| w.same(&to));
                self.wanted = Some(to);
            }
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.applying.as_ref().map(|a| a.deadline)
    }

    fn ask(
        &mut self,
        requests: Vec<Value>,
        to: SessionSettings,
        reply: Option<Reply>,
    ) -> Vec<(String, Value)> {
        let writes: Vec<_> = requests
            .into_iter()
            .map(|r| (uuid::Uuid::now_v7().to_string(), r))
            .collect();
        self.applying = Some(Applying {
            waiting: writes.iter().map(|(id, _)| id.clone()).collect(),
            to,
            refused: false,
            deadline: Instant::now() + ANSWER,
            reply,
        });
        writes
    }

    /// While a turn runs: what Claude Code is told right away.
    pub fn during_turn(&mut self, config: &mut SessionConfig) -> Vec<(String, Value)> {
        for (_, reply) in self.asked.drain(..) {
            let _ = reply.send(Err(ochre_core::MODE_DURING_TURN.to_owned()));
        }
        if self.applying.is_some() || self.restart || self.unsure {
            return Vec::new();
        }
        let Some(to) = self.wanted.take_if(|to| fits_the_turn(config, to)) else {
            return Vec::new();
        };
        match change(config, &to, false) {
            Change::Ask(requests) => self.ask(requests, to, None),
            Change::Nothing => {
                to.adopt(config);
                Vec::new()
            }
            Change::Restart => {
                self.wanted = Some(to);
                Vec::new()
            }
        }
    }

    /// Between turns: what has to happen before the next one. `queued` is whether one waits,
    /// `busy` whether the process has background work.
    pub fn between_turns(
        &mut self,
        config: &mut SessionConfig,
        running: bool,
        queued: bool,
        busy: bool,
    ) -> Next {
        if self.applying.is_some() {
            return Next::Wait;
        }
        if !running {
            self.replaced(config, queued);
            return Next::Ready;
        }
        while let Some((to, reply)) = self.asked.pop_front() {
            if queued {
                let _ = reply.send(Err(ochre_core::MODE_DURING_TURN.to_owned()));
                continue;
            }
            match change(config, &to, self.unsure) {
                Change::Nothing => {
                    let _ = reply.send(Ok(()));
                }
                Change::Ask(requests) => return Next::Write(self.ask(requests, to, Some(reply))),
                Change::Restart if busy => {
                    let _ = reply.send(Err(BLOCKED_MODE.to_owned()));
                }
                Change::Restart => {
                    self.asked.push_front((to, reply));
                    return Next::Close;
                }
            }
        }
        let to = match &self.wanted {
            Some(to) => to.clone(),
            None if self.unsure => SessionSettings::of(config),
            None => return Next::Ready,
        };
        match change(config, &to, self.unsure) {
            Change::Nothing => {
                self.wanted = None;
                to.adopt(config);
                Next::Ready
            }
            Change::Ask(requests) if !self.restart => {
                self.wanted = None;
                Next::Write(self.ask(requests, to, None))
            }
            // The next turn decides whether a new process is needed.
            _ if queued && !busy => Next::Close,
            _ => Next::Ready,
        }
    }

    /// The process that runs cannot run with what is wanted, and must not be ended.
    pub fn blocked(&self) -> bool {
        self.wanted.is_some()
    }

    /// Claude Code's answer to one of these requests; `false` when it is not one of them.
    pub fn answered(&mut self, id: &str, taken: bool) -> bool {
        let Some(applying) = &mut self.applying else {
            return false;
        };
        let mine = applying.waiting.remove(id);
        applying.refused |= mine && !taken;
        mine
    }

    /// Claude Code never answered.
    pub fn timed_out(&mut self) {
        if let Some(applying) = &mut self.applying {
            applying.waiting.clear();
            applying.refused = true;
        }
    }

    /// Settles a change every request of which was answered. `true`: the process has to end,
    /// then [`Live::replaced`].
    pub fn settle(&mut self, config: &mut SessionConfig, busy: bool, in_turn: bool) -> bool {
        let Some(done) = self.applying.take_if(|a| a.waiting.is_empty()) else {
            return false;
        };
        if !done.refused {
            self.unsure = false;
            self.restart = false;
            done.to.adopt(config);
            if let Some(reply) = done.reply {
                let _ = reply.send(Ok(()));
            }
            return false;
        }
        self.unsure = true;
        match done.reply {
            Some(reply) if busy || in_turn => {
                let _ = reply.send(Err(BLOCKED_MODE.to_owned()));
                false
            }
            Some(reply) => {
                self.asked.push_front((done.to, reply));
                true
            }
            None => {
                tracing::debug!(
                    "claude code did not take a settings change; the next turn restarts it"
                );
                if self.wanted.is_none() {
                    self.wanted = Some(done.to);
                    self.restart = true;
                }
                false
            }
        }
    }

    /// No process runs: the next one starts with everything wanted. A message that is `queued`
    /// came before whoever still waits, and runs with what the thread shows.
    pub fn replaced(&mut self, config: &mut SessionConfig, queued: bool) {
        self.unsure = false;
        self.restart = false;
        if let Some(applying) = self.applying.take() {
            applying.to.adopt(config);
            if let Some(reply) = applying.reply {
                let _ = reply.send(Ok(()));
            }
        }
        if let Some(to) = self.wanted.take() {
            to.adopt(config);
        }
        for (to, reply) in self.asked.drain(..) {
            let _ = reply.send(if queued {
                Err(ochre_core::MODE_DURING_TURN.to_owned())
            } else {
                to.adopt(config);
                Ok(())
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SessionConfig {
        SessionConfig {
            thread_id: ochre_core::ThreadId::new(),
            cwd: ".".into(),
            model: Some("claude-haiku-4-5".into()),
            model_options: Default::default(),
            manifest: crate::model_manifest::bundled(),
            permission_mode: PermissionMode::FullAccess,
            resume: None,
            resume_at: None,
            fork: false,
            env: vec![],
            extra_args: vec![],
            binary: "claude".into(),
            attachments: std::env::temp_dir(),
            skills: Vec::new(),
            tools: Default::default(),
            checkpoints: true,
            before: Default::default(),
            app_context: Default::default(),
            prompt_suggestions: false,
            subagents: Default::default(),
            background_compaction: false,
            network: Default::default(),
            goal: None,
            extra_roots: Default::default(),
            folders: Default::default(),
        }
    }

    fn in_mode(mode: PermissionMode) -> SessionSettings {
        SessionSettings {
            permission_mode: mode,
            ..SessionSettings::of(&config())
        }
    }

    #[test]
    fn thinking_needs_a_new_process() {
        let mut to = in_mode(PermissionMode::FullAccess);
        assert_eq!(change(&config(), &to, false), Change::Nothing);
        to.model_options.insert("thinking".into(), "false".into());
        assert_eq!(change(&config(), &to, false), Change::Restart);
    }

    /// Whether a silent Claude Code took a stricter mode is unknown: its process ends first.
    #[test]
    fn a_mode_nobody_confirmed_is_not_reported_as_held() {
        for busy in [false, true] {
            let (mut config, mut live) = (config(), Live::default());
            let (reply, mut held) = oneshot::channel();
            live.want(in_mode(PermissionMode::Supervised), Some(reply));
            let next = live.between_turns(&mut config, true, false, busy);
            assert!(matches!(next, Next::Write(requests) if requests.len() == 1));
            assert!(held.try_recv().is_err());
            live.timed_out();
            assert_eq!(live.settle(&mut config, busy, false), !busy);
            if busy {
                // Its work must not end, so the change is refused and the old mode told again.
                assert!(matches!(held.try_recv(), Ok(Err(_))));
                assert_eq!(config.permission_mode, PermissionMode::FullAccess);
                let next = live.between_turns(&mut config, true, false, busy);
                assert!(matches!(next, Next::Write(requests)
                    if requests.iter().any(|(_, r)| r["mode"] == "bypassPermissions")));
            } else {
                assert!(held.try_recv().is_err(), "not while the old process lives");
                live.replaced(&mut config, false);
                assert!(matches!(held.try_recv(), Ok(Ok(()))));
                assert_eq!(config.permission_mode, PermissionMode::Supervised);
            }
        }
    }
}
