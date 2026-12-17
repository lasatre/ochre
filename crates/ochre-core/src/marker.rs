//! `Send` and `Sync` where threads exist. A browser page is one thread and its JS handles are
//! neither, so what an app-specific platform or spawner must hold asks for these markers
//! instead (ADR-031). On native targets they are `Send` and `Sync`; on `wasm32` every type has
//! them.

use std::future::Future;
use std::pin::Pin;

#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSync: Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Sync + ?Sized> MaybeSync for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSync {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSync for T {}

/// A background job with no result. `dyn Future + MaybeSend` is not nameable (two non-auto
/// traits), so the `Send` is spelled by target.
#[cfg(not(target_arch = "wasm32"))]
pub type BoxTask = Pin<Box<dyn Future<Output = ()> + Send>>;
#[cfg(target_arch = "wasm32")]
pub type BoxTask = Pin<Box<dyn Future<Output = ()>>>;

/// Blocking work for a thread of its own.
#[cfg(not(target_arch = "wasm32"))]
pub type BoxWork = Box<dyn FnOnce() + Send>;
#[cfg(target_arch = "wasm32")]
pub type BoxWork = Box<dyn FnOnce()>;
