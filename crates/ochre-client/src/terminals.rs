//! A client's copy of the terminals it follows. A host pushes a terminal's screen whole once and
//! then only the rows that changed; the copy applies them, and the window reads it when it
//! paints. Keys, resizes and scrolls go out through one ordered queue.

use crate::client::{Client, ClientError};
use crate::update::ClientUpdate;
use ochre_core::ThreadId;
use ochre_wire::{
    CellPoint, Screen, TerminalFrame, TerminalIdList, TerminalOpenParams, TerminalParams,
    TerminalScrollParams, TerminalSelectionParams, TerminalWriteParams, ThreadParams,
};
use ochre_wire::{Method, method};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// What the window knows of one terminal.
#[derive(Clone, Debug)]
pub struct TerminalState {
    pub screen: Arc<Screen>,
    pub title: String,
    /// `Some` once the shell has exited.
    pub exit_status: Option<i32>,
    /// Lines of scrollback above the screen.
    pub history: usize,
    /// Application cursor keys mode, for encoding arrow keys.
    pub app_cursor: bool,
}

/// Something typed or done to a terminal; they reach it in the order they were made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalInput {
    /// Typed text and escape sequences.
    Write(String),
    Resize {
        cols: u16,
        rows: u16,
    },
    /// Positive lines go up into scrollback.
    Scroll(i32),
    ScrollToBottom,
}

#[derive(Default)]
pub(crate) struct Terminals {
    by_terminal: Mutex<HashMap<(ThreadId, String), TerminalState>>,
}

impl Terminals {
    /// Every terminal this client holds a copy of.
    pub(crate) fn followed(&self) -> Vec<(ThreadId, String)> {
        self.by_terminal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    /// Takes a pushed frame in; `false` when it is a delta the copy cannot apply.
    pub(crate) fn take(&self, frame: &TerminalFrame) -> bool {
        let mut all = self.by_terminal.lock().unwrap_or_else(|e| e.into_inner());
        let key = (frame.thread_id.clone(), frame.terminal_id.clone());
        let screen = match all.get_mut(&key) {
            Some(held) => {
                let mut screen = Arc::unwrap_or_clone(held.screen.clone());
                if !screen.apply(frame) {
                    return false;
                }
                screen
            }
            None => match Screen::from_frame(frame) {
                Some(screen) => screen,
                None => return false,
            },
        };
        all.insert(
            key,
            TerminalState {
                screen: Arc::new(screen),
                title: frame.title.clone(),
                exit_status: frame.exit_status,
                history: frame.history,
                app_cursor: frame.app_cursor,
            },
        );
        true
    }
}

impl Client {
    /// The terminal as last pushed; `None` before the first screen arrives.
    pub fn terminal(&self, thread_id: &ThreadId, terminal_id: &str) -> Option<TerminalState> {
        self.inner
            .terminals
            .by_terminal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(thread_id.clone(), terminal_id.to_owned()))
            .cloned()
    }

    /// Drops the copy of a terminal that ended.
    pub fn terminal_forget(&self, thread_id: &ThreadId, terminal_id: &str) {
        self.inner
            .terminals
            .by_terminal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&(thread_id.clone(), terminal_id.to_owned()));
    }

    /// Starts the terminal (or finds the live one) and follows it: its screen arrives as
    /// [`ClientUpdate::Terminal`].
    pub async fn terminal_open(
        &self,
        thread_id: &ThreadId,
        terminal_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), ClientError> {
        self.call::<method::TerminalOpen>(TerminalOpenParams {
            thread_id: thread_id.clone(),
            terminal_id: terminal_id.to_owned(),
            cols,
            rows,
        })
        .await?;
        Ok(())
    }

    /// Follows a terminal that is already running (a login terminal, one an action started).
    pub fn terminal_attach(&self, thread_id: &ThreadId, terminal_id: &str) {
        let params = TerminalParams {
            thread_id: thread_id.clone(),
            terminal_id: terminal_id.to_owned(),
        };
        self.send_in_order(
            <method::TerminalAttach as Method>::NAME,
            serde_json::to_value(params).unwrap_or_default(),
            |_, _| {},
        );
    }

    /// Ends the shell, forgets its history and the copy.
    pub async fn terminal_close(
        &self,
        thread_id: &ThreadId,
        terminal_id: &str,
    ) -> Result<(), ClientError> {
        self.terminal_forget(thread_id, terminal_id);
        self.call::<method::TerminalClose>(TerminalParams {
            thread_id: thread_id.clone(),
            terminal_id: terminal_id.to_owned(),
        })
        .await?;
        Ok(())
    }

    /// The thread's running terminals.
    pub async fn terminal_ids(&self, thread_id: &ThreadId) -> Result<Vec<String>, ClientError> {
        let TerminalIdList { ids } = self
            .call::<method::TerminalIds>(ThreadParams {
                thread_id: thread_id.clone(),
            })
            .await?;
        Ok(ids)
    }

    /// Sends keys, a resize or a scroll to a terminal without waiting; they arrive in the order
    /// made. A refusal comes back as [`ClientUpdate::TerminalFailed`].
    pub fn terminal_input(&self, thread_id: &ThreadId, terminal_id: &str, input: TerminalInput) {
        let (thread_id, terminal_id) = (thread_id.clone(), terminal_id.to_owned());
        let (name, params) = match input {
            TerminalInput::Write(data) => (
                <method::TerminalWrite as Method>::NAME,
                serde_json::to_value(TerminalWriteParams {
                    thread_id,
                    terminal_id,
                    data,
                }),
            ),
            TerminalInput::Resize { cols, rows } => (
                <method::TerminalResize as Method>::NAME,
                serde_json::to_value(TerminalOpenParams {
                    thread_id,
                    terminal_id,
                    cols,
                    rows,
                }),
            ),
            TerminalInput::Scroll(lines) => (
                <method::TerminalScroll as Method>::NAME,
                serde_json::to_value(TerminalScrollParams {
                    thread_id,
                    terminal_id,
                    lines,
                }),
            ),
            TerminalInput::ScrollToBottom => (
                <method::TerminalScrollBottom as Method>::NAME,
                serde_json::to_value(TerminalParams {
                    thread_id,
                    terminal_id,
                }),
            ),
        };
        let Ok(params) = params else {
            return;
        };
        self.send_in_order(name, params, |client, error| {
            client
                .inner
                .announce(ClientUpdate::TerminalFailed(error.message()));
        });
    }

    /// The text between two points of the terminal's buffer, scrollback included.
    pub async fn terminal_selection_text(
        &self,
        thread_id: &ThreadId,
        terminal_id: &str,
        start: CellPoint,
        end: CellPoint,
    ) -> Result<String, ClientError> {
        let text = self
            .call::<method::TerminalSelectionText>(TerminalSelectionParams {
                thread_id: thread_id.clone(),
                terminal_id: terminal_id.to_owned(),
                start,
                end,
            })
            .await?;
        Ok(text.text)
    }

    /// A chat code block's "Run in terminal": the command, typed into the terminal.
    pub async fn run_chat_command(
        &self,
        thread_id: &ThreadId,
        terminal_id: &str,
        command: &str,
    ) -> Result<(), ClientError> {
        self.call::<method::RunChatCommand>(ochre_wire::ChatCommandParams {
            thread_id: thread_id.clone(),
            terminal_id: terminal_id.to_owned(),
            command: command.to_owned(),
        })
        .await?;
        Ok(())
    }
}
