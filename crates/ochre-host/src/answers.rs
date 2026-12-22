//! What the host answered to requests that carry a key (ADR-033, `ochre_wire::request_key`). A
//! client whose connection dropped before the answer asks again under the same key and gets the
//! first result, on whichever socket it asks; one that asks while the first run is still going
//! waits for it. Kept in memory: a client asks again only on the owner process it asked first
//! (`host_id`), so nothing needs to survive a restart.

use ochre_wire::WireError;
use ochre_wire::request_key::{KEPT_FOR, MAX_LEN};
use serde_json::Value;
use std::collections::VecDeque;
use std::future::Future;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::OnceCell;

/// Finished answers kept at most; the oldest goes first. A person's client makes a few a minute.
const KEPT: usize = 512;

type Answer = Arc<OnceCell<Result<Value, WireError>>>;

struct Kept {
    /// The paired session that asked (`None` is the owner): a key means nothing to another.
    session: Option<String>,
    key: String,
    /// The method and its parameters, to refuse a key that is used for something else.
    request: u64,
    answer: Answer,
    /// When it was asked, then when it finished.
    at: Instant,
}

pub struct Answers {
    /// The host's id in its `Hello`: new with every owner start, so a client can tell that the
    /// host it asks now is not the one that would remember its keys.
    id: String,
    kept: Mutex<VecDeque<Kept>>,
}

impl Default for Answers {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::new_v4().simple().to_string(),
            kept: Mutex::default(),
        }
    }
}

impl Answers {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Runs `work`, or answers with what the first request under this key ended with.
    pub async fn once(
        &self,
        session: Option<&str>,
        key: &str,
        method: &str,
        params: &Value,
        work: impl Future<Output = Result<Value, WireError>>,
    ) -> Result<Value, WireError> {
        if key.is_empty() || key.len() > MAX_LEN {
            return Err(WireError::new("invalid", "unusable request key"));
        }
        let mut hasher = DefaultHasher::new();
        (method, params.to_string()).hash(&mut hasher);
        let request = hasher.finish();
        let answer = self.entry(session, key, request)?;
        let result = answer.get_or_init(|| work).await.clone();
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = kept.iter_mut().find(|k| Arc::ptr_eq(&k.answer, &answer)) {
            entry.at = Instant::now();
        }
        result
    }

    fn entry(&self, session: Option<&str>, key: &str, request: u64) -> Result<Answer, WireError> {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        // A request that is still running is never forgotten.
        kept.retain(|k| !k.answer.initialized() || k.at.elapsed() < KEPT_FOR);
        if let Some(entry) = kept
            .iter()
            .find(|k| k.key == key && k.session.as_deref() == session)
        {
            return if entry.request == request {
                Ok(entry.answer.clone())
            } else {
                Err(WireError::new(
                    "invalid",
                    "this request key was used for another request",
                ))
            };
        }
        if kept.len() >= KEPT
            && let Some(oldest) = kept.iter().position(|k| k.answer.initialized())
        {
            kept.remove(oldest);
        }
        let answer = Answer::default();
        kept.push_back(Kept {
            session: session.map(str::to_owned),
            key: key.to_owned(),
            request,
            answer: answer.clone(),
            at: Instant::now(),
        });
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn ask(
        answers: &Answers,
        session: Option<&str>,
        key: &str,
        params: Value,
        ran: &AtomicUsize,
    ) -> Result<Value, WireError> {
        answers
            .once(session, key, "send", &params, async {
                Ok(json!(ran.fetch_add(1, Ordering::SeqCst)))
            })
            .await
    }

    #[tokio::test]
    async fn a_repeated_key_gets_the_first_answer_and_the_work_runs_once() {
        let (answers, ran) = (Answers::default(), AtomicUsize::new(0));
        for _ in 0..2 {
            let answer = ask(&answers, None, "k", json!({"a": 1}), &ran).await;
            assert_eq!(answer.unwrap(), json!(0));
        }
        // Another session's key of the same name is another request.
        let other = ask(&answers, Some("phone"), "k", json!({"a": 1}), &ran).await;
        assert_eq!(other.unwrap(), json!(1));
        let reused = ask(&answers, None, "k", json!({"a": 2}), &ran).await;
        assert_eq!(reused.unwrap_err().code, "invalid");
        assert_eq!(ran.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_failure_is_remembered_too() {
        let answers = Answers::default();
        let first = answers
            .once(None, "k", "send", &Value::Null, async {
                Err(WireError::new("not-found", "gone"))
            })
            .await;
        let ran = AtomicUsize::new(0);
        let second = answers
            .once(None, "k", "send", &Value::Null, async {
                Ok(json!(ran.fetch_add(1, Ordering::SeqCst)))
            })
            .await;
        assert_eq!(first, second);
        assert_eq!(ran.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn what_is_kept_is_bounded_but_a_running_request_stays() {
        let (answers, ran) = (Arc::new(Answers::default()), AtomicUsize::new(0));
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let running = tokio::spawn({
            let answers = answers.clone();
            async move {
                answers
                    .once(None, "slow", "send", &Value::Null, async {
                        finished.await.unwrap();
                        Ok(json!("slow"))
                    })
                    .await
            }
        });
        tokio::task::yield_now().await;
        for n in 0..KEPT + 10 {
            ask(&answers, None, &format!("k{n}"), Value::Null, &ran)
                .await
                .unwrap();
        }
        assert!(answers.kept.lock().unwrap().len() <= KEPT);
        finish.send(()).unwrap();
        assert_eq!(running.await.unwrap().unwrap(), json!("slow"));
        let again = answers
            .once(None, "slow", "send", &Value::Null, async {
                panic!("it ran twice")
            })
            .await;
        assert_eq!(again.unwrap(), json!("slow"));
    }
}
