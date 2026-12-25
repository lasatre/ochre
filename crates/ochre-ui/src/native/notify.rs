//! The native outputs of a notice (ADR-033: they sit behind `Platform`): the sounds, T3's own
//! files (`apps/web/src/assets/*.mp3`, MIT), and the system's toast.

use crate::notify_ui::{Activation, SystemToast};
use crate::platform::Cue;
use ochre_wire::snapshot::Sound;

const COMPLETION_SOUND: &[u8] = include_bytes!("../../assets/sounds/notification-completion.mp3");
const INPUT_SOUND: &[u8] = include_bytes!("../../assets/sounds/notification-input.mp3");
const WHOOSH_SOUND: &[u8] = include_bytes!("../../assets/sounds/snap-shot-whoosh.mp3");
const CLICK_SOUND: &[u8] = include_bytes!("../../assets/sounds/snap-shot-click.mp3");

pub(crate) fn play(cue: Cue) {
    sound::play(cue);
}

/// What Ochre's toasts are together, so that a tag is only compared with their own.
const GROUP: &str = "ochre-threads";

/// Takes the toast of a thread that has been opened away.
pub(crate) fn close(tag: &str) {
    if cfg!(target_os = "linux") {
        let tag = tag.to_owned();
        in_turn(move || ochre_os::close_toast(&tag, GROUP));
    }
}

pub(crate) fn badge(count: usize) {
    if cfg!(target_os = "linux") {
        in_turn(move || ochre_os::set_badge(count));
    }
}

/// Runs work for the desktop off the UI thread, one after the other: a toast must not come up
/// after the call that closes it.
fn in_turn(work: impl FnOnce() + Send + 'static) {
    type Work = Box<dyn FnOnce() + Send>;
    static QUEUE: std::sync::OnceLock<std::sync::mpsc::Sender<Work>> = std::sync::OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (send, works) = std::sync::mpsc::channel::<Work>();
        let _ = std::thread::Builder::new()
            .name("ochre-toast".into())
            .spawn(move || works.into_iter().for_each(|work| work()));
        send
    });
    let _ = queue.send(Box::new(work));
}

/// The identity a toast comes from: Ochre's Start menu shortcut when the installer made it (it
/// carries the app's AppUserModelID), else PowerShell's, which Windows always knows.
#[cfg(windows)]
fn toast_app_id() -> &'static str {
    const POWERSHELL: &str =
        "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\WindowsPowerShell\\v1.0\\powershell.exe";
    let installed = std::env::var_os("APPDATA").is_some_and(|appdata| {
        std::path::Path::new(&appdata)
            .join(r"Microsoft\Windows\Start Menu\Programs\Ochre.lnk")
            .exists()
    });
    if installed {
        crate::APP_USER_MODEL_ID
    } else {
        POWERSHELL
    }
}

#[cfg(not(windows))]
fn toast_app_id() -> &'static str {
    ochre_os::APP_ID
}

/// Shown from its own thread: the system does its work there and the click comes back on a thread
/// of its own, which only sends a message to the UI loop. A thread's toasts share a tag, so a newer
/// one replaces the older in Notification Center instead of piling up (T3's `tag`).
pub(crate) fn toast(toast: SystemToast, activate: Activation) {
    in_turn(move || {
        let shown = ochre_os::show_toast(
            &ochre_os::Toast {
                app_id: toast_app_id().to_owned(),
                title: toast.title,
                body: toast.body,
                tag: toast.tag,
                group: GROUP.to_owned(),
                long: toast.long,
            },
            move |token| activate.fire_with(token),
        );
        if let Err(error) = shown {
            eprintln!("could not show a notification: {error}");
        }
    });
}

mod sound {
    use super::{CLICK_SOUND, COMPLETION_SOUND, Cue, INPUT_SOUND, Sound, WHOOSH_SOUND};
    use std::io::Cursor;
    use std::sync::OnceLock;
    use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
    use std::time::{Duration, Instant};

    /// A sound and the slot that coalesces bursts of it.
    type Slot = (&'static [u8], usize);

    /// Plays on a thread of its own: it owns the output device for the life of the app. Every
    /// cue keeps its own slot, so a burst of one coalesces without silencing another.
    pub(super) fn play(cue: Cue) {
        play_cue(match cue {
            Cue::Completion => (COMPLETION_SOUND, 0),
            Cue::Input => (INPUT_SOUND, 1),
            // A SnapShot's capture sound (T3's Whoosh or Click).
            Cue::SnapShot(Sound::SoftPop) => (WHOOSH_SOUND, 2),
            Cue::SnapShot(Sound::CameraShutter) => (CLICK_SOUND, 3),
        });
    }

    fn play_cue(cue: Slot) {
        static PLAYER: OnceLock<Sender<Slot>> = OnceLock::new();
        let sender = PLAYER.get_or_init(|| {
            let (sender, receiver) = channel::<Slot>();
            let _ = std::thread::Builder::new()
                .name("ochre-sound".into())
                .spawn(move || run(receiver));
            sender
        });
        let _ = sender.send(cue);
    }

    /// How long the speakers stay open after a sound. Linux desktops show a program that has them
    /// open as playing and keep the hardware awake for it, and a device that went away or came
    /// back is noticed by opening it again. Elsewhere they stay open.
    const RELEASE_AFTER: Option<Duration> = if cfg!(target_os = "linux") {
        Some(Duration::from_secs(10))
    } else {
        None
    };

    fn open() -> Option<rodio::MixerDeviceSink> {
        if !ochre_voice::capture::sound_reachable() {
            return None;
        }
        let mut speakers = rodio::DeviceSinkBuilder::open_default_sink().ok()?;
        speakers.log_on_drop(false);
        Some(speakers)
    }

    fn run(receiver: std::sync::mpsc::Receiver<Slot>) {
        let mut speakers = None;
        let mut playing_until: [Option<Instant>; 4] = [None; 4];
        let mut players: Vec<rodio::Player> = Vec::new();
        loop {
            let next = match RELEASE_AFTER.filter(|_| speakers.is_some()) {
                Some(after) => receiver.recv_timeout(after),
                None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let (bytes, slot) = match next {
                Ok(cue) => cue,
                Err(RecvTimeoutError::Timeout) => {
                    players.clear();
                    speakers = None;
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if speakers.is_none() {
                speakers = open();
            }
            let Some(device) = &speakers else {
                // A machine without speakers may get some, where asking again costs nothing.
                if RELEASE_AFTER.is_none() {
                    return;
                }
                continue;
            };
            players.retain(|p| !p.empty());
            // Same-sound bursts coalesce; every sound keeps its own slot.
            if playing_until[slot].is_some_and(|until| Instant::now() < until) {
                continue;
            }
            let Ok(source) = rodio::Decoder::new(Cursor::new(bytes)) else {
                continue;
            };
            let length = rodio::Source::total_duration(&source).unwrap_or(Duration::from_secs(1));
            let player = rodio::Player::connect_new(device.mixer());
            player.append(source);
            playing_until[slot] = Some(Instant::now() + length);
            players.push(player);
        }
    }
}
