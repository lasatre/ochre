//! T3's Servers block of the thread details card (`chat/ThreadServersPanel.tsx`): the local
//! servers the thread's terminals and agent started, each opening in the browser and, from its
//! hover button, stopping. The scanner polls only while the block is on screen, and the UI
//! repaints only when the list it shows changed.

use ochre_client::TopicWatch;
use ochre_core::ThreadId;
use ochre_i18n::{jsx, t};
use ochre_wire::port_scanner::{self, DiscoveredLocalServer, StopError};
use rune::{El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;
use ochre_wire::method;

/// T3's `SERVER_PAGE_COUNT`.
const PAGE: usize = 4;

/// What the block holds while it is on screen.
#[derive(Default)]
pub(crate) struct Servers {
    guard: Option<TopicWatch>,
    seen_seq: u64,
    for_thread: Option<ThreadId>,
    /// This thread's servers from the scanner's latest list.
    list: Vec<DiscoveredLocalServer>,
    /// Rows shown; 0 until the list outgrows a page.
    shown: usize,
    /// The server being stopped, so a second press does nothing.
    stopping: Option<(u32, u16)>,
    next_check: f64,
}

impl Servers {
    fn visible_count(&self) -> usize {
        self.shown.max(PAGE)
    }
}

fn key_of(server: &DiscoveredLocalServer) -> String {
    format!(
        "{}:{}",
        server
            .pid
            .map_or_else(|| "null".to_owned(), |p| p.to_string()),
        server.port
    )
}

/// T3's second line: who started it, then the process, joined with " · ".
fn detail_line(server: &DiscoveredLocalServer) -> String {
    let who = if server.terminal.is_none() {
        t!("Agent", context = "who started a dev server")
    } else {
        t!("Terminal", context = "who started a dev server")
    };
    [Some(who), server.process_name.clone()]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// A stop failure in the words the user reads.
fn stop_message(error: &StopError) -> String {
    match error {
        StopError::NotFound => t!("This server is no longer running."),
        StopError::SharedGroup => t!(
            "This server shares a process group with Ochre, an agent, or a terminal shell, so it can't be stopped on its own."
        ),
        StopError::Unsupported => {
            t!("Stopping servers is not supported on this environment's platform.")
        }
        StopError::SignalFailed => t!("The server's processes could not be signaled."),
    }
}

impl AppState {
    /// Retains the scanner while the block is on screen and takes each new list of this
    /// thread's servers; returns whether anything changed.
    pub(crate) fn servers_tick(&mut self, tx: &mut Tx) -> bool {
        let a = &self.settings.appearance;
        let thread_id = self.thread.as_ref().map(|t| t.summary.thread.id.clone());
        let visible = self.details_shown()
            && thread_id.is_some()
            && self.page_drawn().is_none()
            && crate::details_items::visible(a, "servers");
        if !visible {
            let held = &mut self.servers;
            if held.guard.is_none() && held.list.is_empty() {
                return false;
            }
            // Dropping the guard stops the polling; the next view starts clean, as T3's keyed
            // panel does per thread.
            let stopping = held.stopping;
            **held = Servers::default();
            held.stopping = stopping;
            return true;
        }
        let held = &mut self.servers;
        if held.for_thread != thread_id {
            held.for_thread = thread_id.clone();
            held.list.clear();
            held.shown = 0;
            held.seen_seq = u64::MAX;
        }
        if held.guard.is_none() {
            held.guard = Some(self.client.watch_topic(port_scanner::TOPIC));
            held.seen_seq = u64::MAX;
        }
        let seq = self.client.topic_arrivals(port_scanner::TOPIC);
        let mut changed = false;
        if seq != held.seen_seq {
            held.seen_seq = seq;
            let latest = self
                .client
                .topic_as::<port_scanner::Feed>(port_scanner::TOPIC)
                .map(|(_, feed)| feed.servers)
                .unwrap_or_default();
            let list: Vec<DiscoveredLocalServer> = thread_id
                .as_ref()
                .map(|id| {
                    latest
                        .iter()
                        .filter(|s| s.belongs_to(id))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if list != held.list {
                held.list = list;
                changed = true;
            }
        }
        let clock = self.clock;
        crate::app::wake_every(clock, &mut self.servers.next_check, 1.0, tx);
        changed
    }

    /// Opens a server in the Browser tab; Ctrl-click and middle click open the system browser,
    /// as T3's do.
    pub(crate) fn open_server(
        &mut self,
        server: &DiscoveredLocalServer,
        external: bool,
        tx: &mut Tx,
    ) {
        // Without web views nothing here reaches the machine's own ports.
        if !external && self.browser_thread().is_some() {
            self.open_in_browser_tab(&server.url, tx);
            return;
        }
        if let Err(error) = self.try_host_url(&server.url, tx) {
            self.toast(
                t!("Unable to open in browser"),
                Some(error),
                true,
                ochre_wire::source_control::Cta::None,
            );
        }
    }

    fn stop_server_now(&mut self, pid: u32, port: u16) {
        if self.servers.stopping.is_some() {
            return;
        }
        self.servers.stopping = Some((pid, port));
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<method::ServerStop>(port_scanner::StopParams { pid, port })
                .await
                .map(|_| ())
                .map_err(|error| match error {
                    ochre_client::ClientError::Wire(e) => {
                        StopError::from_code(&e.code).unwrap_or(StopError::SignalFailed)
                    }
                    _ => StopError::SignalFailed,
                });
            Incoming::ServerStopped(result)
        });
    }

    pub(crate) fn server_stopped(&mut self, result: Result<(), StopError>) {
        self.servers.stopping = None;
        if let Err(error) = result {
            self.toast(
                t!("Could not stop server"),
                Some(stop_message(&error)),
                true,
                ochre_wire::source_control::Cta::None,
            );
        }
        // The scanner already published the change; the next tick shows it.
        self.servers.seen_seq = u64::MAX;
    }
}

/// The block: none while no server of the thread runs.
pub(crate) fn block(state: &AppState, kit: &Kit) -> Option<El> {
    let held = &state.servers;
    if held.list.is_empty() {
        return None;
    }
    let shown = held.visible_count().min(held.list.len());
    let hidden = held.list.len() - shown;
    let mut section = crate::relationships_ui::section(
        kit,
        "thread-details-servers",
        t!(
            "Servers",
            context = "thread details section: running dev servers"
        ),
        None,
    );
    for server in &held.list[..shown] {
        section = section.child(server_row(server, held.stopping, kit));
    }
    if held.list.len() > PAGE {
        section = section.child(more_row(hidden, kit));
    }
    Some(
        col()
            .key("thread-details-servers-block")
            .w_full()
            .child(section),
    )
}

fn server_row(server: &DiscoveredLocalServer, stopping: Option<(u32, u16)>, kit: &Kit) -> El {
    let title = format!("localhost:{}", server.port);
    let detail = detail_line(server);
    let (open, middle) = (server.clone(), server.clone());
    let base = row()
        .key(format!("server-{}", key_of(server)))
        .role("button")
        .label(format!("{title} {detail}"))
        .help(t!(
            "Open in the browser panel. {externalClickLabel} for your browser.",
            externalClickLabel = "Ctrl-click"
        ))
        .focusable(true)
        .hover_group()
        .w_full()
        .h(44.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            let external = tx.mods().cmd;
            state.open_server(&open, external, tx);
        })
        .on_middle_press(move |state: &mut AppState, tx: &mut Tx| {
            state.open_server(&middle, true, tx);
        })
        .child(glyph(&icons::GLOBE, 16.0, kit.c.text_muted))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base.alpha(0.85))
                        .truncate(),
                )
                .child(
                    text(detail)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .truncate(),
                ),
        );
    let Some(pid) = server.pid else {
        return base;
    };
    let port = server.port;
    let busy = stopping.is_some();
    let this = stopping == Some((pid, port));
    base.child(
        el().key(format!("server-stop-{}", key_of(server)))
            .role("button")
            .label(t!("Stop localhost:{port}", port = port))
            .help(jsx!("Stop server"))
            .focusable(true)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(6.0)
            .hover(kit.c.danger.fg.alpha(0.12))
            .group_opacity(if this { 1.0 } else { 0.0 }, 1.0)
            .on_press(move |state: &mut AppState| {
                if !busy {
                    state.stop_server_now(pid, port);
                }
            })
            .child(glyph(
                &icons::STOP,
                14.0,
                if this {
                    kit.c.text_muted
                } else {
                    kit.c.danger.fg
                },
            )),
    )
}

/// T3's "Show N more" / "Show less" row.
fn more_row(hidden: usize, kit: &Kit) -> El {
    let label = if hidden > 0 {
        t!("Show {count} more", count = hidden.min(PAGE))
    } else {
        t!("Show less")
    };
    row()
        .key("thread-details-servers-more")
        .role("button")
        .label(label.clone())
        .focusable(true)
        .w_full()
        .h(tap(32.0))
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .on_press(move |state: &mut AppState| {
            let held = &mut state.servers;
            held.shown = if hidden > 0 {
                held.visible_count() + PAGE
            } else {
                PAGE
            };
        })
        .child(glyph(
            if hidden > 0 {
                &icons::CHEVRON_DOWN
            } else {
                &icons::CHEVRON_UP
            },
            16.0,
            kit.c.text_muted,
        ))
        .child(
            text(label)
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_wire::port_scanner::{AgentOwner, TerminalOwner};

    fn server(port: u16, terminal: bool, name: Option<&str>) -> DiscoveredLocalServer {
        let thread_id = ThreadId::from("t");
        DiscoveredLocalServer {
            host: "localhost".into(),
            port,
            url: format!("http://localhost:{port}"),
            process_name: name.map(str::to_owned),
            pid: Some(10),
            terminal: terminal.then(|| TerminalOwner {
                thread_id: thread_id.clone(),
                terminal_id: "term-1".into(),
            }),
            agent: (!terminal).then_some(AgentOwner { thread_id }),
        }
    }

    #[test]
    fn the_second_line_names_who_started_it_and_the_process() {
        assert_eq!(
            detail_line(&server(1, true, Some("node"))),
            "Terminal \u{b7} node"
        );
        assert_eq!(
            detail_line(&server(1, false, Some("python"))),
            "Agent \u{b7} python"
        );
        assert_eq!(detail_line(&server(1, false, None)), "Agent");
    }

    #[test]
    fn a_page_is_four_rows_and_grows_by_four() {
        let mut held = Servers::default();
        assert_eq!(held.visible_count(), 4);
        held.shown = 8;
        assert_eq!(held.visible_count(), 8);
    }

    #[test]
    fn stop_refusals_read_with_ochres_name() {
        assert_eq!(
            stop_message(&StopError::SharedGroup),
            StopError::SharedGroup.message()
        );
        assert_eq!(
            stop_message(&StopError::NotFound),
            StopError::NotFound.message()
        );
    }
}
