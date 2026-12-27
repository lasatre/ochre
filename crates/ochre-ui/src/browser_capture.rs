//! The Browser toolbar's camera button: a screenshot, or with Shift a recording (T3's
//! `PreviewChromeRow` `onCapture` and `PreviewView.tsx` `handleCapture`). The work is the
//! engine's (`Ochre::preview_screenshot`, `preview_recording_start`, `preview_recording_stop`);
//! this is the button, and the toasts that say where the file went.

use std::collections::HashSet;

use ochre_core::ThreadId;
use ochre_i18n::t;
use ochre_wire::preview::{NavStatus, PreviewTab};
use ochre_wire::recording::Artifact;
use rune::{El, Tx, el};
use rune_kit::Kit;

use crate::app::{AppState, Incoming};
use crate::fanout::ToastAction;
use crate::icons;
use crate::machines::for_here;
use crate::view::glyph;

/// What the button changed, and the file it saved.
pub(crate) enum Done {
    Screenshot(Result<Artifact, String>),
    Started {
        tab: String,
        result: Result<String, String>,
    },
    Stopped {
        tab: String,
        result: Result<Artifact, String>,
    },
    /// A "Copied!" label goes back to its action's own two seconds on.
    Restore {
        toast: u64,
        action: ToastAction,
        label: String,
    },
}

#[derive(Default)]
pub(crate) struct Capture {
    /// Tabs with a capture in flight; a second press waits for it.
    busy: HashSet<String>,
    #[cfg(debug_assertions)]
    pub(crate) debug_started_at: Option<f64>,
    #[cfg(debug_assertions)]
    pub(crate) debug_stopped: bool,
}

/// T3's text for the file manager action on this system.
pub(crate) fn reveal_label() -> String {
    if cfg!(target_os = "macos") {
        t!("Reveal in Finder")
    } else if cfg!(windows) {
        t!("Reveal in File Explorer")
    } else {
        t!("Reveal in Files")
    }
}

/// The button that opens the system's own file dialog, named after its file manager.
pub(crate) fn system_picker_label() -> String {
    if cfg!(target_os = "macos") {
        t!("Open in Finder")
    } else if cfg!(target_os = "linux") {
        t!("Open in {editor}", editor = t!("Files"))
    } else {
        t!("Open in Explorer")
    }
}

fn why(error: String) -> Option<String> {
    Some(if error.trim().is_empty() {
        t!("An error occurred.")
    } else {
        error
    })
}

/// The toast's buttons: T3 puts "Copy image" first for a screenshot, the file manager first
/// for a recording.
pub(crate) fn saved_actions(
    path: &std::path::Path,
    screenshot: bool,
) -> Vec<(String, ToastAction)> {
    let path = path.to_owned();
    let reveal = (reveal_label(), ToastAction::Reveal(path.clone()));
    let copy_path = (
        t!("Copy path"),
        ToastAction::CopyPath(path.clone(), screenshot),
    );
    if screenshot {
        vec![
            (t!("Copy image"), ToastAction::CopyImage(path)),
            copy_path,
            reveal,
        ]
    } else {
        vec![reveal, copy_path]
    }
}

impl AppState {
    /// The button was pressed: Shift starts or ends a recording, anything else saves a
    /// screenshot (and a press while recording ends the recording, as T3's does).
    pub(crate) fn capture_press(&mut self, thread: ThreadId, tab: String, record: bool) {
        if !self.browser.tools.capture.busy.insert(tab.clone()) {
            return;
        }
        let recording = self.client.preview_recording_tabs(&thread).contains(&tab);
        let client = self.client.clone();
        self.spawn_message(async move {
            let params = ochre_wire::preview::TabParams {
                thread,
                tab: tab.clone(),
            };
            Incoming::BrowserCapture(if recording {
                let result = client
                    .call::<ochre_wire::method::PreviewRecordingStop>(
                        ochre_wire::recording::StopParams { tab: tab.clone() },
                    )
                    .await
                    .map_err(|e| e.message());
                Done::Stopped { tab, result }
            } else if record {
                let result = client
                    .call::<ochre_wire::method::PreviewRecordingStart>(params)
                    .await
                    .map(|started| started.since)
                    .map_err(|e| e.message());
                Done::Started { tab, result }
            } else {
                Done::Screenshot(
                    client
                        .call::<ochre_wire::method::PreviewScreenshot>(params)
                        .await
                        .map_err(|e| e.message()),
                )
            })
        });
    }

    pub(crate) fn capture_done(&mut self, done: Done) {
        use ochre_wire::source_control::Cta;
        match done {
            Done::Screenshot(result) => {
                self.browser.tools.capture.busy.clear();
                match result {
                    Ok(artifact) => {
                        self.toast_with(
                            t!("Screenshot saved"),
                            None,
                            false,
                            saved_actions(&artifact.path, true),
                        );
                    }
                    Err(error) => self.toast(
                        t!("Unable to capture screenshot"),
                        why(error),
                        true,
                        Cta::None,
                    ),
                }
            }
            Done::Started { tab, result } => {
                self.browser.tools.capture.busy.remove(&tab);
                if let Err(error) = result {
                    self.toast(t!("Unable to start recording"), why(error), true, Cta::None);
                }
            }
            Done::Stopped { tab, result } => {
                self.browser.tools.capture.busy.remove(&tab);
                match result {
                    Ok(artifact) => {
                        self.toast_with(
                            t!("Recording saved"),
                            None,
                            false,
                            saved_actions(&artifact.path, false),
                        );
                    }
                    Err(error) => {
                        self.toast(t!("Unable to stop recording"), why(error), true, Cta::None);
                    }
                }
            }
            Done::Restore {
                toast,
                action,
                label,
            } => self.set_toast_label(toast, &action, label),
        }
    }

    fn set_toast_label(&mut self, toast: u64, action: &ToastAction, label: String) {
        if let Some(entry) = self
            .toasts
            .iter_mut()
            .find(|t| t.id == toast)
            .and_then(|t| t.actions.iter_mut().find(|(_, a)| a == action))
        {
            entry.0 = label;
        }
    }

    /// A toast action that copied something says so for two seconds, as T3's do.
    fn mark_copied(&mut self, toast: u64, action: &ToastAction) {
        let Some(original) = self
            .toasts
            .iter()
            .find(|t| t.id == toast)
            .and_then(|t| t.actions.iter().find(|(_, a)| a == action))
            .map(|(label, _)| label.clone())
        else {
            return;
        };
        if original == t!("Copied!") {
            return;
        }
        self.set_toast_label(toast, action, t!("Copied!"));
        let action = action.clone();
        self.spawn_message(async move {
            crate::sleep::sleep(std::time::Duration::from_secs(2)).await;
            Incoming::BrowserCapture(Done::Restore {
                toast,
                action,
                label: original,
            })
        });
    }

    pub(crate) fn capture_toast_error(&mut self, title: String, error: String) {
        self.toast(
            title,
            why(error),
            true,
            ochre_wire::source_control::Cta::None,
        );
    }

    /// Runs a toast button of a saved screenshot or recording.
    pub(crate) fn run_capture_action(&mut self, action: &ToastAction, toast: u64, tx: &mut Tx) {
        match action {
            ToastAction::Reveal(path) => self.reveal_here(path, tx),
            ToastAction::CopyPath(path, screenshot) => {
                let screenshot = *screenshot;
                let action = action.clone();
                tx.copy_then(
                    path.display().to_string(),
                    for_here(
                        move |state: &mut AppState, result: Result<(), rune::CopyError>, _| {
                            match result {
                                Ok(()) => state.mark_copied(toast, &action),
                                Err(error) => state.capture_toast_error(
                                    if screenshot {
                                        t!("Unable to copy screenshot path")
                                    } else {
                                        t!("Unable to copy recording path")
                                    },
                                    error.to_string(),
                                ),
                            }
                        },
                    ),
                );
            }
            ToastAction::CopyImage(path) => {
                let action = action.clone();
                let image = self
                    .platform
                    .read(path)
                    .ok()
                    .and_then(rune::ClipboardImage::from_png);
                let Some(image) = image else {
                    self.capture_toast_error(
                        t!("Unable to copy screenshot"),
                        t!("An error occurred."),
                    );
                    return;
                };
                tx.copy_rich_then(
                    rune::ClipboardContent::new(String::new()).with_image(image),
                    for_here(
                        move |state: &mut AppState, result: Result<(), rune::CopyError>, _| {
                            match result {
                                Ok(()) => state.mark_copied(toast, &action),
                                Err(error) => state.capture_toast_error(
                                    t!("Unable to copy screenshot"),
                                    error.to_string(),
                                ),
                            }
                        },
                    ),
                );
            }
            _ => {}
        }
    }

    /// Whether the camera works on this tab: the page has rendered.
    fn capture_available(tab: &PreviewTab) -> bool {
        !matches!(tab.nav, NavStatus::Idle | NavStatus::LoadFailed { .. })
    }

    #[cfg(debug_assertions)]
    /// `OCHRE_DEBUG_BROWSER_CAPTURE=screenshot` or `record:<seconds>`: presses the camera once
    /// on the first page that loads (and again to end a recording), as a person would.
    pub(crate) fn debug_capture_tick(&mut self, tab: &str, tx: &mut Tx) {
        let Some(script) = self.platform.env("OCHRE_DEBUG_BROWSER_CAPTURE") else {
            return;
        };
        let now = self.clock;
        let Some(t) = self.browser.tab(tab).cloned() else {
            return;
        };
        let record = script
            .strip_prefix("record:")
            .and_then(|s| s.parse::<f64>().ok());
        let started = self.browser.tools.capture.debug_started_at;
        if started.is_none() {
            if Self::capture_available(&t)
                && matches!(t.nav, NavStatus::Success { .. })
                && self.browser.pages.get(tab).is_some_and(|p| p.visible.get())
            {
                self.browser.tools.capture.debug_started_at = Some(now);
                self.capture_press(t.thread_id.clone(), tab.to_owned(), record.is_some());
            }
        } else if let (Some(seconds), Some(at)) = (record, started)
            && !self.browser.tools.capture.debug_stopped
            && now >= at + seconds
        {
            self.browser.tools.capture.debug_stopped = true;
            self.capture_press(t.thread_id.clone(), tab.to_owned(), false);
        }
        if !self.browser.tools.capture.debug_stopped {
            tx.wake_at(now + 0.25);
        }
    }
}

/// T3's camera button: a ghost button, secondary with a red camera and a dot while recording.
/// T3's dot pulses; a pulse would repaint the window continuously, so Ochre's stays still.
pub(crate) fn camera_button(state: &AppState, tab: &PreviewTab, kit: &Kit) -> El {
    let recording = state
        .client
        .preview_recording_tabs(&tab.thread_id)
        .contains(&tab.tab_id);
    let enabled = recording || AppState::capture_available(tab);
    let label = if recording {
        t!("Stop recording")
    } else {
        t!("Capture screenshot")
    };
    let help = if recording {
        t!("Stop recording")
    } else {
        t!("Screenshot \u{b7} Shift-click to record")
    };
    let (thread, id) = (tab.thread_id.clone(), tab.tab_id.clone());
    let button = el()
        .key("browser-capture")
        .role("button")
        .label(label)
        .help(help)
        .size(24.0, 24.0)
        .center()
        .radius(kit.radius.md)
        .child(glyph(
            &icons::CAMERA,
            14.0,
            if recording {
                kit.c.danger.fg
            } else if enabled {
                kit.c.icon_muted
            } else {
                kit.c.icon_faint
            },
        ));
    let button = if recording {
        button
            .fill(kit.c.hover)
            .child(el().size(6.0, 6.0).radius(3.0).fill(kit.c.danger.fg).pin(
                None,
                Some(2.0),
                Some(2.0),
                None,
            ))
    } else {
        button
    };
    if enabled {
        button.focusable(true).hover(kit.c.hover).on_press_tx(
            move |state: &mut AppState, tx: &mut Tx| {
                let shift = tx.mods().shift;
                state.capture_press(thread.clone(), id.clone(), shift);
            },
        )
    } else {
        button.opacity(0.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_screenshots_toast_copies_the_image_first_and_a_recordings_reveals_first() {
        let path = std::path::Path::new("shot.png");
        let shot = saved_actions(path, true);
        assert_eq!(
            shot.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
            ["Copy image", "Copy path", &reveal_label()]
        );
        assert_eq!(shot[0].1, ToastAction::CopyImage(path.to_owned()));
        let video = saved_actions(path, false);
        assert_eq!(
            video.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>(),
            [reveal_label().as_str(), "Copy path"]
        );
        assert_eq!(video[1].1, ToastAction::CopyPath(path.to_owned(), false));
    }

    #[test]
    fn an_empty_error_says_what_t3_says() {
        assert_eq!(why(String::new()).as_deref(), Some("An error occurred."));
        assert_eq!(why("boom".into()).as_deref(), Some("boom"));
    }
}
