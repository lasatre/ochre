//! Outbound webhook (ADR-012): when a thread goes idle or starts waiting on a request, POST a
//! short notice. Only ids and statuses leave the machine, never thread content: receivers such
//! as OpenClaw's `/hooks/wake` treat the text as a trusted system event.

use crate::{Hermit, Update};
use hermit_core::{Event, ThreadActivity, ThreadId, TurnStatus};
use serde_json::json;
use std::collections::HashMap;
use tokio::sync::broadcast::error::RecvError;

pub(crate) async fn run(hermit: Hermit) {
    let mut rx = hermit.subscribe();
    let mut last: HashMap<ThreadId, ThreadActivity> = HashMap::new();
    loop {
        let events = match rx.recv().await {
            Ok(Update::Committed(events)) => events,
            Ok(_) => continue,
            Err(RecvError::Lagged(_)) => continue,
            Err(RecvError::Closed) => return,
        };
        let mut touched: Vec<ThreadId> = vec![];
        for e in events.iter() {
            let id = match e {
                Event::TurnUpserted { turn } => &turn.thread_id,
                Event::RequestUpserted { request } => &request.thread_id,
                _ => continue,
            };
            if !touched.contains(id) {
                touched.push(id.clone());
            }
        }
        for thread_id in touched {
            let Some((activity, project_id, outcome)) = hermit.read(|s| {
                let t = s.threads.get(&thread_id)?;
                let outcome = s.turns_of(&thread_id).last().map(|t| match &t.status {
                    TurnStatus::Completed => "completed",
                    TurnStatus::Interrupted => "interrupted",
                    TurnStatus::Failed { .. } => "failed",
                    TurnStatus::Queued | TurnStatus::Running => "running",
                });
                Some((s.activity(&thread_id), t.project_id.clone(), outcome))
            }) else {
                last.remove(&thread_id);
                continue;
            };
            let previous = last.insert(thread_id.clone(), activity);
            if previous == Some(activity) || previous.is_none() && activity == ThreadActivity::Idle
            {
                continue;
            }
            let Some(hook) = hermit.settings().webhook else {
                continue;
            };
            let (event, wanted) = match activity {
                ThreadActivity::Idle => ("thread.idle", hook.on_idle),
                ThreadActivity::WaitingOnRequest => ("thread.waiting-on-request", hook.on_waiting),
                ThreadActivity::Running => continue,
            };
            if !wanted {
                continue;
            }
            let text = match activity {
                ThreadActivity::Idle => format!(
                    "Hermit thread {thread_id} is idle ({}). Read it with thread_read.",
                    outcome.unwrap_or("no turns")
                ),
                _ => format!(
                    "Hermit thread {thread_id} is waiting on a request. List it with request_list."
                ),
            };
            let body = json!({
                "event": event,
                "thread_id": thread_id,
                "project_id": project_id,
                "outcome": outcome,
                // OpenClaw `/hooks/wake` fields.
                "text": text,
                "mode": "now",
            });
            tokio::task::spawn_blocking(move || post(&hook.url, hook.token.as_deref(), &body));
        }
    }
}

fn post(url: &str, token: Option<&str>, body: &serde_json::Value) {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(10)))
        .build()
        .new_agent();
    let mut req = agent.post(url).header("Content-Type", "application/json");
    if let Some(t) = token {
        req = req.header("Authorization", &format!("Bearer {t}"));
    }
    if let Err(e) = req.send(body.to_string()) {
        tracing::warn!(error = %e, "webhook delivery failed");
    }
}
