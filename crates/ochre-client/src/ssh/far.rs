//! The other end of the tunnel: what `ochre over-ssh` runs on the computer `ssh` reached. It
//! passes connections to the Ochre there and makes pairing codes, until its input ends.

use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use super::mux::{self, Event, Frame, Mux};

/// The command, which only `ssh` starts.
pub const COMMAND: &str = "over-ssh";
/// What every line this side says before the tunnel starts with. A shell may print a greeting
/// first.
pub(crate) const MARK: &str = "ochre-ssh:";
pub(crate) const READY: &str = "ready 1";
pub(crate) const NONE: &str = "none";
pub(crate) const FAILED: &str = "failed ";

/// The other side asks for a sign of life more often than this. One that went to sleep would
/// otherwise count as a user of this Ochre until the network gives up.
const SILENCE: Duration = Duration::from_secs(90);

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Ask {
    /// A pairing code, also for changing settings when `admin`.
    Pair { admin: bool },
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum Answer {
    Code(String),
    Failed(String),
}

/// The Ochre on this computer.
pub trait Host: Send + Sync + 'static {
    /// A connection to it. It is started again when it is gone.
    fn connect(&self) -> impl Future<Output = io::Result<TcpStream>> + Send;
    /// A pairing code that works once.
    fn code(&self, admin: bool) -> impl Future<Output = Result<String, String>> + Send;
}

/// Says why there will be no tunnel.
pub async fn fail(mut to: impl AsyncWrite + Unpin, why: &str) -> io::Result<()> {
    let why: String = why.chars().filter(|c| !c.is_control()).take(500).collect();
    let line = format!("\n{MARK}{FAILED}{why}\n");
    to.write_all(line.as_bytes()).await?;
    to.flush().await
}

/// Runs the tunnel until the other side is gone.
pub async fn serve(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    host: impl Host,
) -> io::Result<()> {
    to.write_all(format!("\n{MARK}{READY}\n").as_bytes())
        .await?;
    to.flush().await?;
    let host = Arc::new(host);
    let (mux, frames) = Mux::new();
    let read = async {
        loop {
            let frame = tokio::time::timeout(SILENCE, Frame::read(&mut from)).await??;
            match mux.take(frame)? {
                Some(Event::Open(id)) if mux.has_room() => {
                    let host = host.clone();
                    mux.carry(id, async move { host.connect().await });
                }
                Some(Event::Open(id)) => mux.send(Frame::Reset(id)).await?,
                Some(Event::Said(said)) => {
                    let Ask::Pair { admin } = serde_json::from_slice(&said)?;
                    let (host, mux) = (host.clone(), mux.clone());
                    tokio::spawn(async move {
                        let answer = match host.code(admin).await {
                            Ok(code) => Answer::Code(code),
                            Err(why) => Answer::Failed(why),
                        };
                        if let Ok(answer) = serde_json::to_vec(&answer) {
                            let _ = mux.send(Frame::Said(answer)).await;
                        }
                    });
                }
                None => {}
            }
        }
    };
    let ended: io::Result<()> = tokio::select! {
        ended = read => ended,
        ended = mux::write(frames, &mut to) => ended,
    };
    mux.close();
    ended.or_else(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe => Ok(()),
        _ => Err(e),
    })
}
