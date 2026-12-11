//! What a recording draws over the page: the mouse press ring, the pressed-key badge and the
//! person's cursor (T3's `recordingCompositor.ts` `RecordingDecorations` and `RecordingCursor.ts`;
//! the agent's own cursor is drawn into the page by its input, so frames already carry it).
//! Positions arrive in the page's CSS pixels with the viewport size they were measured in, so
//! they land right on a frame of any resolution.

use std::sync::OnceLock;

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform,
};

/// The ring fades over this long after the button is released (T3's 600 ms).
const RING_FADE_MS: f64 = 600.0;
/// A pressed key stays on screen this long once released (T3's 900 ms).
const KEY_SHOW_MS: f64 = 900.0;
/// The person's cursor yields to the agent's this long after the agent moved (T3's 700 ms).
const AGENT_ACTIVE_MS: f64 = 700.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Move,
    Down,
    Up,
    Click,
}

/// One thing the page (or the agent's own input) told the recording.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// Drop the ring and the badge (the page lost the pointer or focus).
    Clear,
    /// A key went down (`held`) or came up; no label means a field that must not be shown.
    Key {
        label: Option<String>,
        held: bool,
        width: f64,
    },
    /// A mouse button action.
    Pointer {
        phase: Phase,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    /// The pointer moved: a person's, or the agent's.
    Cursor {
        agent: bool,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
}

#[derive(Clone, Copy)]
struct Ring {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    held: bool,
    released_at: Option<f64>,
}

#[derive(Clone)]
struct Key {
    label: String,
    width: f64,
    expires_at: Option<f64>,
}

#[derive(Clone, Copy)]
struct Spot {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Controller {
    None,
    Human,
    Agent,
}

/// Where in the frame the page's picture sits (a source of another size is letterboxed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Content {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

pub struct Decorations {
    show_keys: bool,
    show_mouse: bool,
    primary: [u8; 3],
    ring: Option<Ring>,
    key: Option<Key>,
    human: Option<Spot>,
    agent_at: Option<f64>,
    controller: Controller,
    pointer_held: bool,
}

impl Decorations {
    pub fn new(show_keys: bool, show_mouse: bool) -> Self {
        Self {
            show_keys,
            show_mouse,
            primary: super::theme().0,
            ring: None,
            key: None,
            human: None,
            agent_at: None,
            controller: Controller::None,
            pointer_held: false,
        }
    }

    pub fn primary(&self) -> [u8; 3] {
        self.primary
    }

    pub fn apply(&mut self, input: &Input, now: f64) {
        match input {
            Input::Clear => {
                self.ring = None;
                self.key = None;
                self.human = None;
                self.pointer_held = false;
            }
            Input::Key { label, held, width } if self.show_keys => {
                self.key = label.as_ref().map(|label| Key {
                    label: label.clone(),
                    width: *width,
                    expires_at: (!held).then_some(now + KEY_SHOW_MS),
                });
            }
            Input::Pointer {
                phase,
                x,
                y,
                width,
                height,
            } if self.show_mouse => {
                let (x, y, width, height) = (*x, *y, *width, *height);
                match phase {
                    Phase::Down | Phase::Click => {
                        self.ring = Some(Ring {
                            x,
                            y,
                            width,
                            height,
                            held: *phase == Phase::Down,
                            released_at: (*phase == Phase::Click).then_some(now),
                        });
                    }
                    Phase::Move | Phase::Up => {
                        if self.ring.is_some_and(|r| r.held) {
                            self.ring = Some(Ring {
                                x,
                                y,
                                width,
                                height,
                                held: *phase != Phase::Up,
                                released_at: (*phase == Phase::Up).then_some(now),
                            });
                        }
                    }
                }
            }
            Input::Cursor {
                agent,
                x,
                y,
                width,
                height,
            } => {
                let spot = Spot {
                    x: *x,
                    y: *y,
                    width: *width,
                    height: *height,
                };
                if *agent {
                    self.agent_at = Some(now);
                    self.controller = Controller::Agent;
                } else if self.controller != Controller::Agent
                    || self.agent_at.is_none_or(|at| now - at > AGENT_ACTIVE_MS)
                {
                    self.human = Some(spot);
                    self.controller = Controller::Human;
                }
            }
            _ => {}
        }
    }

    /// Whether what is drawn changes with time right now (a fading ring, a key about to go).
    pub fn animating(&self, now: f64) -> bool {
        let ring = self
            .ring
            .and_then(|r| r.released_at)
            .is_some_and(|at| now < at + RING_FADE_MS);
        let key = self
            .key
            .as_ref()
            .and_then(|k| k.expires_at)
            .is_some_and(|at| now < at);
        ring || key
    }

    /// Whether anything would be drawn at `now`.
    pub fn visible(&self, now: f64) -> bool {
        self.ring_visible(now)
            || self.key_visible(now)
            || self.human.is_some() && self.controller == Controller::Human
    }

    fn ring_visible(&self, now: f64) -> bool {
        self.ring
            .is_some_and(|r| r.held || r.released_at.is_some_and(|at| now < at + RING_FADE_MS))
    }

    fn key_visible(&self, now: f64) -> bool {
        self.key
            .as_ref()
            .is_some_and(|k| k.expires_at.is_none_or(|at| now < at))
    }

    /// Draws everything onto `pixmap` over the page's picture at `content`.
    pub fn draw(&self, pixmap: &mut Pixmap, content: Content, now: f64) {
        if self.ring_visible(now)
            && let Some(ring) = self.ring
        {
            self.draw_ring(pixmap, content, &ring, now);
        }
        if let Some(key) = self.key.as_ref().filter(|_| self.key_visible(now)) {
            draw_key(pixmap, content, key, self.ring.map(|r| r.width));
        }
        if let (Some(spot), Controller::Human) = (self.human, self.controller) {
            draw_cursor(pixmap, content, spot);
        }
    }

    fn draw_ring(&self, pixmap: &mut Pixmap, content: Content, ring: &Ring, now: f64) {
        let progress = ring
            .released_at
            .map_or(0.0, |at| ((now - at) / RING_FADE_MS).clamp(0.0, 1.0));
        let opacity = (0.9 * (1.0 - progress)) as f32;
        let scale = content.width / ring.width as f32;
        let (cx, cy) = (
            content.left + ring.x as f32 * content.width / ring.width as f32,
            content.top + ring.y as f32 * content.height / ring.height as f32,
        );
        let grow = 1.0 + progress as f32 * 0.5;
        let (rx, ry) = (
            20.0 * content.width / ring.width as f32 * grow,
            20.0 * content.height / ring.height as f32 * grow,
        );
        let Some(oval) =
            Rect::from_xywh(cx - rx, cy - ry, rx * 2.0, ry * 2.0).and_then(PathBuilder::from_oval)
        else {
            return;
        };
        let [r, g, b] = self.primary;
        let mut fill = Paint::default();
        fill.set_color_rgba8(r, g, b, (opacity * 0.15 * 255.0) as u8);
        pixmap.fill_path(&oval, &fill, FillRule::Winding, Transform::identity(), None);
        let mut line = Paint::default();
        line.set_color_rgba8(r, g, b, (opacity * 255.0) as u8);
        let stroke = Stroke {
            width: 2.0 * scale,
            ..Stroke::default()
        };
        pixmap.stroke_path(&oval, &line, &stroke, Transform::identity(), None);
    }
}

fn font() -> Option<&'static FontVec> {
    static FONT: OnceLock<Option<FontVec>> = OnceLock::new();
    FONT.get_or_init(|| {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        let fonts = std::path::Path::new(&root).join("Fonts");
        ["segoeui.ttf", "arial.ttf", "tahoma.ttf"]
            .iter()
            .find_map(|name| std::fs::read(fonts.join(name)).ok())
            .or_else(|| {
                [
                    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                    "/System/Library/Fonts/Supplemental/Arial.ttf",
                ]
                .iter()
                .find_map(|p| std::fs::read(p).ok())
            })
            .and_then(|bytes| FontVec::try_from_vec(bytes).ok())
    })
    .as_ref()
}

fn text_width(font: &FontVec, size: f32, text: &str) -> f32 {
    let scaled = font.as_scaled(PxScale::from(size));
    text.chars()
        .map(|c| scaled.h_advance(scaled.glyph_id(c)))
        .sum()
}

/// Draws `text` white, centred on (`cx`, `cy`), squeezed to `max_width` if longer.
fn draw_text(pixmap: &mut Pixmap, text: &str, cx: f32, cy: f32, size: f32, max_width: f32) {
    let Some(font) = font() else {
        return;
    };
    let natural = text_width(font, size, text);
    let squeeze = if natural > max_width && natural > 0.0 {
        max_width / natural
    } else {
        1.0
    };
    let scale = PxScale {
        x: size * squeeze,
        y: size,
    };
    let scaled = font.as_scaled(scale);
    let mut x = cx - natural * squeeze / 2.0;
    let baseline = cy + (scaled.ascent() + scaled.descent()) / 2.0;
    let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
    let data = pixmap.data_mut();
    for c in text.chars() {
        let id = scaled.glyph_id(c);
        let glyph = id.with_scale_and_position(scale, ab_glyph::point(x, baseline));
        if let Some(outline) = font.outline_glyph(glyph) {
            let bounds = outline.px_bounds();
            outline.draw(|gx, gy, coverage| {
                let (px, py) = (
                    bounds.min.x as i32 + gx as i32,
                    bounds.min.y as i32 + gy as i32,
                );
                if px < 0 || py < 0 || px >= w || py >= h {
                    return;
                }
                let at = (py as usize * w as usize + px as usize) * 4;
                let a = coverage.clamp(0.0, 1.0);
                for channel in &mut data[at..at + 3] {
                    *channel = (f32::from(*channel) * (1.0 - a) + 255.0 * a) as u8;
                }
            });
        }
        x += scaled.h_advance(id) * squeeze;
    }
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.quad_to(x + w, y, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.quad_to(x + w, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.quad_to(x, y + h, x, y + h - r);
    p.line_to(x, y + r);
    p.quad_to(x, y, x + r, y);
    p.close();
    p.finish()
}

/// The bounds of the badge a key label gets, in frame pixels: left, top, width, height.
pub fn key_badge_rect(content: Content, label_width: f32, scale: f32) -> (f32, f32, f32, f32) {
    let width = (content.width - 32.0 * scale).min(label_width + 36.0 * scale);
    let height = 54.0 * scale;
    let left = content.left + (content.width - width) / 2.0;
    let top = content.top + content.height - 24.0 * scale - height;
    (left, top, width, height)
}

fn draw_key(pixmap: &mut Pixmap, content: Content, key: &Key, ring_width: Option<f64>) {
    let reference = if key.width > 0.0 {
        key.width
    } else {
        ring_width.unwrap_or(1280.0)
    };
    let scale = content.width / reference as f32;
    let size = 26.0 * scale;
    let label_width = font().map_or(0.0, |f| text_width(f, size, &key.label));
    let (left, top, width, height) = key_badge_rect(content, label_width, scale);
    let Some(badge) = rounded_rect(left, top, width, height, 14.0 * scale) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(32, 32, 34, 219));
    pixmap.fill_path(
        &badge,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    draw_text(
        pixmap,
        &key.label,
        left + width / 2.0,
        top + height / 2.0,
        size,
        width - 24.0 * scale,
    );
}

/// The person's arrow: T3's 16 by 24 black arrow with a white edge, tip at the origin.
fn human_arrow() -> Option<Path> {
    let mut p = PathBuilder::new();
    for (i, (x, y)) in [
        (0.0, 0.0),
        (0.0, 18.0),
        (4.0, 14.0),
        (8.0, 22.0),
        (11.0, 20.5),
        (7.0, 12.5),
        (14.0, 12.5),
    ]
    .into_iter()
    .enumerate()
    {
        if i == 0 {
            p.move_to(x, y);
        } else {
            p.line_to(x, y);
        }
    }
    p.close();
    p.finish()
}

fn draw_cursor(pixmap: &mut Pixmap, content: Content, spot: Spot) {
    let Some(path) = human_arrow() else {
        return;
    };
    let scale = content.width / spot.width as f32;
    let at = Transform::from_translate(
        content.left + spot.x as f32 * content.width / spot.width as f32,
        content.top + spot.y as f32 * content.height / spot.height as f32,
    )
    .pre_scale(scale, scale);
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    pixmap.fill_path(&path, &paint, FillRule::Winding, at, None);
    let mut line = Paint::default();
    line.set_color_rgba8(255, 255, 255, 255);
    let stroke = Stroke {
        width: 1.5,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &line, &stroke, at, None);
}

/// A key press as the page reports it.
pub struct KeyPress<'a> {
    pub key: &'a str,
    pub meta: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

/// T3's `recordingKeyLabel` (`Ctrl + Shift + K`); none for keys that name nothing.
pub fn key_label(press: &KeyPress<'_>) -> Option<String> {
    if ["Dead", "Process", "Unidentified", ""].contains(&press.key) {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for (on, name) in [
        (press.ctrl || press.key == "Control", "Ctrl"),
        (press.alt || press.key == "Alt", "Alt"),
        (press.shift || press.key == "Shift", "Shift"),
        (press.meta || press.key == "Meta", "Win"),
    ] {
        if on {
            parts.push(name.to_owned());
        }
    }
    if !["Control", "Alt", "Shift", "Meta"].contains(&press.key) {
        parts.push(
            match press.key {
                "Enter" => "\u{21b5}",
                "Tab" => "\u{21e5}",
                "Backspace" => "\u{232b}",
                "Delete" => "\u{2326}",
                "Escape" => "Esc",
                "ArrowUp" => "\u{2191}",
                "ArrowDown" => "\u{2193}",
                "ArrowLeft" => "\u{2190}",
                "ArrowRight" => "\u{2192}",
                " " | "Space" => "Space",
                other if other.chars().count() == 1 => {
                    return Some(join_label(parts, other.to_uppercase()));
                }
                other => other,
            }
            .to_owned(),
        );
    }
    Some(parts.join(" + "))
}

fn join_label(mut parts: Vec<String>, last: String) -> String {
    parts.push(last);
    parts.join(" + ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32) -> Pixmap {
        let mut pixmap = Pixmap::new(w, h).expect("pixmap");
        pixmap.fill(Color::WHITE);
        pixmap
    }

    fn whole(w: u32, h: u32) -> Content {
        Content {
            left: 0.0,
            top: 0.0,
            width: w as f32,
            height: h as f32,
        }
    }

    /// The bounding box of the pixels that are not white, and how many there are.
    fn changed(pixmap: &Pixmap) -> Option<(u32, u32, u32, u32, usize)> {
        let w = pixmap.width();
        let (mut x0, mut y0, mut x1, mut y1, mut n) = (u32::MAX, u32::MAX, 0, 0, 0usize);
        for (i, px) in pixmap.data().as_chunks::<4>().0.iter().enumerate() {
            if *px != [255, 255, 255, 255] {
                let (x, y) = (i as u32 % w, i as u32 / w);
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                n += 1;
            }
        }
        (n > 0).then_some((x0, y0, x1, y1, n))
    }

    #[test]
    fn a_held_press_draws_a_ring_centred_on_the_pointer_scaled_to_the_frame() {
        let mut d = Decorations::new(false, true);
        // The page is 640 CSS px wide and the frame is twice that.
        d.apply(
            &Input::Pointer {
                phase: Phase::Down,
                x: 300.0,
                y: 200.0,
                width: 640.0,
                height: 400.0,
            },
            0.0,
        );
        let mut pixmap = frame(1280, 800);
        d.draw(&mut pixmap, whole(1280, 800), 10.0);
        let (x0, y0, x1, y1, _) = changed(&pixmap).expect("a ring");
        let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
        assert!(
            (cx as i32 - 600).abs() <= 2 && (cy as i32 - 400).abs() <= 2,
            "{cx},{cy}"
        );
        // 20 CSS px of radius is 40 frame px (plus the stroke).
        assert!((x1 - x0) >= 78 && (x1 - x0) <= 86, "{}", x1 - x0);
    }

    #[test]
    fn a_released_ring_grows_and_is_gone_after_600_ms() {
        let mut d = Decorations::new(false, true);
        let down = Input::Pointer {
            phase: Phase::Click,
            x: 100.0,
            y: 100.0,
            width: 200.0,
            height: 200.0,
        };
        d.apply(&down, 1000.0);
        assert!(d.animating(1200.0) && !d.animating(1600.0));
        let width_at = |now| {
            let mut pixmap = frame(200, 200);
            d.draw(&mut pixmap, whole(200, 200), now);
            changed(&pixmap).map(|(x0, _, x1, _, _)| x1 - x0)
        };
        let early = width_at(1000.0).expect("drawn");
        let late = width_at(1500.0).expect("still drawn");
        assert!(late > early, "{early} {late}");
        assert_eq!(width_at(1601.0), None);
    }

    #[test]
    fn mouse_presses_are_off_unless_asked_for() {
        let mut d = Decorations::new(true, false);
        d.apply(
            &Input::Pointer {
                phase: Phase::Down,
                x: 5.0,
                y: 5.0,
                width: 10.0,
                height: 10.0,
            },
            0.0,
        );
        let mut pixmap = frame(10, 10);
        d.draw(&mut pixmap, whole(10, 10), 1.0);
        assert_eq!(changed(&pixmap), None);
    }

    #[test]
    fn a_key_badge_sits_at_the_bottom_centre_and_expires() {
        let mut d = Decorations::new(true, false);
        d.apply(
            &Input::Key {
                label: Some("Ctrl + K".into()),
                held: false,
                width: 1000.0,
            },
            0.0,
        );
        assert!(d.animating(100.0) && !d.animating(901.0));
        let mut pixmap = frame(1000, 600);
        d.draw(&mut pixmap, whole(1000, 600), 100.0);
        let (x0, y0, x1, y1, _) = changed(&pixmap).expect("a badge");
        let (left, top, width, height) = key_badge_rect(whole(1000, 600), 0.0, 1.0);
        assert!(y1 <= 600 - 24 && y0 >= 600 - 24 - 54 - 1, "{y0}..{y1}");
        assert!(((x0 + x1) as f32 / 2.0 - 500.0).abs() <= 1.5, "{x0}..{x1}");
        assert!(height == 54.0 && top + height <= 576.0 && left >= 16.0 && width <= 968.0);
        let mut later = frame(1000, 600);
        d.draw(&mut later, whole(1000, 600), 901.0);
        assert_eq!(changed(&later), None);
    }

    #[test]
    fn a_held_key_stays_until_released() {
        let mut d = Decorations::new(true, false);
        let held = |held| Input::Key {
            label: Some("Shift".into()),
            held,
            width: 800.0,
        };
        d.apply(&held(true), 0.0);
        assert!(d.visible(60_000.0));
        d.apply(&held(false), 60_000.0);
        assert!(!d.key_visible(61_000.0));
    }

    #[test]
    fn the_badge_follows_a_letterboxed_picture() {
        let content = Content {
            left: 100.0,
            top: 0.0,
            width: 800.0,
            height: 600.0,
        };
        let (left, top, width, height) = key_badge_rect(content, 80.0, 1.0);
        assert_eq!((left, top + height), (100.0 + (800.0 - width) / 2.0, 576.0));
    }

    #[test]
    fn the_persons_cursor_hides_while_the_agent_works_and_returns_after() {
        let mut d = Decorations::new(false, false);
        let at = |agent, x| Input::Cursor {
            agent,
            x,
            y: 20.0,
            width: 100.0,
            height: 100.0,
        };
        d.apply(&at(false, 10.0), 0.0);
        let mut pixmap = frame(100, 100);
        d.draw(&mut pixmap, whole(100, 100), 1.0);
        let (x0, ..) = changed(&pixmap).expect("the person's cursor");
        assert!((9..=11).contains(&x0), "{x0}");
        // The agent's own cursor is in the page; the person's is not drawn over its work.
        d.apply(&at(true, 60.0), 100.0);
        let mut pixmap = frame(100, 100);
        d.draw(&mut pixmap, whole(100, 100), 200.0);
        assert_eq!(changed(&pixmap), None);
        // Pointer events during the agent's action (its own echo) do not take over.
        d.apply(&at(false, 5.0), 300.0);
        assert!(d.human.is_some_and(|h| h.x == 10.0));
        d.apply(&at(false, 5.0), 1000.0);
        assert!(d.human.is_some_and(|h| h.x == 5.0));
        let mut pixmap = frame(100, 100);
        d.draw(&mut pixmap, whole(100, 100), 1001.0);
        assert!(changed(&pixmap).is_some());
    }

    #[test]
    fn key_labels_are_t3s() {
        let press = |key, ctrl, shift| KeyPress {
            key,
            meta: false,
            ctrl,
            alt: false,
            shift,
        };
        assert_eq!(
            key_label(&press("k", true, false)).as_deref(),
            Some("Ctrl + K")
        );
        assert_eq!(
            key_label(&press("Enter", false, false)).as_deref(),
            Some("\u{21b5}")
        );
        assert_eq!(
            key_label(&press("Control", true, false)).as_deref(),
            Some("Ctrl")
        );
        assert_eq!(
            key_label(&press("ArrowLeft", true, true)).as_deref(),
            Some("Ctrl + Shift + \u{2190}")
        );
        assert_eq!(
            key_label(&press(" ", false, false)).as_deref(),
            Some("Space")
        );
        assert_eq!(key_label(&press("F5", false, false)).as_deref(), Some("F5"));
        assert_eq!(key_label(&press("Dead", false, false)), None);
    }
}
