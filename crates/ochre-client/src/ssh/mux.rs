//! Many TCP connections over the two pipes of one `ssh`. Each direction of a connection has a
//! window, so one that nobody reads holds up neither the others nor fills the memory. What the
//! other side sends is not trusted: whoever breaks the rules ends the tunnel.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc};
use tokio::task::AbortHandle;

/// The most one frame carries.
const FRAME: usize = 16 * 1024;
/// What may be on its way in one direction of a connection.
const WINDOW: usize = 256 * 1024;
/// A window uses a handful.
const CONNECTIONS: usize = 64;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Frame {
    Open(u32),
    Data(u32, Vec<u8>),
    /// Nothing more comes in this direction.
    End(u32),
    /// The connection is over, both ways.
    Reset(u32),
    /// So many bytes were taken off the way.
    More(u32, u32),
    /// Something said about the tunnel itself.
    Said(Vec<u8>),
    /// Asks for a sign of life, which any frame is.
    Ping,
    Pong,
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

impl Frame {
    fn encode(&self) -> Vec<u8> {
        let (kind, id, body): (u8, u32, &[u8]) = match self {
            Self::Open(id) => (1, *id, &[]),
            Self::Data(id, bytes) => (2, *id, bytes),
            Self::End(id) => (3, *id, &[]),
            Self::Reset(id) => (4, *id, &[]),
            Self::More(id, count) => (5, *id, &count.to_be_bytes()),
            Self::Said(bytes) => (6, 0, bytes),
            Self::Ping => (7, 0, &[]),
            Self::Pong => (8, 0, &[]),
        };
        let mut out = Vec::with_capacity(9 + body.len());
        out.push(kind);
        out.extend_from_slice(&id.to_be_bytes());
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    pub(crate) async fn read(from: &mut (impl AsyncRead + Unpin)) -> io::Result<Self> {
        let kind = from.read_u8().await?;
        let id = from.read_u32().await?;
        let len = from.read_u32().await? as usize;
        if len > FRAME {
            return Err(bad("a frame is too long"));
        }
        let mut body = vec![0; len];
        from.read_exact(&mut body).await?;
        Ok(match (kind, len) {
            (1, 0) => Self::Open(id),
            (2, 1..) => Self::Data(id, body),
            (3, 0) => Self::End(id),
            (4, 0) => Self::Reset(id),
            (5, 4) => Self::More(id, u32::from_be_bytes([body[0], body[1], body[2], body[3]])),
            (6, _) => Self::Said(body),
            (7, 0) => Self::Ping,
            (8, 0) => Self::Pong,
            _ => return Err(bad("an unknown frame")),
        })
    }
}

struct Connection {
    /// To its socket; `None` is the end of this direction.
    input: mpsc::UnboundedSender<Option<Vec<u8>>>,
    /// What the other side may still send.
    window: Arc<AtomicUsize>,
    /// The other side sends nothing more.
    ended: bool,
    /// What this side may still send.
    credit: Arc<Semaphore>,
    task: AbortHandle,
}

/// What [`Mux::take`] leaves to its caller.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Open(u32),
    Said(Vec<u8>),
}

pub(crate) struct Mux {
    out: mpsc::Sender<Frame>,
    connections: Mutex<HashMap<u32, Connection>>,
}

impl Mux {
    /// The second half goes to [`write`].
    pub(crate) fn new() -> (Arc<Self>, mpsc::Receiver<Frame>) {
        let (out, frames) = mpsc::channel(32);
        let connections = Mutex::default();
        (Arc::new(Self { out, connections }), frames)
    }

    fn connections(&self) -> MutexGuard<'_, HashMap<u32, Connection>> {
        self.connections.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) async fn send(&self, frame: Frame) -> io::Result<()> {
        let gone = |_| io::Error::from(io::ErrorKind::BrokenPipe);
        self.out.send(frame).await.map_err(gone)
    }

    pub(crate) fn has_room(&self) -> bool {
        self.connections().len() < CONNECTIONS
    }

    /// Carries the connection `id` between the tunnel and the socket `open` makes. What arrives
    /// before there is one waits for it.
    pub(crate) fn carry(
        self: &Arc<Self>,
        id: u32,
        open: impl Future<Output = io::Result<TcpStream>> + Send + 'static,
    ) {
        let (input, taken) = mpsc::unbounded_channel();
        let window = Arc::new(AtomicUsize::new(WINDOW));
        let credit = Arc::new(Semaphore::new(WINDOW));
        let (mux, room, may_send) = (self.clone(), window.clone(), credit.clone());
        // Held until it is in the list, which it leaves by itself.
        let mut connections = self.connections();
        let task = tokio::spawn(async move {
            let carried = async {
                let (mut read, mut write) = open.await?.into_split();
                tokio::try_join!(
                    mux.outward(id, &mut read, &may_send),
                    mux.inward(id, &mut write, taken, &room),
                )
            };
            if carried.await.is_err() {
                let _ = mux.send(Frame::Reset(id)).await;
            }
            mux.connections().remove(&id);
        })
        .abort_handle();
        let connection = Connection {
            input,
            window,
            ended: false,
            credit,
            task,
        };
        connections.insert(id, connection);
    }

    async fn outward(
        &self,
        id: u32,
        from: &mut (impl AsyncRead + Unpin),
        credit: &Semaphore,
    ) -> io::Result<()> {
        let mut buffer = vec![0; FRAME];
        loop {
            let count = from.read(&mut buffer).await?;
            if count == 0 {
                return self.send(Frame::End(id)).await;
            }
            let closed = |_| io::Error::from(io::ErrorKind::BrokenPipe);
            let permits = credit.acquire_many(count as u32).await;
            permits.map_err(closed)?.forget();
            self.send(Frame::Data(id, buffer[..count].to_vec())).await?;
        }
    }

    async fn inward(
        &self,
        id: u32,
        to: &mut (impl AsyncWrite + Unpin),
        mut taken: mpsc::UnboundedReceiver<Option<Vec<u8>>>,
        window: &AtomicUsize,
    ) -> io::Result<()> {
        while let Some(Some(bytes)) = taken.recv().await {
            to.write_all(&bytes).await?;
            window.fetch_add(bytes.len(), Ordering::AcqRel);
            self.send(Frame::More(id, bytes.len() as u32)).await?;
        }
        to.shutdown().await
    }

    /// Takes in one frame. An error ends the tunnel. It never waits, or two sides that wait for
    /// each other would stand still.
    pub(crate) fn take(&self, frame: Frame) -> io::Result<Option<Event>> {
        match frame {
            Frame::Open(id) => return Ok(Some(Event::Open(id))),
            Frame::Said(bytes) => return Ok(Some(Event::Said(bytes))),
            // With no room for it there is something else on its way.
            Frame::Ping => {
                let _ = self.out.try_send(Frame::Pong);
            }
            Frame::Pong => {}
            // One that is not in the list ended on this side while the frame was on its way.
            Frame::Data(id, bytes) => {
                if let Some(connection) = self.connections().get(&id) {
                    // Only this one takes from it, so what is there now stays there.
                    if connection.ended {
                        return Err(bad("data after the end"));
                    }
                    if connection.window.load(Ordering::Acquire) < bytes.len() {
                        return Err(bad("more than the window holds"));
                    }
                    connection.window.fetch_sub(bytes.len(), Ordering::AcqRel);
                    let _ = connection.input.send(Some(bytes));
                }
            }
            Frame::End(id) => {
                if let Some(connection) = self.connections().get_mut(&id) {
                    if std::mem::replace(&mut connection.ended, true) {
                        return Err(bad("a second end"));
                    }
                    let _ = connection.input.send(None);
                }
            }
            Frame::Reset(id) => {
                if let Some(connection) = self.connections().remove(&id) {
                    connection.task.abort();
                }
            }
            Frame::More(id, count) => {
                if let Some(connection) = self.connections().get(&id) {
                    let count = count as usize;
                    if connection.credit.available_permits() + count > WINDOW {
                        return Err(bad("more room than there was"));
                    }
                    connection.credit.add_permits(count);
                }
            }
        }
        Ok(None)
    }

    /// Ends every connection.
    pub(crate) fn close(&self) {
        for (_, connection) in self.connections().drain() {
            connection.task.abort();
        }
    }
}

/// Writes what the tunnel sends until it cannot.
pub(crate) async fn write(
    mut frames: mpsc::Receiver<Frame>,
    to: &mut (impl AsyncWrite + Unpin),
) -> io::Result<()> {
    while let Some(frame) = frames.recv().await {
        to.write_all(&frame.encode()).await?;
        while let Ok(frame) = frames.try_recv() {
            to.write_all(&frame.encode()).await?;
        }
        to.flush().await?;
    }
    Ok(())
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frames_are_read_as_they_were_written_and_nothing_else_is() {
        let frames = [
            Frame::Open(7),
            Frame::Data(7, b"text".to_vec()),
            Frame::More(7, 70_000),
            Frame::End(7),
            Frame::Reset(7),
            Frame::Said(b"{}".to_vec()),
            Frame::Ping,
            Frame::Pong,
        ];
        let bytes: Vec<u8> = frames.iter().flat_map(Frame::encode).collect();
        let mut from = bytes.as_slice();
        for frame in frames {
            assert_eq!(Frame::read(&mut from).await.unwrap(), frame);
        }
        for wrong in [
            // Longer than a frame may be, of no known kind, an `Open` with a body, empty data.
            &[2, 0, 0, 0, 1, 255, 255, 255, 255][..],
            &[9, 0, 0, 0, 1, 0, 0, 0, 0],
            &[1, 0, 0, 0, 1, 0, 0, 0, 1, 0],
            &[2, 0, 0, 0, 1, 0, 0, 0, 0],
        ] {
            assert!(Frame::read(&mut &*wrong).await.is_err());
        }
    }

    async fn socket() -> (TcpStream, TcpStream) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let near = TcpStream::connect(listener.local_addr().unwrap());
        let (near, far) = tokio::join!(near, listener.accept());
        (near.unwrap(), far.unwrap().0)
    }

    #[tokio::test]
    async fn who_sends_past_the_window_or_makes_up_room_ends_the_tunnel() {
        let (mux, _frames) = Mux::new();
        let (_near, far) = socket().await;
        // The socket never comes, so nothing is taken out of the window.
        mux.carry(1, async move {
            let _far = far;
            std::future::pending().await
        });
        for _ in 0..WINDOW / FRAME {
            assert_eq!(mux.take(Frame::Data(1, vec![0; FRAME])).unwrap(), None);
        }
        assert!(mux.take(Frame::Data(1, vec![0])).is_err());
        assert!(mux.take(Frame::More(1, 1)).is_err());
        assert_eq!(mux.take(Frame::End(1)).unwrap(), None);
        assert!(mux.take(Frame::End(1)).is_err());
        // About a connection nobody knows nothing is said.
        assert_eq!(mux.take(Frame::Data(2, vec![0])).unwrap(), None);
        mux.close();
    }

    #[tokio::test]
    async fn a_connection_nobody_reads_does_not_hold_up_the_others() {
        let (near, mut near_out) = Mux::new();
        let (far, mut far_out) = Mux::new();
        let (mut stuck, stuck_end) = socket().await;
        let (mut free, free_end) = socket().await;
        let (_unread, unread_end) = socket().await;
        let (mut echo, echo_end) = socket().await;
        near.carry(1, async move { Ok(stuck_end) });
        near.carry(2, async move { Ok(free_end) });
        far.carry(1, async move { Ok(unread_end) });
        far.carry(2, async move { Ok(echo_end) });
        let carried = Arc::new(AtomicUsize::new(0));
        let counts = carried.clone();
        tokio::spawn(async move {
            loop {
                let (to, frame) = tokio::select! {
                    Some(frame) = near_out.recv() => (&far, frame),
                    Some(frame) = far_out.recv() => (&near, frame),
                    else => return,
                };
                if let Frame::Data(1, bytes) = &frame {
                    counts.fetch_add(bytes.len(), Ordering::Relaxed);
                }
                to.take(frame).unwrap();
            }
        });
        tokio::spawn(async move {
            let mut bytes = [0; 5];
            echo.read_exact(&mut bytes).await.unwrap();
            echo.write_all(&bytes).await.unwrap();
        });
        const FLOOD: usize = 64 << 20;
        let flood = tokio::spawn(async move {
            let _ = stuck.write_all(&vec![1; FLOOD]).await;
            stuck
        });
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        free.write_all(b"hello").await.unwrap();
        let mut bytes = [0; 5];
        let answered = free.read_exact(&mut bytes);
        let limit = std::time::Duration::from_secs(10);
        tokio::time::timeout(limit, answered)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&bytes, b"hello");
        // The other side of the first one took all it could and then stopped it.
        assert!(carried.load(Ordering::Relaxed) < FLOOD / 2);
        flood.abort();
    }
}
