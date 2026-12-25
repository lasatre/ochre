//! The watch behind the modifier-pair shortcut. The X server reports every key as it is pressed
//! (XInput 2's raw events), whichever window has the keyboard, and nothing is grabbed. Keys that
//! a remote desktop or a test tool makes arrive the same way and count.

use std::sync::Arc;
use std::sync::mpsc::channel;

use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{ConnectionExt as _, Device, EventMask, XIEventMask};
use x11rb::protocol::xproto::{
    ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask as CoreMask, WindowClass,
};
use x11rb::rust_connection::RustConnection;

use super::Server;
use super::keyboard::Keymap;
use crate::chord::PairDetector;

type Callback = Arc<dyn Fn() + Send + Sync>;

pub(crate) struct Hook {
    connection: Arc<RustConnection>,
    /// A window nobody sees: a message to it wakes the thread, which then ends.
    mailbox: u32,
    thread: Option<std::thread::JoinHandle<()>>,
}

pub(crate) fn start(pair: (u32, u32), on_press: Callback) -> Result<Hook, String> {
    let failed = |what: &str| format!("Could not watch the keyboard: {what}");
    let server = Server::connect().ok_or_else(|| failed("no X server"))?;
    let connection = Arc::new(server.connection);
    let version = connection
        .xinput_xi_query_version(2, 2)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .ok_or_else(|| failed("the X server has no XInput 2"))?;
    // Before 2.1 a program that grabs the keyboard hides its keys.
    if (version.major_version, version.minor_version) < (2, 1) {
        return Err(failed("the X server's XInput is too old"));
    }
    let mailbox = connection
        .generate_id()
        .map_err(|e| failed(&e.to_string()))?;
    let made = connection.create_window(
        0,
        mailbox,
        server.root,
        -1,
        -1,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new(),
    );
    made.map_err(|e| failed(&e.to_string()))?;
    connection
        .xinput_xi_select_events(
            server.root,
            &[EventMask {
                deviceid: Device::ALL_MASTER.into(),
                mask: vec![XIEventMask::RAW_KEY_PRESS | XIEventMask::RAW_KEY_RELEASE],
            }],
        )
        .map_err(|e| failed(&e.to_string()))?
        .check()
        .map_err(|e| failed(&e.to_string()))?;
    let keymap = Keymap::read(&connection).ok_or_else(|| failed("no key names"))?;
    let watched = connection.clone();
    let (started, ready) = channel();
    let thread = std::thread::Builder::new()
        .name("ochre-keyboard-watch".into())
        .spawn(move || {
            let _ = started.send(());
            run(
                &watched,
                mailbox,
                keymap,
                PairDetector::new(pair),
                &on_press,
            );
        })
        .map_err(|e| failed(&e.to_string()))?;
    let _ = ready.recv();
    Ok(Hook {
        connection,
        mailbox,
        thread: Some(thread),
    })
}

fn run(
    connection: &RustConnection,
    mailbox: u32,
    mut keymap: Keymap,
    mut detector: PairDetector,
    on_press: &Callback,
) {
    // An error means that the server is gone, and the session with it.
    while let Ok(event) = connection.wait_for_event() {
        let (code, down) = match event {
            Event::XinputRawKeyPress(key) => (key.detail, true),
            Event::XinputRawKeyRelease(key) => (key.detail, false),
            Event::MappingNotify(_) => {
                if let Some(read) = Keymap::read(connection) {
                    keymap = read;
                }
                continue;
            }
            Event::ClientMessage(message) if message.window == mailbox => return,
            _ => continue,
        };
        if detector.key(keymap.modifier(code), down) {
            on_press();
        }
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        let wake = ClientMessageEvent::new(32, self.mailbox, x11rb::NONE + 1, [0u32; 5]);
        let _ = self
            .connection
            .send_event(false, self.mailbox, CoreMask::NO_EVENT, wake);
        let _ = self.connection.flush();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
