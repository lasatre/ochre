//! What tells an owner without a window to stop, on Unix.

use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::mpsc;

pub struct Stop {
    terminate: Signal,
    interrupt: Signal,
    /// The terminal closed.
    hangup: Option<Signal>,
    session: Option<mpsc::UnboundedReceiver<()>>,
}

impl Stop {
    pub fn listen() -> std::io::Result<Self> {
        Ok(Self {
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
            hangup: if hangup_is_ignored() {
                None
            } else {
                Some(signal(SignalKind::hangup())?)
            },
            session: None,
        })
    }

    /// Also at the end of the desktop session and before a shutdown.
    pub fn with_session_end(self) -> Self {
        self.told_by(ochre_os::watch_session_end)
    }

    /// Also before a shutdown, but not at a logout.
    pub fn with_shutdown(self) -> Self {
        self.told_by(ochre_os::watch_shutdown)
    }

    fn told_by(mut self, watch: fn(Box<dyn Fn() + Send + Sync>)) -> Self {
        let (ended, session) = mpsc::unbounded_channel();
        // It asks two buses, which can take a while to answer.
        let _ = std::thread::Builder::new()
            .name("ochre-session-end".into())
            .spawn(move || {
                watch(Box::new(move || {
                    let _ = ended.send(());
                }));
            });
        self.session = Some(session);
        self
    }

    pub async fn recv(&mut self) {
        let hangup = async {
            match &mut self.hangup {
                Some(hangup) => hangup.recv().await,
                None => std::future::pending().await,
            }
        };
        let session = async {
            if let Some(session) = &mut self.session
                && session.recv().await.is_some()
            {
                return;
            }
            std::future::pending().await
        };
        tokio::select! {
            _ = self.terminate.recv() => {}
            _ = self.interrupt.recv() => {}
            _ = hangup => {}
            () = session => {}
        }
    }
}

/// `nohup` starts a program that way, so that it outlives its terminal.
fn hangup_is_ignored() -> bool {
    std::fs::read_to_string("/proc/self/status").is_ok_and(|status| ignores_hangup(&status))
}

fn ignores_hangup(status: &str) -> bool {
    status
        .lines()
        .find_map(|line| line.strip_prefix("SigIgn:"))
        .and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok())
        .is_some_and(|mask| mask & 1 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nohup_is_seen_in_the_mask_of_ignored_signals() {
        assert!(ignores_hangup("Name:\tx\nSigIgn:\t0000000000001001\n"));
        assert!(!ignores_hangup("SigIgn:\t0000000000001000\n"));
        assert!(!ignores_hangup(""));
    }
}
