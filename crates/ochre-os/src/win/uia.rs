//! A window's UI Automation tree as T3's accessibility nodes: roles, names, values, states and
//! bounds in captured-image pixels. Reads are bounded by node count, depth and time, since apps
//! answer UI Automation slowly and some never finish.

use super::hwnd;
use crate::{AccessibilityNode, AccessibilityState, Rect, Tree, TreeLimits};
use std::time::Instant;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationTogglePattern,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, ToggleState_Indeterminate, ToggleState_On,
    UIA_TogglePatternId, UIA_ValuePatternId,
};

/// UI Automation control types as T3's snake_case roles.
fn role(control_type: i32) -> &'static str {
    match control_type {
        50000 => "button",
        50001 => "calendar",
        50002 => "check_box",
        50003 => "combo_box",
        50004 => "text_field",
        50005 => "link",
        50006 => "image",
        50007 => "list_item",
        50008 => "list",
        50009 => "menu",
        50010 => "menu_bar",
        50011 => "menu_item",
        50012 => "progress_bar",
        50013 => "radio_button",
        50014 => "scroll_bar",
        50015 => "slider",
        50016 => "spin_button",
        50017 => "status_bar",
        50018 => "tab_group",
        50019 => "tab",
        50020 => "static_text",
        50021 => "toolbar",
        50022 => "tooltip",
        50023 => "tree",
        50024 => "tree_item",
        50027 => "thumb",
        50028 | 50036 => "table",
        50029 => "row",
        50030 => "document",
        50031 => "button",
        50032 => "window",
        50034 => "header",
        50035 => "header_item",
        50037 => "title_bar",
        50038 => "separator",
        50040 => "toolbar",
        _ => "group",
    }
}

struct Walk<'a> {
    walker: IUIAutomationTreeWalker,
    origin: Rect,
    size: (i32, i32),
    limits: TreeLimits,
    started: Instant,
    nodes: usize,
    truncated: bool,
    _marker: std::marker::PhantomData<&'a ()>,
}

fn trimmed(s: windows::core::BSTR, max: usize) -> Option<String> {
    let s = s.to_string();
    let s = s.trim();
    (!s.is_empty()).then(|| s.chars().take(max).collect())
}

impl Walk<'_> {
    fn node(
        &mut self,
        element: &IUIAutomationElement,
        depth: usize,
        root: bool,
    ) -> AccessibilityNode {
        self.nodes += 1;
        // SAFETY: property reads on a live element; a failure is an absent property.
        let (control, name, enabled, offscreen, focused, password, rect, described) = unsafe {
            (
                element.CurrentControlType().map(|c| c.0).unwrap_or(0),
                element.CurrentName().ok().and_then(|n| trimmed(n, 1_000)),
                element.CurrentIsEnabled().map(|b| b.as_bool()).ok(),
                element.CurrentIsOffscreen().map(|b| b.as_bool()).ok(),
                element.CurrentHasKeyboardFocus().map(|b| b.as_bool()).ok(),
                element
                    .CurrentIsPassword()
                    .map(|b| b.as_bool())
                    .unwrap_or(false),
                element.CurrentBoundingRectangle().ok(),
                element
                    .CurrentHelpText()
                    .ok()
                    .and_then(|n| trimmed(n, 2_000)),
            )
        };
        // A password's value is never read.
        let value = if password {
            None
        } else {
            // SAFETY: as above.
            unsafe {
                element
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok()
                    .and_then(|p| p.CurrentValue().ok())
                    .and_then(|v| trimmed(v, 8_000))
            }
        };
        // SAFETY: as above.
        let checked = unsafe {
            element
                .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                .ok()
                .and_then(|p| p.CurrentToggleState().ok())
                .map(|s| {
                    if s == ToggleState_On {
                        "on"
                    } else if s == ToggleState_Indeterminate {
                        "mixed"
                    } else {
                        "off"
                    }
                    .to_owned()
                })
        };
        let bounds = rect.and_then(|r| self.relative(r.left, r.top, r.right, r.bottom, root));
        let mut out = AccessibilityNode {
            role: role(control).to_owned(),
            name,
            value,
            description: described,
            bounds,
            state: Some(AccessibilityState {
                checked,
                enabled,
                focused: focused.filter(|f| *f),
                visible: offscreen.map(|o| !o),
            }),
            actions: Vec::new(),
            children: Vec::new(),
        };
        if depth >= self.limits.max_depth {
            self.truncated = true;
            return out;
        }
        // SAFETY: tree walking on live elements; no first child is an error.
        let mut child = unsafe { self.walker.GetFirstChildElement(element).ok() };
        while let Some(current) = child {
            if self.nodes >= self.limits.max_nodes || self.started.elapsed() >= self.limits.budget {
                self.truncated = true;
                break;
            }
            out.children.push(self.node(&current, depth + 1, false));
            // SAFETY: as above.
            child = unsafe { self.walker.GetNextSiblingElement(&current).ok() };
        }
        out
    }

    /// Screen pixels of an element as image pixels, clipped to the image; `None` when it lies
    /// outside the capture or has no area.
    fn relative(&self, left: i32, top: i32, right: i32, bottom: i32, root: bool) -> Option<Rect> {
        let (x0, y0) = ((left - self.origin.x).max(0), (top - self.origin.y).max(0));
        let (x1, y1) = (
            (right - self.origin.x).min(self.size.0),
            (bottom - self.origin.y).min(self.size.1),
        );
        let _ = root;
        (x1 > x0 && y1 > y0).then_some(Rect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        })
    }
}

pub(crate) fn tree(id: isize, limits: TreeLimits) -> Option<Tree> {
    let origin = super::window::rect_of(id)?;
    // SAFETY: COM is initialized for this thread and released at the end; UI Automation objects
    // are created, used and dropped inside the call (they are released before CoUninitialize).
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let result = (|| {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let element = automation.ElementFromHandle(hwnd(id)).ok()?;
            let walker = automation.ControlViewWalker().ok()?;
            let mut walk = Walk {
                walker,
                origin,
                size: (origin.width, origin.height),
                limits,
                started: Instant::now(),
                nodes: 0,
                truncated: false,
                _marker: std::marker::PhantomData,
            };
            let root = walk.node(&element, 0, true);
            Some(Tree {
                root,
                truncated: walk.truncated,
            })
        })();
        if initialized {
            CoUninitialize();
        }
        result
    }
}
