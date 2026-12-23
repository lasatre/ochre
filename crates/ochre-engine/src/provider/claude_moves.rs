//! Claude Code reads a steer between tool calls, so a long command keeps it waiting. As T3, the
//! command (or subagent) is moved to the background then: the control request `background_tasks`,
//! which is what Ctrl+B does in the terminal. The call returns at once and its work goes on.

use ochre_core::Millis;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

/// Claude Code can take this long to know a command as something it can move, and most are over
/// by then: only a person's steer is worth trying at once.
const GRACE_MS: Millis = 3_000;
const RETRY_MS: Millis = 1_000;
const WINDOW_MS: Millis = 15_000;

/// A call that is to move, or that Claude Code was asked to move.
struct Move {
    at: Millis,
    /// When to give up, once it was asked for the first time.
    until: Option<Millis>,
    request: Option<String>,
}

#[derive(Default)]
pub struct Moves {
    /// The main agent's calls without a result, in order, with the message each came in.
    open: Vec<(String, String)>,
    /// The message Claude is still writing.
    writing: Option<String>,
    /// Open calls whose work already runs in the background.
    moved: HashSet<String>,
    wanted: HashMap<String, Move>,
}

impl Moves {
    pub fn writes(&mut self, message: Option<&str>) {
        self.writing = message.map(str::to_owned);
    }

    pub fn called(&mut self, call: &str, message: &str) {
        self.open.push((call.to_owned(), message.to_owned()));
    }

    /// The call has its result. `true`: it moved, or was asked to and may have.
    pub fn returned(&mut self, call: &str) -> bool {
        self.open.retain(|(c, _)| c != call);
        let asked = self
            .wanted
            .remove(call)
            .is_some_and(|m| m.request.is_some());
        self.moved.remove(call) || asked
    }

    pub fn in_background(&mut self, call: &str) {
        self.moved.insert(call.to_owned());
    }

    /// Nothing moves for what was unread until now.
    pub fn stop(&mut self) {
        self.wanted.clear();
    }

    /// An unread steer waits for this call, which began at `since`. `typed`: a person wrote it.
    pub fn want(&mut self, call: &str, since: Millis, typed: bool, now: Millis) {
        if self.moved.contains(call) {
            return;
        }
        // A later call of the same message can still come; the end of the message asks again.
        let message = self.open.iter().find(|(c, _)| c == call).map(|(_, m)| m);
        if let Some(writing) = &self.writing
            && message.is_none_or(|m| m == writing)
        {
            return;
        }
        match self.wanted.get_mut(call) {
            Some(waiting) if typed && waiting.until.is_none() => waiting.at = now,
            Some(_) => {}
            None => {
                let at = if typed {
                    now
                } else {
                    now.max(since + GRACE_MS)
                };
                self.wanted.insert(
                    call.to_owned(),
                    Move {
                        at,
                        until: None,
                        request: None,
                    },
                );
            }
        }
    }

    /// Claude Code starts the next call of a message as soon as one moves, so a call that later
    /// ones wait on has to finish where it is.
    fn holds_up_others(&self, call: &str) -> bool {
        let mut later = self.open.iter().skip_while(|(c, _)| c != call);
        later
            .next()
            .is_some_and(|(_, message)| later.any(|(_, m)| m == message))
    }

    /// When [`Moves::due`] has something to do next.
    pub fn next(&self) -> Option<Millis> {
        self.wanted.values().map(|m| m.at).min()
    }

    /// The requests to send now: `(request id, request)`. `unread`: a steer still waits.
    pub fn due(&mut self, unread: bool, now: Millis) -> Vec<(String, Value)> {
        let due: Vec<String> = self
            .wanted
            .iter()
            .filter(|(_, m)| m.at <= now)
            .map(|(call, _)| call.clone())
            .collect();
        let mut requests = Vec::new();
        for call in due {
            let stays = !unread || self.moved.contains(&call) || self.holds_up_others(&call);
            let Some(m) = self.wanted.get_mut(&call) else {
                continue;
            };
            let until = *m.until.get_or_insert(now + WINDOW_MS);
            if stays || m.request.is_some() || now >= until {
                self.wanted.remove(&call);
                continue;
            }
            let id = uuid::Uuid::now_v7().to_string();
            m.request = Some(id.clone());
            m.at = until;
            requests.push((
                id,
                json!({ "subtype": "background_tasks", "tool_use_id": call }),
            ));
        }
        requests
    }

    /// Claude Code's answer to one of these requests; `false` when it is not one of them.
    pub fn answered(&mut self, id: &str, answer: &Result<Value, String>, now: Millis) -> bool {
        let Some((call, m)) = self
            .wanted
            .iter_mut()
            .find(|(_, m)| m.request.as_deref() == Some(id))
        else {
            return false;
        };
        let call = call.clone();
        match answer {
            // It has not registered the command yet, or the command is over.
            Ok(v) if v["backgrounded"] == false => {
                m.request = None;
                m.at = now + RETRY_MS;
            }
            Ok(_) => {
                self.wanted.remove(&call);
                self.moved.insert(call);
            }
            Err(error) => {
                tracing::warn!(%error, "claude code could not move a command to the background");
                self.wanted.remove(&call);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn running(calls: &[&str]) -> Moves {
        let mut moves = Moves::default();
        moves.writes(Some("m1"));
        for call in calls {
            moves.called(call, "m1");
        }
        moves.writes(None);
        moves
    }

    fn asked(requests: &[(String, Value)]) -> Vec<&str> {
        requests
            .iter()
            .map(|(_, r)| r["tool_use_id"].as_str().unwrap())
            .collect()
    }

    fn backgrounded(yes: bool) -> Result<Value, String> {
        Ok(json!({ "backgrounded": yes }))
    }

    #[test]
    fn a_person_is_heard_at_once_and_others_after_three_seconds() {
        let mut moves = running(&["build"]);
        moves.want("build", 0, false, 1_000);
        assert_eq!(moves.next(), Some(3_000));
        assert!(moves.due(true, 2_999).is_empty());
        // A person's steer does not wait for the rest.
        moves.want("build", 0, true, 2_000);
        assert_eq!(asked(&moves.due(true, 2_000)), ["build"]);

        let mut moves = running(&["build"]);
        moves.want("build", 0, false, 60_000);
        assert_eq!(asked(&moves.due(true, 60_000)), ["build"]);
    }

    #[test]
    fn it_is_asked_again_each_second_for_a_while() {
        let mut moves = running(&["build"]);
        moves.want("build", 0, true, 0);
        let mut now = 0;
        let mut times = Vec::new();
        while let Some(at) = moves.next() {
            now = now.max(at);
            for (id, _) in moves.due(true, now) {
                times.push(now);
                assert!(moves.answered(&id, &backgrounded(false), now));
            }
        }
        assert_eq!(times, (0..15).map(|s| s * 1_000).collect::<Vec<_>>());

        // An answer that never comes is waited for no longer than that.
        moves.want("build", 0, true, 20_000);
        assert_eq!(moves.due(true, 20_000).len(), 1);
        assert_eq!(moves.next(), Some(35_000));
        assert!(moves.due(true, 35_000).is_empty());
        assert_eq!(moves.next(), None);
    }

    #[test]
    fn nothing_moves_once_it_moved_or_the_steer_was_read() {
        let mut moves = running(&["build"]);
        moves.want("build", 0, true, 0);
        let id = moves.due(true, 0).pop().unwrap().0;
        assert!(!moves.answered("another", &backgrounded(true), 1));
        assert!(moves.answered(&id, &backgrounded(true), 1));
        moves.want("build", 0, true, 2);
        assert_eq!(moves.next(), None);
        assert!(moves.returned("build"));

        let mut moves = running(&["build"]);
        moves.want("build", 0, true, 0);
        assert!(moves.due(false, 0).is_empty());
        assert_eq!(moves.next(), None);
        assert!(!moves.returned("build"));

        let mut moves = running(&["build"]);
        moves.want("build", 0, true, 0);
        let id = moves.due(true, 0).pop().unwrap().0;
        assert!(moves.answered(&id, &Err("disabled".into()), 1));
        assert_eq!(moves.next(), None, "a refusal is final");
    }

    #[test]
    fn a_call_later_ones_wait_on_stays() {
        let mut moves = running(&["write", "read"]);
        moves.want("write", 0, true, 0);
        assert!(moves.due(true, 0).is_empty());
        // The last one of the message can go, and one of another message is no reason to stay.
        let mut moves = running(&["write", "read"]);
        moves.called("other", "m2");
        moves.want("read", 0, true, 0);
        assert_eq!(asked(&moves.due(true, 0)), ["read"]);
    }

    #[test]
    fn a_message_still_being_written_is_waited_for() {
        let mut moves = Moves::default();
        moves.writes(Some("m1"));
        moves.want("early", 0, true, 0);
        moves.called("write", "m1");
        moves.want("write", 0, true, 0);
        assert_eq!(moves.next(), None);
        moves.writes(None);
        moves.want("write", 0, true, 5);
        assert_eq!(asked(&moves.due(true, 5)), ["write"]);
    }
}
