//! What a window and the engine share about a web view (ADR-033): the protocol link to a page
//! ([`link::PageLink`]), the hosts a window implements for the agent browser and the HTML
//! capture view, the capture drive over such a link, the bootstrap script a page is given, and the
//! proxy that keeps the capture view off private addresses. No engine dependency, so a window
//! that talks to a remote host links it without the engine.

pub mod html_render;
pub mod link;
pub mod mcp_app;
