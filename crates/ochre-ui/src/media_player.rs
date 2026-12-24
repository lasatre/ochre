//! Video and audio in replies: T3's `MediaVideoPlayer` and its audio chip, on rune's player,
//! which decodes with what the system has. It plays files beside this window; where the host is
//! elsewhere (a browser page), or for an address on the web, a card opens the file instead.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use ochre_i18n::t;
use ochre_wire::media::MediaKind;
use rune::{Color, El, Key, MediaSource, Player, PlayerState, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Kit, Slider};

use crate::app::AppState;
use crate::chat_media::Media;
use crate::icons;
use crate::view::glyph;

/// Players kept beside the ones drawn: scrolling back finds a clip where it was left.
const KEPT: usize = 6;
/// A clip not drawn for this long while the window was is out of sight and pauses (T3 pauses
/// what leaves the page).
const OUT_OF_SIGHT: f64 = 1.0;

struct Slot {
    player: Player,
    drawn: f64,
    seen: Option<(PlayerState, u64)>,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<String, Slot>,
    /// The window's clock at the last build and the last tick.
    now: f64,
    built: f64,
    next_tick: f64,
    /// The video that fills the window.
    open: Option<Media>,
}

#[derive(Clone, Default)]
pub(crate) struct Players(Rc<RefCell<Inner>>);

impl Players {
    /// The player of the file at `path`, made the first time it is drawn.
    fn get(&self, path: &str, kind: MediaKind, wake: &rune::Waker) -> Player {
        let mut inner = self.0.borrow_mut();
        let now = inner.now;
        if let Some(slot) = inner.slots.get_mut(path) {
            slot.drawn = now;
            return slot.player.clone();
        }
        let idle = inner
            .slots
            .iter()
            .filter(|(_, slot)| !slot.player.is_playing() && slot.drawn + OUT_OF_SIGHT < now)
            .min_by(|a, b| a.1.drawn.total_cmp(&b.1.drawn))
            .map(|(path, _)| path.clone());
        if inner.slots.len() >= KEPT
            && let Some(idle) = idle
        {
            inner.slots.remove(&idle);
        }
        let source = MediaSource::File(path.into());
        let player = if kind == MediaKind::Audio {
            Player::audio(source)
        } else {
            let player = Player::new(source);
            player.set_muted(false);
            player
        };
        player.set_waker(wake.clone());
        player.preload();
        inner.slots.insert(
            path.to_owned(),
            Slot {
                player: player.clone(),
                drawn: now,
                seen: None,
            },
        );
        player
    }
}

#[cfg(test)]
impl Players {
    pub(crate) fn shows_video(&self) -> bool {
        self.0.borrow().open.is_some()
    }
}

fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn toggle(player: &Player) {
    if player.is_playing() {
        player.pause();
    } else {
        player.play();
    }
}

impl AppState {
    /// Follows what plays: the times move on, and a clip that left the window pauses.
    pub(crate) fn players_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let mut inner = self.players.0.borrow_mut();
        let Inner {
            slots,
            now,
            built,
            next_tick,
            ..
        } = &mut *inner;
        *now = clock;
        let (mut changed, mut busy) = (false, false);
        for slot in slots.values_mut() {
            let state = slot.player.state();
            if slot.player.is_playing() && *built > slot.drawn + OUT_OF_SIGHT {
                slot.player.pause();
            }
            busy |= slot.player.is_playing() || slot.player.is_seeking();
            let seen = Some((state, (slot.player.time() * 4.0) as u64));
            changed |= slot.seen != seen;
            slot.seen = seen;
        }
        if busy {
            crate::app::wake_every(clock, next_tick, 0.25, tx);
        }
        changed
    }

    /// T3's full-screen view for a video.
    pub(crate) fn open_video(&mut self, media: Media, tx: &mut Tx) {
        self.players.0.borrow_mut().open = Some(media);
        tx.focus_when_shown("video-dialog", true);
    }
}

/// The bar under a picture: play, the time, where it is, and sound.
fn controls(player: &Player, key: &str, name: &str, seek_width: f32, kit: &Kit) -> El {
    let playing = player.is_playing();
    let total = player.duration().unwrap_or(0.0).max(0.0);
    let time = player.time().clamp(0.0, total.max(0.0));
    let button = |icon: &'static rune::Icon, label: String, act: Rc<dyn Fn(&Player)>| {
        let player = player.clone();
        el().role("button")
            .label(label.clone())
            .help(label)
            .focusable(true)
            .size(28.0, 28.0)
            .center()
            .radius(kit.radius.md)
            .hover(Color::WHITE.alpha(0.15))
            .on_press(move |_: &mut AppState| act(&player))
            .child(glyph(icon, 14.0, Color::WHITE))
    };
    let seek = player.clone();
    row()
        .w_full()
        .h(36.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .fill(Color::BLACK)
        .child(button(
            if playing { &icons::PAUSE } else { &icons::PLAY },
            if playing {
                t!("Pause {name}", name = name)
            } else {
                t!("Play {name}", name = name)
            },
            Rc::new(toggle),
        ))
        .child(
            text(format!("{} / {}", clock(time), clock(total)))
                .font(kit.ty.small)
                .color(Color::WHITE.alpha(0.8)),
        )
        .child(
            el().grow(1.0).shrink().min_w(0.0).child(
                Slider::new(format!("{key}-seek"), time as f32)
                    .range(0.0..=(total as f32).max(0.01))
                    .label(t!("Playback position"))
                    .hide_label()
                    .width(seek_width.max(48.0))
                    .on_change(move |_: &mut AppState, to, _| seek.seek(f64::from(to)))
                    // The bar is black in either look.
                    .build(&Kit::neutral(true)),
            ),
        )
        .child(button(
            if player.muted() {
                &icons::VOLUME_X
            } else {
                &icons::VOLUME_2
            },
            if player.muted() {
                t!("Unmute")
            } else {
                t!("Mute")
            },
            Rc::new(|player: &Player| player.set_muted(!player.muted())),
        ))
}

/// The picture with its big play button, in a 16:9 box as T3's.
fn screen(player: &Player, name: &str) -> El {
    let playing = player.is_playing();
    let press = player.clone();
    el().w_full()
        .aspect_ratio(16.0 / 9.0)
        .center()
        .fill(Color::BLACK)
        .video(player, SurfaceFit::Fit)
        .role("button")
        .label(if playing {
            t!("Pause {name}", name = name)
        } else {
            t!("Play {name}", name = name)
        })
        .on_press(move |_: &mut AppState| toggle(&press))
        .children((!playing).then(|| {
            el().size(44.0, 44.0)
                .center()
                .radius(22.0)
                .fill(Color::BLACK.alpha(0.5))
                .child(glyph(&icons::PLAY, 18.0, Color::WHITE))
        }))
}

/// A video in a reply, or what stands for one that cannot play here.
pub(crate) fn video(
    players: &Players,
    wake: &rune::Waker,
    media: &Media,
    path: Option<&str>,
    width: f32,
    kit: &Kit,
) -> El {
    let Some(path) = path else {
        return card(media, None, kit);
    };
    let player = players.get(path, MediaKind::Video, wake);
    if let PlayerState::Failed(_) = player.state() {
        return card(media, Some(t!("Video unavailable")), kit);
    }
    let name = media.name();
    let key = media.key();
    let opened = media.clone();
    col()
        .key(key.clone())
        .w_full()
        .max_w(width)
        .radius(kit.radius.lg)
        .clip_rounded(kit.radius.lg)
        .child(screen(&player, &name))
        .child(
            row()
                .w_full()
                .child(el().grow(1.0).shrink().min_w(0.0).child(controls(
                    &player,
                    &key,
                    &name,
                    width - 220.0,
                    kit,
                )))
                .child(
                    el().role("button")
                        .label(t!("Preview {name}", name = name.as_str()))
                        .help(t!("Preview {name}", name = name.as_str()))
                        .focusable(true)
                        .size(36.0, 36.0)
                        .center()
                        .fill(Color::BLACK)
                        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                            state.open_video(opened.clone(), tx)
                        })
                        .child(glyph(&icons::MAXIMIZE, 14.0, Color::WHITE)),
                ),
        )
}

/// T3's audio chip: play, the name, and how far it is as the chip's fill.
pub(crate) fn audio(
    players: &Players,
    wake: &rune::Waker,
    media: &Media,
    path: Option<&str>,
    kit: &Kit,
) -> El {
    let Some(path) = path else {
        return card(media, None, kit);
    };
    let player = players.get(path, MediaKind::Audio, wake);
    let state = player.state();
    if let PlayerState::Failed(_) = state {
        return card(media, Some(t!("Audio unavailable")), kit);
    }
    let name = media.name();
    let playing = player.is_playing();
    let total = player.duration().unwrap_or(0.0);
    let done = if total > 0.0 {
        (player.time() / total).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let label = if playing {
        t!("Pause {name}", name = name.as_str())
    } else {
        t!("Play {name}", name = name.as_str())
    };
    let time = (total > 0.0).then(|| {
        text(clock((total - player.time()).max(0.0)))
            .font(kit.ty.small)
            .color(kit.c.text_muted)
    });
    el().key(media.key())
        .w_fit()
        .radius(kit.radius.md)
        .clip_rounded(kit.radius.md)
        .fill(kit.c.info.fg.alpha(0.1))
        .role("button")
        .label(label)
        .help(media.address())
        .focusable(true)
        .on_press(move |_: &mut AppState| toggle(&player))
        .child(
            el().absolute(0.0, 0.0)
                .w_frac(done)
                .h_full()
                .fill(kit.c.info.fg.alpha(0.17)),
        )
        .child(
            row()
                .h(26.0)
                .px(8.0)
                .gap(6.0)
                .center_y()
                .child(glyph(
                    if playing { &icons::PAUSE } else { &icons::PLAY },
                    12.0,
                    kit.c.info.fg,
                ))
                .child(
                    text(name)
                        .font(kit.ty.ui)
                        .color(kit.c.text_base)
                        .max_w(288.0)
                        .truncate(),
                )
                .children(time),
        )
}

/// A file that does not play here: its name, and a press that opens or saves it.
fn card(media: &Media, trouble: Option<String>, kit: &Kit) -> El {
    let name = media.name();
    let opened = media.clone();
    let failed = trouble.is_some();
    let label = match trouble {
        Some(trouble) => format!("{trouble} \u{b7} {name}"),
        None => name.clone(),
    };
    row()
        .key(media.key())
        .w_fit()
        .h(32.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_base)
        .fill(kit.c.layer_01)
        .hover(kit.c.hover)
        .role("button")
        .label(t!("Open {name}", name = name.as_str()))
        .help(media.address())
        .focusable(true)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| state.open_media_file(&opened, tx))
        .child(glyph(
            if failed { &icons::ALERT } else { &icons::PLAY },
            14.0,
            kit.c.icon_muted,
        ))
        .child(
            text(label)
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .max_w(360.0)
                .truncate(),
        )
}

/// The video that fills the window, over a dark page as the picture lightbox.
pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let open = {
        let mut inner = state.players.0.borrow_mut();
        inner.built = inner.now;
        inner.open.clone()
    };
    let Some(media) = open else {
        return;
    };
    let close = |state: &mut AppState| state.players.0.borrow_mut().open = None;
    let name = media.name();
    let layout = state.phone.layout.get();
    // The whole picture fits above its bar and below the close button.
    let width = (layout.width - 48.0)
        .min((layout.height - 200.0) * 16.0 / 9.0)
        .clamp(160.0, 1280.0);
    let shown = match state.local_path(&media.asset) {
        Some(path) => {
            let player = state
                .players
                .get(&path.to_string_lossy(), MediaKind::Video, &state.wake);
            match player.state() {
                PlayerState::Failed(_) => card(&media, Some(t!("Video unavailable")), kit),
                _ => col()
                    .w_full()
                    .max_w(width)
                    .child(screen(&player, &name))
                    .child(controls(&player, "video-dialog", &name, width - 184.0, kit)),
            }
        }
        None => card(&media, None, kit),
    };
    overlays.push(
        col()
            .key("video-dialog")
            .role("dialog")
            .label(t!("Preview {name}", name = name.as_str()))
            .focusable(true)
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(24.0)
            .pt(crate::frame::below(24.0))
            .gap(8.0)
            .center()
            .fill(Color::BLACK.alpha(0.85))
            .on_key(move |state: &mut AppState, event, _| {
                let escape = event.key == Key::Escape;
                if escape {
                    close(state);
                }
                escape
            })
            .child(
                row().w_full().child(el().grow(1.0)).child(
                    el().role("button")
                        .label(t!("Close"))
                        .key("video-dialog-close")
                        .size(crate::layout::tap(32.0), crate::layout::tap(32.0))
                        .center()
                        .radius(16.0)
                        .fill(Color::BLACK.alpha(0.65))
                        .border(1.0, Color::WHITE.alpha(0.2))
                        .on_press(close)
                        .child(glyph(&icons::CLOSE, 16.0, Color::WHITE)),
                ),
            )
            .child(col().w_full().grow(1.0).min_h(0.0).center().child(shown))
            .child(text(name).font(kit.ty.small).color(Color::WHITE.alpha(0.8))),
    );
}
