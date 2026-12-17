//! Where the client's background work runs. Native: a tokio runtime's handle. A browser has no
//! runtime to drive, so its page hands the client a spawner over `spawn_local` (ADR-031).

use std::future::Future;
use std::sync::Arc;

pub use ochre_core::marker::{BoxTask, MaybeSend};

#[derive(Clone)]
pub struct Spawner {
    run: Arc<dyn Fn(BoxTask) + Send + Sync>,
    #[cfg(not(target_arch = "wasm32"))]
    handle: Option<tokio::runtime::Handle>,
}

impl Spawner {
    /// A spawner that hands each job to `run`.
    pub fn new(run: impl Fn(BoxTask) + Send + Sync + 'static) -> Self {
        Self {
            run: Arc::new(run),
            #[cfg(not(target_arch = "wasm32"))]
            handle: None,
        }
    }

    pub fn spawn(&self, task: impl Future<Output = ()> + MaybeSend + 'static) {
        (self.run)(Box::pin(task));
    }

    /// Runs `future` to its end on the calling thread (a thread that is not the runtime's).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.handle
            .as_ref()
            .expect("blocking calls need a spawner made from a tokio handle")
            .block_on(future)
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl From<&tokio::runtime::Handle> for Spawner {
    fn from(handle: &tokio::runtime::Handle) -> Self {
        let runner = handle.clone();
        Self {
            run: Arc::new(move |task| {
                runner.spawn(task);
            }),
            handle: Some(handle.clone()),
        }
    }
}
