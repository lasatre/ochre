//! Theme data and parsing live in `ochre-wire` (the window reads them too); downloading
//! themes from Open VSX stays here.

pub use ochre_wire::themes::*;
pub use ochre_wire::themes::{palette, vscode};
pub mod openvsx;
