//! Until it has exited, a Claude Code process can still write its conversation. A session therefore
//! starts none on a conversation before the thread's last session on it is over (T3 #62600).

use super::SessionConfig;
use ochre_core::ThreadId;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::watch;

const PATIENCE: Duration = Duration::from_secs(10);

type Writers = HashMap<(ThreadId, String), (uuid::Uuid, watch::Receiver<()>)>;

/// The conversations with a session: which one, and what closes when that is over.
static WRITERS: LazyLock<Mutex<Writers>> = LazyLock::new(Mutex::default);

fn writers() -> MutexGuard<'static, Writers> {
    WRITERS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Held by a session until its last process is gone.
pub struct Writing {
    session: uuid::Uuid,
    at: Option<(ThreadId, String)>,
    alive: watch::Sender<()>,
    before: Option<watch::Receiver<()>>,
}

impl Writing {
    pub fn new(config: &SessionConfig) -> Self {
        let mut writing = Self {
            session: uuid::Uuid::new_v4(),
            at: None,
            alive: watch::channel(()).0,
            before: None,
        };
        if let Some(id) = config.resume.as_ref().filter(|_| !config.fork) {
            writing.before = writing.conversation(&config.thread_id, id);
        }
        writing
    }

    /// The conversation's id, once known and when `/clear` starts another in the same process.
    /// Returns the session that has it so far.
    pub fn conversation(&mut self, thread: &ThreadId, id: &str) -> Option<watch::Receiver<()>> {
        let at = (thread.clone(), id.to_owned());
        if self.at.as_ref() == Some(&at) {
            return None;
        }
        self.let_go();
        let before = writers().insert(at.clone(), (self.session, self.alive.subscribe()));
        self.at = Some(at);
        before.map(|(_, over)| over)
    }

    /// Waits until the session before this one is over. One that hangs is waited for once.
    pub async fn last_one_gone(&mut self) {
        let Some(mut over) = self.before.take() else {
            return;
        };
        // Nothing is ever sent: it ends when the other session lets go.
        if tokio::time::timeout(PATIENCE, over.changed())
            .await
            .is_err()
        {
            tracing::warn!("the last claude process of a conversation has not exited");
        }
    }

    fn let_go(&mut self) {
        if let Some(at) = self.at.take() {
            let mut writers = writers();
            if writers.get(&at).is_some_and(|(by, _)| *by == self.session) {
                writers.remove(&at);
            }
        }
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        self.let_go();
    }
}
