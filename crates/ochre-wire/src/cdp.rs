//! A page's protocol event, as the window, the engine and the host pass it around.

use serde_json::Value;

/// One protocol event a page raised.
#[derive(Clone, Debug)]
pub struct CdpEvent {
    pub method: String,
    pub params: Value,
}
