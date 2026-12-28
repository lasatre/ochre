//! What sidebar thread rows show, and where (T3's `sidebarRowLayout`, `threadRowLayout.ts`):
//! items placed on a Top, Middle and Bottom line or Hidden, some in a wide or compact form; the
//! title cannot be hidden; empty lines fold away unless rows keep the same height. Edited in
//! Settings → Appearance → Sidebar thread rows → Customize.

use ochre_i18n::{Msg, jsx, msg, t};
use std::collections::BTreeMap;

use crate::dialog::Dialog;
use rune::{El, Key, Phase, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;

pub(crate) const LINES: [(&str, Msg); 4] = [
    ("top", msg!("Top", context = "sidebar row line")),
    ("middle", msg!("Middle", context = "sidebar row line")),
    ("bottom", msg!("Bottom", context = "sidebar row line")),
    (
        "hidden",
        msg!("Hidden", context = "sidebar row items that are not shown"),
    ),
];

/// (id, label, forms as (form id, label)): T3's items Ochre has. (Its Environment and Linked
/// issues items have nothing to show in Ochre.)
/// An item's forms: (form id, label), the first the default.
type Forms = &'static [(&'static str, Msg)];

pub(crate) const ITEMS: [(&str, Msg, Forms); 11] = [
    (
        "title",
        msg!("Thread title"),
        &[
            (
                "truncate",
                msg!("One line", context = "thread title stays on one line"),
            ),
            (
                "wrap",
                msg!("Wrap to two lines", context = "thread title may wrap"),
            ),
        ],
    ),
    ("projectIcon", msg!("Project icon"), &[]),
    ("projectName", msg!("Project name"), &[]),
    (
        "branch",
        msg!("Branch and worktree"),
        &[
            ("wide", msg!("Icon and name")),
            ("compact", msg!("Icon only")),
        ],
    ),
    ("terminals", msg!("Running terminals"), &[]),
    ("pullRequest", msg!("Pull request"), &[]),
    ("issues", msg!("Linked issues"), &[]),
    ("agents", msg!("Provider"), &[]),
    ("subagents", msg!("Running subagents"), &[]),
    (
        "time",
        msg!(
            "Time and status",
            context = "how long ago a thread was active, or its status such as Working"
        ),
        &[],
    ),
    (
        "spacer",
        msg!("Spacer", context = "flexible empty space in a layout"),
        &[],
    ),
];

/// One placed item: its id and form (`None`: the first).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) id: String,
    pub(crate) form: Option<String>,
}

impl Entry {
    fn parse(s: &str) -> Entry {
        match s.split_once(':') {
            Some((id, form)) => Entry {
                id: id.into(),
                form: Some(form.into()),
            },
            None => Entry {
                id: s.into(),
                form: None,
            },
        }
    }

    fn encode(&self) -> String {
        match &self.form {
            Some(f) => format!("{}:{f}", self.id),
            None => self.id.clone(),
        }
    }

    pub(crate) fn form(&self) -> &str {
        self.form.as_deref().unwrap_or_else(|| {
            ITEMS
                .iter()
                .find(|i| i.0 == self.id)
                .and_then(|i| i.2.first())
                .map_or("", |f| f.0)
        })
    }
}

/// The four lines, and whether empty middle and bottom lines are kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub(crate) lines: [Vec<Entry>; 4],
    pub(crate) keep: bool,
}

fn default_lines() -> [Vec<&'static str>; 4] {
    [
        vec!["projectIcon", "projectName", "spacer", "time"],
        vec!["title"],
        vec![
            "spacer",
            "terminals",
            "subagents",
            "pullRequest",
            "issues",
            "agents",
        ],
        vec!["branch:wide"],
    ]
}

pub(crate) fn default_layout() -> Layout {
    let d = default_lines();
    Layout {
        lines: d.map(|l| l.iter().map(|s| Entry::parse(s)).collect()),
        keep: false,
    }
}

/// The layout from settings: a saved one, with items it never names on their default lines and
/// a hidden title back in the middle.
pub(crate) fn layout(saved: &BTreeMap<String, Vec<String>>) -> Layout {
    if saved.is_empty() {
        return default_layout();
    }
    let mut lines: [Vec<Entry>; 4] = Default::default();
    let mut seen = std::collections::HashSet::new();
    for (i, (key, _)) in LINES.iter().enumerate() {
        for s in saved.get(*key).into_iter().flatten() {
            let e = Entry::parse(s);
            if !ITEMS.iter().any(|it| it.0 == e.id) {
                continue;
            }
            if e.id == "spacer" {
                if i != 3 {
                    lines[i].push(e);
                }
            } else if seen.insert(e.id.clone()) {
                lines[i].push(e);
            }
        }
    }
    let defaults = default_lines();
    for (i, line) in defaults.iter().enumerate() {
        for s in line {
            let e = Entry::parse(s);
            if e.id != "spacer" && !seen.contains(&e.id) {
                seen.insert(e.id.clone());
                lines[i].push(e);
            }
        }
    }
    if let Some(p) = lines[3].iter().position(|e| e.id == "title") {
        let t = lines[3].remove(p);
        lines[1].push(t);
    }
    Layout {
        lines,
        keep: saved
            .get("keep")
            .is_some_and(|k| k.iter().any(|l| l == "middle" || l == "bottom")),
    }
}

/// As saved: nothing when it is the default.
pub(crate) fn encode(l: &Layout) -> BTreeMap<String, Vec<String>> {
    if *l == default_layout() {
        return BTreeMap::new();
    }
    let mut out: BTreeMap<String, Vec<String>> = LINES
        .iter()
        .zip(&l.lines)
        .map(|((k, _), line)| ((*k).to_owned(), line.iter().map(Entry::encode).collect()))
        .collect();
    out.insert(
        "keep".into(),
        if l.keep {
            vec!["middle".into(), "bottom".into()]
        } else {
            vec![]
        },
    );
    out
}

fn label(id: &str) -> String {
    ITEMS
        .iter()
        .find(|i| i.0 == id)
        .map_or_else(|| t!("Item"), |i| i.1.text())
}

/// Moves the item at (line, index) to (line, index), keeping the rules: the title is never
/// hidden, a spacer moved to Hidden goes. Answers whether it moved.
pub(crate) fn move_item(l: &mut Layout, from: (usize, usize), to: (usize, usize)) -> bool {
    let Some(e) = l.lines[from.0].get(from.1).cloned() else {
        return false;
    };
    if to.0 == 3 && e.id == "title" {
        return false;
    }
    l.lines[from.0].remove(from.1);
    if to.0 == 3 && e.id == "spacer" {
        return true;
    }
    let at = to.1.min(l.lines[to.0].len());
    l.lines[to.0].insert(at, e);
    true
}

impl AppState {
    pub(crate) fn row_layout(&self) -> Layout {
        layout(&self.settings.appearance.sidebar_row_layout)
    }

    pub(crate) fn save_row_layout(&mut self, l: &Layout) {
        let saved = encode(l);
        self.set_appearance(true, move |a| a.sidebar_row_layout = saved);
    }
}

/// A boring-sidebar folder row's lines from the card's layout (T3's `SidebarThreadRow` in its
/// `folder` and `folder-multiline` variants): the title's line keeps its other items and
/// ends with the time and status, and every other line joins one line under it. The project
/// icon and name are the folder's own, so they go. One line shows the title, the running
/// terminals and the time alone.
pub(crate) fn folder_layout(l: &Layout, multiline: bool) -> Layout {
    let entry = |id: &str| Entry {
        id: id.into(),
        form: None,
    };
    let own = |e: &&Entry| {
        !matches!(
            e.id.as_str(),
            "projectIcon" | "projectName" | "title" | "time"
        )
    };
    let title_line = (0..3)
        .find(|i| l.lines[*i].iter().any(|e| e.id == "title"))
        .unwrap_or(1);
    let mut middle = vec![entry("title")];
    let mut bottom: Vec<Entry> = Vec::new();
    if multiline {
        middle.extend(l.lines[title_line].iter().filter(own).cloned());
        let joined: Vec<&Entry> = (0..3)
            .filter(|i| *i != title_line)
            .flat_map(|i| l.lines[i].iter())
            .filter(own)
            .collect();
        // Lines joined into one keep a spacer only where it separates two items.
        bottom = joined
            .iter()
            .enumerate()
            .filter(|(i, e)| {
                e.id != "spacer"
                    || (*i > 0
                        && *i < joined.len() - 1
                        && joined[*i - 1].id != "spacer"
                        && joined[*i + 1..].iter().any(|n| n.id != "spacer"))
            })
            .map(|(_, e)| (*e).clone())
            .collect();
    } else if l.lines[..3].iter().flatten().any(|e| e.id == "terminals") {
        middle.push(entry("terminals"));
    }
    middle.push(entry("time"));
    Layout {
        lines: [Vec::new(), middle, bottom, Vec::new()],
        keep: multiline && l.keep,
    }
}

/// What a row's items are drawn as, given by the sidebar.
pub(crate) struct RowParts {
    /// The mark of unsent text, ahead of the first line.
    pub(crate) draft: Option<El>,
    /// The machine, on another one's thread (T3's `EnvironmentMachineIcon`): it starts the
    /// bottom line, or stands by the time on a row without one.
    pub(crate) environment: Option<El>,
    pub(crate) title: El,
    pub(crate) project_icon: El,
    pub(crate) project_name: El,
    pub(crate) time: El,
    pub(crate) agents: El,
    pub(crate) pull_request: Option<El>,
    pub(crate) subagents: Option<El>,
    pub(crate) terminals: Option<El>,
    pub(crate) issues: Option<El>,
    pub(crate) branch: Option<(El, El)>,
    /// Ochre's "+12 −3" for the last run's changes, which follows the bottom line.
    pub(crate) changes: Option<El>,
}

/// A thread row's lines from its parts. A middle or bottom line with nothing but spacers and the
/// provider folds away (its provider joining the title's line) unless rows keep their height.
pub(crate) fn compose(l: &Layout, parts: RowParts) -> Vec<El> {
    let RowParts {
        mut draft,
        mut environment,
        title,
        project_icon,
        project_name,
        time,
        agents,
        pull_request,
        issues,
        subagents,
        terminals,
        branch,
        changes,
    } = parts;
    let mut title = Some(title);
    let mut project_icon = Some(project_icon);
    let mut project_name = Some(project_name);
    let mut time = Some(time);
    let mut agents = Some(agents);
    let mut pull_request = pull_request;
    let mut issues = issues;
    let mut subagents = subagents;
    let mut terminals = terminals;
    let mut branch = branch;
    let mut changes = changes;
    let has = |e: &Entry, pr: bool, iss: bool, sub: bool, term: bool, br: bool| match e.id.as_str()
    {
        "pullRequest" => pr,
        "issues" => iss,
        "subagents" => sub,
        "terminals" => term,
        "branch" => br,
        "spacer" | "agents" => false,
        _ => true,
    };
    let content = |line: &[Entry], with_changes: bool| {
        with_changes
            || line.iter().any(|e| {
                has(
                    e,
                    pull_request.is_some(),
                    issues.is_some(),
                    subagents.is_some(),
                    terminals.is_some(),
                    branch.is_some(),
                )
            })
    };
    let title_line = (0..3)
        .find(|i| l.lines[*i].iter().any(|e| e.id == "title"))
        .unwrap_or(1);
    let folded: [bool; 3] = [
        false,
        !l.keep && title_line != 1 && !content(&l.lines[1], false),
        !l.keep && title_line != 2 && !content(&l.lines[2], changes.is_some()),
    ];
    // A folded line's provider joins the title's line.
    let moved_agents = (0..3).any(|i| folded[i] && l.lines[i].iter().any(|e| e.id == "agents"));
    let mut out: Vec<El> = vec![];
    for i in 0..3 {
        if folded[i] {
            continue;
        }
        // T3's line heights and the room above them: `mt-1 h-5`, `mt-0.5 min-h-4`.
        let above = match i {
            _ if out.is_empty() => 0.0,
            1 => 4.0,
            _ => 2.0,
        };
        let height = if i == 2 && title_line != 2 {
            16.0
        } else {
            20.0
        };
        let mut line = row()
            .w_full()
            .mt(above)
            .min_h(height)
            .gap(6.0)
            .center_y()
            .children(draft.take())
            .children(environment.take_if(|_| i == 2 && title_line != 2));
        let mut any = false;
        // Without a bottom line it goes ahead of the time, wherever the title's line has it.
        let beside = i == title_line && (title_line == 2 || folded[2]);
        for e in &l.lines[i] {
            if beside && e.id == "time" {
                line = line.children(environment.take());
            }
            let el_ = match e.id.as_str() {
                "title" => title.take(),
                "projectIcon" => project_icon.take(),
                "projectName" => project_name.take(),
                "time" => time.take(),
                "agents" => agents.take(),
                "pullRequest" => pull_request.take(),
                "issues" => issues.take(),
                "subagents" => subagents.take(),
                "terminals" => terminals.take(),
                "branch" => branch
                    .take()
                    .map(|(wide, compact)| if e.form() == "compact" { compact } else { wide }),
                // Text keeps its width; a spacer has what is left, and no gap of its own.
                "spacer" => Some(el().w(0.0).grow(1.0).min_w(0.0).ml(-6.0)),
                _ => None,
            };
            if let Some(x) = el_ {
                line = line.child(x);
                any = true;
            }
        }
        if beside {
            line = line.children(environment.take());
        }
        if i == title_line
            && moved_agents
            && let Some(a) = agents.take()
        {
            line = line.child(a);
        }
        if i == 2
            && let Some(c) = changes.take()
        {
            line = line.child(c);
            any = true;
        }
        if any {
            out.push(line);
        }
    }
    out
}

// ---- The Customize dialog ----

const LANE_H: f32 = 44.0;
const LANE_GAP: f32 = 6.0;
const CHIP_W: f32 = 120.0;

pub(crate) fn settings_control(state: &AppState, kit: &Kit) -> El {
    let default = state.defaults.appearance.sidebar_row_layout.clone();
    let changed = state.settings.appearance.sidebar_row_layout != default;
    row()
        .gap(8.0)
        .center_y()
        .children(changed.then(|| {
            row()
                .role("button")
                .label(t!("Reset sidebar thread rows to default"))
                .help(t!("Reset to default"))
                .focusable(true)
                .size(tap(24.0), tap(24.0))
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    state.set_appearance(true, |a| a.sidebar_row_layout.clone_from(&default))
                })
                .child(rune::icon(&icons::UNDO, 12.0).color(kit.c.icon_muted))
        }))
        .child(
            Button::new(jsx!("Customize"))
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.row_layout_open = true)
                .build(kit)
                .key("appearance-sidebar-rows"),
        )
}

fn chip(state: &AppState, kit: &Kit, line: usize, index: usize, e: &Entry) -> El {
    let name = label(&e.id);
    let spacer = e.id == "spacer";
    let dragging = state
        .row_layout_drag
        .as_ref()
        .is_some_and(|d| d.0 == (line, index));
    let forms = ITEMS.iter().find(|i| i.0 == e.id).map_or(&[][..], |i| i.2);
    let mut c = row()
        .key(format!("row-chip-{line}-{index}"))
        .role("button")
        .label(t!("Move {item}", item = name.clone()))
        .help(name.clone())
        .focusable(true)
        .h(tap(28.0))
        .px(8.0)
        .gap(6.0)
        .center_y()
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.bg_base)
        .opacity(if dragging { 0.5 } else { 1.0 })
        .child(rune::icon(&icons::GRIP, 12.0).color(kit.c.icon_faint));
    if spacer {
        c = c
            .min_w(64.0)
            .grow(1.0)
            .border(1.0, kit.c.border_muted)
            .border_dash(4.0, 3.0)
            .child(text("space").font(kit.ty.small).color(kit.c.text_faint));
    } else {
        c = c.child(text(name.clone()).font(kit.ty.small).color(kit.c.text_base));
    }
    // Arrow keys move it: left and right within its line, up and down to another.
    c = c.on_key(move |state: &mut AppState, event, _| {
        let mut l = state.row_layout();
        let to = match event.key {
            Key::Left if index > 0 => (line, index - 1),
            Key::Right => (line, index + 1),
            Key::Up if line > 0 => (line - 1, index),
            Key::Down if line < 3 => (line + 1, index),
            _ => return false,
        };
        if move_item(&mut l, (line, index), to) {
            state.save_row_layout(&l);
        }
        true
    });
    c = c.on_drag(
        move |state: &mut AppState, d: &mut rune::Drag, _tx: &mut Tx| match d.phase {
            Phase::Down => state.row_layout_drag = Some(((line, index), (0.0, 0.0))),
            Phase::Move => {
                if let Some(drag) = state.row_layout_drag.as_mut() {
                    drag.1 = (d.dx, d.dy);
                }
            }
            Phase::Up => {
                let drag = state.row_layout_drag.take();
                if d.cancelled() {
                    return;
                }
                if let Some((_, (dx, dy))) = drag {
                    let lanes = ((dy / (LANE_H + LANE_GAP)).round() as isize + line as isize)
                        .clamp(0, 3) as usize;
                    let shift = (dx / CHIP_W).round() as isize;
                    let to_index = (index as isize + shift).max(0) as usize;
                    let mut l = state.row_layout();
                    if (lanes, to_index) != (line, index)
                        && move_item(&mut l, (line, index), (lanes, to_index))
                    {
                        state.save_row_layout(&l);
                    }
                }
            }
        },
    );
    if forms.is_empty() {
        return c;
    }
    let current = e.form().to_owned();
    let items: Vec<(String, String)> = forms
        .iter()
        .map(|(id, l)| ((*id).to_owned(), l.text()))
        .collect();
    let anchor = format!("row-chip-form-{line}-{index}");
    let anchor2 = anchor.clone();
    row().gap(0.0).child(c).child(
        el().key(anchor)
            .role("button")
            .label(t!("Show {item} as", item = name.clone()))
            .focusable(true)
            .h(tap(28.0))
            .w(22.0)
            .center()
            .radius(kit.radius.md)
            .border(1.0, kit.c.border_muted)
            .hover(kit.c.hover)
            .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                state.show_menu(
                    tx,
                    rune::PopupMenu::picker(items.clone(), &current),
                    anchor2.clone(),
                    move |state: &mut AppState, picked, _| {
                        let Some(f) = picked else { return };
                        let mut l = state.row_layout();
                        if let Some(e) = l.lines[line].get_mut(index) {
                            e.form = Some(f.to_owned());
                        }
                        state.save_row_layout(&l);
                    },
                );
            })
            .child(rune::icon(&icons::CHEVRON_DOWN, 10.0).color(kit.c.icon_muted)),
    )
}

pub(crate) fn dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if !state.row_layout_open {
        return;
    }
    let l = state.row_layout();
    let mut lanes = col().w_full().gap(LANE_GAP);
    for (i, (_, name)) in LINES.iter().enumerate() {
        let mut chips = row().gap(6.0).flex_wrap().grow(1.0).center_y();
        for (j, e) in l.lines[i].iter().enumerate() {
            chips = chips.child(chip(state, kit, i, j, e));
        }
        if i == 3 && l.lines[3].is_empty() {
            chips = chips.child(
                text(jsx!("Drop an item here to hide it."))
                    .font(kit.ty.small)
                    .color(kit.c.text_faint),
            );
        }
        let mut lane = row()
            .w_full()
            .min_h(LANE_H)
            .px(12.0)
            .py(6.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.lg)
            .child(
                row().w(56.0).child(
                    text(name.text())
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted),
                ),
            )
            .child(chips);
        lane = if i == 3 {
            lane.border(1.0, kit.c.border_muted).border_dash(4.0, 3.0)
        } else {
            lane.fill(kit.c.layer_01)
        };
        lanes = lanes.child(lane);
    }
    let preview = col()
        .w(300.0)
        .padding(8.0)
        .radius(kit.radius.lg)
        .fill(crate::theme::color("#00000000"))
        .border(1.0, kit.c.border_muted)
        .children(crate::sidebar::preview_rows(state));
    let height = |keep: bool, label: String, key: &'static str| {
        let on = l.keep == keep;
        row()
            .key(key)
            .role("radio")
            .label(label.clone())
            .focusable(true)
            .grow(1.0)
            .h(tap(40.0))
            .px(12.0)
            .center_y()
            .radius(kit.radius.lg)
            .border(
                1.0,
                if on {
                    kit.c.border_focus
                } else {
                    kit.c.border_muted
                },
            )
            .fill(if on {
                kit.c.hover
            } else {
                crate::theme::color("#00000000")
            })
            .on_press(move |state: &mut AppState| {
                let mut l = state.row_layout();
                l.keep = keep;
                state.save_row_layout(&l);
            })
            .child(text(label).font(kit.ty.small_medium).color(kit.c.text_base))
    };
    let body = col()
        .w_full()
        .padding(16.0)
        .gap(14.0)
        .child(
            text(jsx!("Preview"))
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
        .child(preview)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(jsx!("Layout · drag items to move them"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted)
                        .grow(1.0),
                )
                .child(
                    Button::new(format!("+ {}", label("spacer")))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost)
                        .on_press(|state: &mut AppState| {
                            let mut l = state.row_layout();
                            l.lines[2].push(Entry {
                                id: "spacer".into(),
                                form: None,
                            });
                            state.save_row_layout(&l);
                        })
                        .build(kit)
                        .key("row-add-spacer"),
                ),
        )
        .child(lanes)
        .child(
            text(jsx!("A thread's status, such as Working or Done, shows in place of its time. With the time hidden, the status stays at the end of the top line."))
                .font(kit.ty.small)
                .color(kit.c.text_faint)
                .wrap(),
        )
        .child(
            text(jsx!("Row height"))
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(height(false, t!("Fit each thread"), "row-height-fit"))
                .child(height(true, t!("Same height"), "row-height-same")),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child({
                    let mut b = Button::new(jsx!("Reset"))
                        .control_size(ControlSize::Small)
                        .variant(ButtonVariant::Ghost);
                    if l != default_layout() {
                        b = b.on_press(|state: &mut AppState| {
                            state.set_appearance(true, |a| a.sidebar_row_layout.clear())
                        });
                    }
                    let b = b.build(kit).key("row-layout-reset");
                    if l == default_layout() { b.opacity(0.5) } else { b }
                })
                .child(
                    Button::new(jsx!("Done"))
                        .control_size(ControlSize::Small)
                        .on_press(|state: &mut AppState| state.row_layout_open = false)
                        .build(kit)
                        .key("row-layout-done"),
                ),
        );
    Dialog::new("sidebar-row-layout", jsx!("Sidebar thread rows"))
        .description(jsx!("Choose what each thread row shows, and where."))
        .width(768.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| {
            if state.row_layout_drag.take().is_none() {
                state.row_layout_open = false;
            }
        })
        .child(body)
        .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_round_trip_and_keep_their_rules() {
        let d = default_layout();
        assert!(encode(&d).is_empty());
        let mut l = d.clone();
        // The title cannot be hidden; a spacer sent to Hidden goes.
        assert!(!move_item(&mut l, (1, 0), (3, 0)));
        assert!(move_item(&mut l, (0, 2), (3, 0)));
        assert_eq!(l.lines[0].len(), 3);
        assert!(move_item(&mut l, (3, 0), (0, 0)));
        assert_eq!(l.lines[0][0].id, "branch");
        let saved = encode(&l);
        assert_eq!(layout(&saved), l);
        // A saved layout missing items gets them on their default lines.
        let partial = BTreeMap::from([("top".to_owned(), vec!["time".to_owned()])]);
        let p = layout(&partial);
        assert!(p.lines[1].iter().any(|e| e.id == "title"));
        assert!(p.lines[0].iter().any(|e| e.id == "projectIcon"));
    }

    #[test]
    fn folder_rows_keep_the_title_line_and_join_the_rest_under_it() {
        let ids = |l: &[Entry]| l.iter().map(|e| e.id.clone()).collect::<Vec<_>>();
        let d = default_layout();
        let one = folder_layout(&d, false);
        assert_eq!(ids(&one.lines[1]), ["title", "terminals", "time"]);
        assert!(one.lines[2].is_empty());
        let two = folder_layout(&d, true);
        assert_eq!(ids(&two.lines[1]), ["title", "time"]);
        // The top line's lone spacer and the bottom line's leading one are stray.
        assert_eq!(
            ids(&two.lines[2]),
            ["terminals", "subagents", "pullRequest", "issues", "agents"]
        );
        // Terminals hidden from every line: the one-line row has none either.
        let mut hidden = d.clone();
        hidden.lines[3].push(Entry::parse("terminals"));
        hidden.lines[2].retain(|e| e.id != "terminals");
        assert_eq!(
            ids(&folder_layout(&hidden, false).lines[1]),
            ["title", "time"]
        );
        // A title on the bottom line: the top and middle lines are the ones joined.
        let mut moved = d.clone();
        moved.lines[1] = vec![Entry::parse("branch:wide")];
        moved.lines[2].insert(0, Entry::parse("title"));
        let line = folder_layout(&moved, true);
        assert_eq!(ids(&line.lines[1])[0], "title");
        assert_eq!(ids(&line.lines[2]), ["branch"]);
        assert!(!line.keep);
        moved.keep = true;
        assert!(folder_layout(&moved, true).keep && !folder_layout(&moved, false).keep);
    }
}
