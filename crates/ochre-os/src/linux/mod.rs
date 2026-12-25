//! The Linux side of the safe API in `lib.rs`: files of the system, and the desktop's services
//! over D-Bus. Each of them may be missing; then the answer is "nothing known".

pub(crate) mod bus;
pub(crate) mod display;
pub(crate) mod editors;
pub(crate) mod entries;
pub(crate) mod files;
pub(crate) mod icons;
pub(crate) mod network;
pub(crate) mod notify;
pub(crate) mod power;
pub(crate) mod session;
pub(crate) mod session_end;
pub(crate) mod spawn;
pub(crate) mod terminal;
