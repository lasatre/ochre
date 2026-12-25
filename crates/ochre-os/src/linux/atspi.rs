//! A window's accessibility tree over AT-SPI, the accessibility bus of the Linux desktops, as
//! T3's nodes. Programs answer slowly, or only for the parts a screen reader asked for before, so
//! reads are bounded by node count, depth and time.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

use super::bus::{self, Service};
use crate::{AccessibilityNode, AccessibilityState, Rect, Tree, TreeLimits, WindowInfo};

const LAUNCHER: Service = Service {
    name: "org.a11y.Bus",
    path: "/org/a11y/bus",
    interface: "org.a11y.Bus",
};
const BUS: Service = Service {
    name: "org.freedesktop.DBus",
    path: "/org/freedesktop/DBus",
    interface: "org.freedesktop.DBus",
};
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const COMPONENT: &str = "org.a11y.atspi.Component";
const TEXT: &str = "org.a11y.atspi.Text";
const VALUE: &str = "org.a11y.atspi.Value";
/// One program that hangs costs this much, not the whole budget.
const PATIENCE: Duration = Duration::from_millis(700);
/// Window managers and toolkits differ by a pixel or two about where a window is.
const SLACK: i32 = 2;

/// An object of a program: the program's bus name and the object's path.
type Object = (String, OwnedObjectPath);

/// `AtspiStateType` bits.
mod state {
    pub const ACTIVE: u32 = 1;
    pub const CHECKED: u32 = 4;
    pub const DEFUNCT: u32 = 6;
    pub const FOCUSED: u32 = 12;
    pub const SENSITIVE: u32 = 24;
    pub const SHOWING: u32 = 25;
    pub const VISIBLE: u32 = 30;
    pub const INDETERMINATE: u32 = 32;
    pub const CHECKABLE: u32 = 41;
}

/// `AtspiRole` numbers as T3's snake_case roles.
fn role(number: u32) -> &'static str {
    match number {
        5 => "calendar",
        7 | 8 => "check_box",
        10 | 47 | 57 | 58 => "header_item",
        11 => "combo_box",
        16 | 19 | 23 | 69 => "window",
        26 | 27 => "image",
        29 | 73 | 81 | 83 | 105 | 116 => "static_text",
        31 | 98 => "list",
        32 => "list_item",
        33 | 41 => "menu",
        34 => "menu_bar",
        35 | 59 => "menu_item",
        37 => "tab",
        38 => "tab_group",
        40 | 60 | 61 | 76 | 79 => "text_field",
        42 | 103 => "progress_bar",
        43 | 62 | 129 => "button",
        44 | 45 => "radio_button",
        48 => "scroll_bar",
        50 => "separator",
        15 | 51 => "slider",
        52 => "spin_button",
        54 => "status_bar",
        55 => "table",
        63 => "toolbar",
        64 => "tooltip",
        65 | 66 => "tree",
        71 => "header",
        82 | 92..=96 => "document",
        88 => "link",
        90 => "row",
        91 => "tree_item",
        104 => "title_bar",
        _ => "group",
    }
}

const PASSWORD: u32 = 40;
/// Objects whose words are in their text and not in their name.
fn has_text(number: u32) -> bool {
    matches!(number, 29 | 60 | 61 | 73 | 79 | 83 | 94 | 116)
}

fn has_value(number: u32) -> bool {
    matches!(number, 15 | 42 | 48 | 51 | 52 | 103)
}

fn trimmed(text: &str, max: usize) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.chars().take(max).collect())
}

struct Reader<'a> {
    bus: &'a Connection,
    limits: TreeLimits,
    started: Instant,
    window: Rect,
    nodes: usize,
    truncated: bool,
}

struct Properties {
    name: String,
    description: String,
    children: i32,
}

impl Reader<'_> {
    fn call<A, R>(&self, object: &Object, interface: &str, method: &str, args: &A) -> Option<R>
    where
        A: serde::Serialize + zbus::zvariant::DynamicType,
        R: serde::de::DeserializeOwned + zbus::zvariant::Type,
    {
        let service = Service {
            name: &object.0,
            path: object.1.as_str(),
            interface,
        };
        service.call(self.bus, method, args).ok()
    }

    fn properties(&self, object: &Object) -> Properties {
        let mut all: HashMap<String, OwnedValue> = self
            .call(
                object,
                "org.freedesktop.DBus.Properties",
                "GetAll",
                &ACCESSIBLE,
            )
            .unwrap_or_default();
        let mut text = |name: &str| {
            all.remove(name)
                .and_then(|value| String::try_from(value).ok())
                .unwrap_or_default()
        };
        let (name, description) = (text("Name"), text("Description"));
        Properties {
            name,
            description,
            children: all
                .remove("ChildCount")
                .and_then(|value| i32::try_from(value).ok())
                .unwrap_or(-1),
        }
    }

    fn states(&self, object: &Object) -> impl Fn(u32) -> bool + use<> {
        let bits: Vec<u32> = self
            .call(object, ACCESSIBLE, "GetState", &())
            .unwrap_or_default();
        move |state| {
            bits.get(state as usize / 32)
                .is_some_and(|part| part & (1 << (state % 32)) != 0)
        }
    }

    fn children(&self, object: &Object) -> Vec<Object> {
        self.call(object, ACCESSIBLE, "GetChildren", &())
            .unwrap_or_default()
    }

    /// Where the object is on the screen.
    fn extents(&self, object: &Object) -> Option<Rect> {
        let screen = 0u32;
        let ((x, y, width, height),): ((i32, i32, i32, i32),) =
            self.call(object, COMPONENT, "GetExtents", &screen)?;
        Some(Rect {
            x,
            y,
            width,
            height,
        })
    }

    fn is_out_of_time(&self) -> bool {
        self.started.elapsed() >= self.limits.budget
    }

    fn node(&mut self, object: &Object, depth: usize) -> Option<AccessibilityNode> {
        self.nodes += 1;
        let number: u32 = self
            .call(object, ACCESSIBLE, "GetRole", &())
            .unwrap_or_default();
        let is = self.states(object);
        // A closed menu or another tab's page is not what the person sees.
        if depth > 0 && (is(state::DEFUNCT) || !is(state::VISIBLE)) {
            return None;
        }
        let own = self.properties(object);
        let name = trimmed(&own.name, 1_000);
        // A password's value is never read.
        let value = if number == PASSWORD {
            None
        } else if has_text(number) {
            self.call::<_, String>(object, TEXT, "GetText", &(0i32, 8_000i32))
                .and_then(|text| trimmed(&text, 8_000))
                .filter(|text| Some(text) != name.as_ref())
        } else if has_value(number) {
            let service = Service {
                name: &object.0,
                path: object.1.as_str(),
                interface: VALUE,
            };
            service
                .property::<f64>(self.bus, "CurrentValue")
                .map(|value| value.to_string())
        } else {
            None
        };
        let checkable = is(state::CHECKABLE) || matches!(number, 7 | 8 | 44 | 45 | 62);
        let mut out = AccessibilityNode {
            role: role(number).to_owned(),
            name,
            value,
            description: trimmed(&own.description, 2_000),
            bounds: self.extents(object).and_then(|at| within(at, self.window)),
            state: Some(AccessibilityState {
                checked: checkable.then(|| {
                    if is(state::INDETERMINATE) {
                        "mixed"
                    } else if is(state::CHECKED) {
                        "on"
                    } else {
                        "off"
                    }
                    .to_owned()
                }),
                enabled: Some(is(state::SENSITIVE)),
                focused: is(state::FOCUSED).then_some(true),
                visible: Some(is(state::SHOWING)),
            }),
            actions: Vec::new(),
            children: Vec::new(),
        };
        if own.children == 0 {
            return Some(out);
        }
        // A list of a million rows would be sent whole.
        let too_many = usize::try_from(own.children).is_ok_and(|n| n > self.limits.max_nodes);
        if depth >= self.limits.max_depth || too_many {
            self.truncated = true;
            return Some(out);
        }
        for child in self.children(object) {
            if self.nodes >= self.limits.max_nodes || self.is_out_of_time() {
                self.truncated = true;
                break;
            }
            out.children.extend(self.node(&child, depth + 1));
        }
        Some(out)
    }

    /// The programs on the bus, the window's own one alone when it is there.
    fn programs(&self, process_id: u32) -> (Vec<Object>, bool) {
        let root: Object = (
            "org.a11y.atspi.Registry".to_owned(),
            OwnedObjectPath::try_from("/org/a11y/atspi/accessible/root").unwrap_or_default(),
        );
        let all = self.children(&root);
        let own = all.iter().find(|program| {
            BUS.call::<_, u32>(self.bus, "GetConnectionUnixProcessID", &program.0)
                .is_ok_and(|pid| pid == process_id)
        });
        match own {
            Some(program) => (vec![program.clone()], true),
            // A program in a sandbox reaches this bus through a proxy, which has another process.
            None => (all, false),
        }
    }

    /// T3's `findAccessibleWindow`: the one with the window's title and place; without a title,
    /// only a window of the same program counts.
    fn window(&self, wanted: &WindowInfo) -> Option<Object> {
        let (programs, own) = self.programs(wanted.process_id);
        let mut named = Vec::new();
        let mut unnamed = Vec::new();
        for program in programs {
            if self.is_out_of_time() {
                return None;
            }
            for window in self.children(&program) {
                if !self
                    .extents(&window)
                    .is_some_and(|at| same_place(at, wanted.bounds))
                {
                    continue;
                }
                let name = self.properties(&window).name;
                if !name.trim().is_empty() && name.trim() == wanted.title.trim() {
                    named.push(window);
                } else if own && name.trim().is_empty() {
                    unnamed.push(window);
                }
            }
        }
        match named.len() {
            1 => named.pop(),
            0 if unnamed.len() == 1 => unnamed.pop(),
            0 => None,
            _ => {
                let mut active = named
                    .into_iter()
                    .filter(|window| self.states(window)(state::ACTIVE));
                active.next().filter(|_| active.next().is_none())
            }
        }
    }
}

/// Whether an accessible window is the captured one: the same place, or all of it but the title
/// bar and borders, which only the window manager knows about.
fn same_place(at: Rect, window: Rect) -> bool {
    // Programs report places as wild as `i32::MIN` for what they do not show.
    let left = at.x.saturating_sub(window.x);
    let top = at.y.saturating_sub(window.y);
    let right = (window.x + window.width).saturating_sub(at.x.saturating_add(at.width));
    let bottom = (window.y + window.height).saturating_sub(at.y.saturating_add(at.height));
    const BORDER: i32 = 16;
    const TITLE_BAR: i32 = 80;
    // A window that draws its own title bar may count its shadow, which was cut off.
    const SHADOW: i32 = 80;
    (-SHADOW..=BORDER).contains(&left)
        && (-SHADOW..=TITLE_BAR).contains(&top)
        && (-SHADOW..=BORDER).contains(&right)
        && (-SHADOW..=BORDER).contains(&bottom)
        && left.saturating_sub(right).saturating_abs() <= SLACK.max(BORDER / 2)
}

/// Screen pixels of an element as pixels of the picture, clipped to it; `None` when it lies
/// outside or has no area.
fn within(at: Rect, window: Rect) -> Option<Rect> {
    let x0 = at.x.saturating_sub(window.x).max(0);
    let y0 = at.y.saturating_sub(window.y).max(0);
    let x1 = at.x.checked_add(at.width)?.checked_sub(window.x)?;
    let y1 = at.y.checked_add(at.height)?.checked_sub(window.y)?;
    let (x1, y1) = (x1.min(window.width), y1.min(window.height));
    (x1 > x0 && y1 > y0).then_some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// The accessibility bus, which the session bus knows the address of. It is not started for this:
/// programs that were running before would not be on it.
fn connect() -> Option<Connection> {
    let session = bus::session().ok()?;
    let address: String = LAUNCHER.call(&session, "GetAddress", &()).ok()?;
    Builder::address(address.as_str())
        .ok()?
        .method_timeout(PATIENCE)
        .build()
        .ok()
}

pub(crate) fn tree(window: &WindowInfo, limits: TreeLimits) -> Option<Tree> {
    let bus = connect()?;
    let mut reader = Reader {
        bus: &bus,
        limits,
        started: Instant::now(),
        window: window.bounds,
        nodes: 0,
        truncated: false,
    };
    let object = reader.window(window)?;
    let root = reader.node(&object, 0)?;
    Some(Tree {
        root,
        truncated: reader.truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_window_is_the_captured_one_with_or_without_its_title_bar() {
        let window = rect(100, 50, 400, 330);
        assert!(same_place(window, window));
        assert!(same_place(rect(101, 80, 398, 299), window));
        assert!(!same_place(rect(300, 80, 398, 299), window), "elsewhere");
        assert!(
            !same_place(rect(150, 100, 200, 150), window),
            "a dialog in it"
        );
    }

    #[test]
    fn elements_are_clipped_to_the_picture() {
        let window = rect(100, 50, 400, 300);
        assert_eq!(
            within(rect(110, 60, 20, 10), window),
            Some(rect(10, 10, 20, 10))
        );
        assert_eq!(
            within(rect(90, 40, 30, 30), window),
            Some(rect(0, 0, 20, 20))
        );
        assert_eq!(within(rect(600, 60, 20, 10), window), None);
        assert_eq!(within(rect(i32::MIN, 0, 0, 0), window), None);
    }
}
