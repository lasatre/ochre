//! T3's project identity and project settings: the icon that stands for a project (one the user
//! chose, an image found in its files, or its monogram), the icon pickers, the Projects
//! settings page, and the "Applying settings for" scope.

use crate::fields::SelectBox as _;
use std::path::Path;
use std::sync::OnceLock;

use crate::broadcast::TextInput;
use crate::dialog::Dialog;
use crate::motion::Switch;
use ochre_core::{PROJECT_ICON_COLORS, Project, ProjectIcon, ProjectId, ProjectPatch};
use ochre_i18n::{jsx, t};
use rune::{Color, El, Icon, ScrollSpec, SurfaceFit, TextStyle, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SegmentedControl};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;
use rune::TextEdit;

// ---- Lucide ----

static LUCIDE_DATA: &str = include_str!("../resources/lucide.tsv");

/// Every Lucide icon by name (aliases included), sorted by name.
fn lucide() -> &'static [(&'static str, Icon)] {
    static ICONS: OnceLock<Vec<(&'static str, Icon)>> = OnceLock::new();
    ICONS.get_or_init(|| {
        LUCIDE_DATA
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .map(|(name, body)| {
                let body: &'static str = Box::leak(
                    format!(
                        r#"<g fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{body}</g>"#
                    )
                    .into_boxed_str(),
                );
                let id: &'static str = Box::leak(format!("lucide-{name}").into_boxed_str());
                (
                    name,
                    Icon {
                        name: id,
                        view: 24.0,
                        body,
                    },
                )
            })
            .collect()
    })
}

pub(crate) fn lucide_icon(name: &str) -> Option<&'static Icon> {
    let all = lucide();
    all.binary_search_by(|(n, _)| (*n).cmp(name))
        .ok()
        .map(|i| &all[i].1)
}

/// T3's icons shown before a search.
const SUGGESTED_ICONS: [&str; 24] = [
    "folder-code",
    "code-2",
    "terminal",
    "globe-2",
    "server",
    "database",
    "bot",
    "sparkles",
    "smartphone",
    "monitor",
    "cloud-cog",
    "package",
    "book-open",
    "flask-conical",
    "shield-check",
    "rocket",
    "gamepad-2",
    "music",
    "image",
    "shopping-bag",
    "git-branch",
    "workflow",
    "wrench",
    "layers-3",
];

/// T3's `PROJECT_EMOJIS`.
const EMOJIS: [(&str, &str); 30] = [
    ("💻", "Computer"),
    ("🛠️", "Tools"),
    ("🚀", "Rocket"),
    ("🤖", "Robot"),
    ("✨", "Sparkles"),
    ("⚡", "Lightning"),
    ("🌐", "Web"),
    ("📱", "Mobile"),
    ("🖥️", "Desktop"),
    ("⌨️", "Keyboard"),
    ("⚙️", "Gear"),
    ("🗄️", "Database"),
    ("☁️", "Cloud"),
    ("📦", "Package"),
    ("📚", "Books"),
    ("🧪", "Test tube"),
    ("🔒", "Lock"),
    ("🎮", "Game"),
    ("🎵", "Music"),
    ("🎬", "Movie"),
    ("🖼️", "Picture"),
    ("🛍️", "Shopping"),
    ("🔥", "Fire"),
    ("💡", "Idea"),
    ("🧩", "Puzzle"),
    ("📊", "Chart"),
    ("🧠", "Brain"),
    ("🦄", "Unicorn"),
    ("🐙", "Octopus"),
    ("🌱", "Seedling"),
];

/// "folder-code" → "Folder Code".
fn title_case(name: &str) -> String {
    name.split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---- Monogram and colors ----

/// T3's `projectMonogram`: the first glyph of the first word, then its first digit, the last
/// word's first glyph, or the word's last glyph; one glyph for CJK scripts; "PR" for none.
pub(crate) fn monogram(name: &str) -> String {
    crate::project_monogram::project_monogram(name)
}

/// T3's automatic color: a hash of the lowercased name over the 18 colors.
pub(crate) fn auto_color(name: &str) -> &'static str {
    let seed = name.trim().to_lowercase();
    let seed = if seed.is_empty() {
        "project".into()
    } else {
        seed
    };
    let index = seed.chars().fold(0u64, |i, c| {
        (i * 31 + c as u64) % PROJECT_ICON_COLORS.len() as u64
    });
    PROJECT_ICON_COLORS[index as usize]
}

/// Tailwind's 600 (light), 400 (dark) and 500 (swatch) shades, as T3's classes use them.
fn shades(color: &str) -> [&'static str; 3] {
    match color {
        "gray" => ["#4b5563", "#9ca3af", "#6b7280"],
        "red" => ["#dc2626", "#f87171", "#ef4444"],
        "orange" => ["#ea580c", "#fb923c", "#f97316"],
        "amber" => ["#d97706", "#fbbf24", "#f59e0b"],
        "yellow" => ["#ca8a04", "#facc15", "#eab308"],
        "lime" => ["#65a30d", "#a3e635", "#84cc16"],
        "green" => ["#16a34a", "#4ade80", "#22c55e"],
        "emerald" => ["#059669", "#34d399", "#10b981"],
        "teal" => ["#0d9488", "#2dd4bf", "#14b8a6"],
        "cyan" => ["#0891b2", "#22d3ee", "#06b6d4"],
        "sky" => ["#0284c7", "#38bdf8", "#0ea5e9"],
        "indigo" => ["#4f46e5", "#818cf8", "#6366f1"],
        "violet" => ["#7c3aed", "#a78bfa", "#8b5cf6"],
        "purple" => ["#9333ea", "#c084fc", "#a855f7"],
        "fuchsia" => ["#c026d3", "#e879f9", "#d946ef"],
        "pink" => ["#db2777", "#f472b6", "#ec4899"],
        "rose" => ["#e11d48", "#fb7185", "#f43f5e"],
        _ => ["#2563eb", "#60a5fa", "#3b82f6"],
    }
}

pub(crate) fn icon_color(kit: &Kit, color: &str) -> Color {
    let [light, dark, _] = shades(color);
    rune::color::hex(if kit.dark { dark } else { light }).unwrap_or(Color::WHITE)
}

fn swatch(color: &str) -> Color {
    rune::color::hex(shades(color)[2]).unwrap_or(Color::WHITE)
}

/// T3's `ProjectMonogram`: the letters in a rounded tile tinted 14% with their color.
fn monogram_tile(kit: &Kit, letters: &str, color: &str, size: f32) -> El {
    let tint = icon_color(kit, color);
    let glyphs = letters.chars().count().max(1) as f32;
    col()
        .size(size, size)
        .center()
        .radius(size * 0.25)
        .fill(tint.alpha(0.14))
        .child(
            text(letters)
                .font(
                    TextStyle::new(size * if glyphs > 1.0 { 0.44 } else { 0.52 }, 700.0)
                        .lh(size * 0.7),
                )
                .color(tint),
        )
}

/// The icon that stands for a project, `size` points square (T3's `ProjectFavicon`): the one
/// the user chose, else the image found in its files, else its monogram.
pub(crate) fn project_icon(state: &AppState, kit: &Kit, project: &Project, size: f32) -> El {
    match &project.icon {
        Some(icon) => custom_icon(kit, icon, size),
        None => {
            let pixels = state.thumb(
                ochre_wire::workspace::AssetRef::Favicon {
                    project: project.id.clone(),
                    chosen: project.favicon_path.clone(),
                },
                96,
            );
            match Some(pixels).filter(|p| p.size().0 > 0) {
                Some(pixels) => el()
                    .size(size, size)
                    .radius(size * 0.25)
                    .pixels_fit(&pixels, SurfaceFit::Fit),
                None => monogram_tile(
                    kit,
                    &monogram(&project.name),
                    auto_color(&project.name),
                    size,
                ),
            }
        }
    }
}

pub(crate) fn custom_icon(kit: &Kit, icon: &ProjectIcon, size: f32) -> El {
    match icon {
        ProjectIcon::Lucide { name, color } => col().size(size, size).center().child(glyph(
            lucide_icon(name).unwrap_or(&icons::FOLDER),
            size,
            icon_color(kit, color),
        )),
        ProjectIcon::Emoji { emoji } => col()
            .size(size, size)
            .center()
            .child(text(emoji.as_str()).font(TextStyle::new(size * 0.85, 400.0).lh(size))),
        ProjectIcon::Monogram { text, color } => monogram_tile(kit, text, color, size),
    }
}

/// The settings row's description of the icon (T3's "Project icon" row).
fn icon_summary(project: &Project) -> String {
    match (&project.icon, &project.favicon_path) {
        (Some(ProjectIcon::Lucide { name, color }), _) => format!("{name} \u{b7} {color}"),
        (Some(ProjectIcon::Monogram { text, color }), _) => format!("{text} \u{b7} {color}"),
        (Some(ProjectIcon::Emoji { emoji }), _) => emoji.clone(),
        (None, Some(path)) => path.clone(),
        (None, None) => t!("Automatic"),
    }
}

// ---- Project pickers ----

/// Projects as T3's pickers list them: archived ones left out, pinned ones first, and "No
/// project" never among them (it has its own row where a picker offers it).
pub(crate) fn pickable(state: &AppState) -> Vec<&Project> {
    let mut out = pickable_with_scratch(state);
    out.retain(|p| !state.is_scratch(&p.id));
    out
}

/// [`pickable`] with "No project" in its place, for the pickers that position its row.
pub(crate) fn pickable_with_scratch(state: &AppState) -> Vec<&Project> {
    let mut out: Vec<&Project> = state
        .projects
        .iter()
        .filter(|p| p.archived_at.is_none())
        .collect();
    state.sort_projects(&mut out);
    out
}

impl AppState {
    /// T3's `sidebarProjectSortOrder`: pinned projects first, then by the time of the last user
    /// message (or thread creation), or as the projects were added with "Manual".
    pub(crate) fn sort_projects(&self, projects: &mut [&Project]) {
        use ochre_wire::settings::ProjectSortOrder;
        let order = self.settings.project_sort_order;
        if order == ProjectSortOrder::Manual {
            projects.sort_by_key(|p| p.pinned_at.is_none());
            return;
        }
        let stamp = |p: &Project| {
            self.threads
                .iter()
                .filter(|s| s.thread.project_id == p.id)
                .map(|s| match order {
                    ProjectSortOrder::CreatedAt => s.thread.created_at,
                    // Ochre has always ranked by the thread's last activity.
                    _ => s
                        .thread
                        .updated_at
                        .max(s.latest_user_message_at.unwrap_or(0)),
                })
                .max()
                .unwrap_or(p.created_at)
        };
        projects.sort_by_cached_key(|p| (p.pinned_at.is_none(), std::cmp::Reverse(stamp(p))));
    }
}

// ---- The icon picker dialog (T3's `ProjectIconPickerDialog`) ----

pub(crate) struct IconPicker {
    /// `None` for a thread group's icon.
    project: Option<ProjectId>,
    project_name: String,
    /// 0 Icons, 1 Emoji, 2 Monogram.
    tab: usize,
    icon: String,
    color: String,
    emoji: String,
    pub(crate) search: TextEdit,
    pub(crate) custom_emoji: TextEdit,
    pub(crate) letters: TextEdit,
    /// Something was picked since it opened.
    pub(crate) touched: bool,
}

impl IconPicker {
    fn new(project: &Project) -> Self {
        Self {
            project: Some(project.id.clone()),
            ..Self::for_name(&project.name, project.icon.as_ref())
        }
    }

    pub(crate) fn for_name(name: &str, icon: Option<&ProjectIcon>) -> Self {
        let auto = auto_color(name).to_owned();
        let (tab, icon, color, emoji, letters) = match icon {
            Some(ProjectIcon::Lucide { name, color }) => {
                (0, name.clone(), color.clone(), "💻".into(), monogram(name))
            }
            Some(ProjectIcon::Emoji { emoji }) => {
                (1, "folder-code".into(), auto, emoji.clone(), monogram(name))
            }
            Some(ProjectIcon::Monogram { text, color }) => (
                2,
                "folder-code".into(),
                color.clone(),
                "💻".into(),
                text.clone(),
            ),
            None => (0, "folder-code".into(), auto, "💻".into(), monogram(name)),
        };
        let mut edit = TextEdit::default();
        edit.replace_text(&letters);
        IconPicker {
            project: None,
            project_name: name.to_owned(),
            tab,
            icon,
            color,
            emoji,
            search: TextEdit::default(),
            custom_emoji: TextEdit::default(),
            letters: edit,
            touched: false,
        }
    }

    /// The letters typed, as T3 keeps them: trimmed, uppercased, one or two letters or digits.
    fn valid_letters(&self) -> Option<String> {
        let t = self.letters.text.trim().to_uppercase();
        let n = t.chars().count();
        ((1..=2).contains(&n) && t.chars().all(char::is_alphanumeric)).then_some(t)
    }

    pub(crate) fn chosen(&self) -> Option<ProjectIcon> {
        match self.tab {
            0 => Some(ProjectIcon::Lucide {
                name: self.icon.clone(),
                color: self.color.clone(),
            }),
            1 => Some(ProjectIcon::Emoji {
                emoji: self.emoji.clone(),
            }),
            _ => self.valid_letters().map(|text| ProjectIcon::Monogram {
                text,
                color: self.color.clone(),
            }),
        }
    }
}

/// The first emoji in pasted text (T3's `firstEmoji`): a pictograph, a flag or a keycap, with
/// the joiners and selectors that follow it.
fn first_emoji(text: &str) -> Option<String> {
    let chars: Vec<char> = text.trim().chars().collect();
    let first = *chars.first()?;
    let code = first as u32;
    let regional = |c: char| (0x1F1E6..=0x1F1FF).contains(&(c as u32));
    if regional(first) {
        return chars
            .get(1)
            .filter(|c| regional(**c))
            .map(|second| format!("{first}{second}"));
    }
    let keycap = first.is_ascii_digit() || first == '#' || first == '*';
    let pictograph = matches!(code, 0x2190..=0x2BFF | 0x1F000..=0x1FAFF)
        || first == '\u{a9}'
        || first == '\u{ae}';
    if !pictograph && !keycap {
        return None;
    }
    let mut out = String::from(first);
    let mut joined = false;
    for &c in &chars[1..] {
        let extends = matches!(c as u32, 0xFE0F | 0x20E3 | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F);
        if extends || c == '\u{200d}' || joined {
            joined = c == '\u{200d}';
            out.push(c);
        } else {
            break;
        }
    }
    if keycap && !out.contains('\u{20e3}') {
        return None;
    }
    Some(out)
}

const CELL: f32 = 40.0;
const COLUMNS: usize = 10;

fn grid(cells: Vec<El>) -> El {
    let mut g = col().w_full().gap(4.0);
    let mut cells = cells.into_iter().peekable();
    while cells.peek().is_some() {
        let line: Vec<El> = cells.by_ref().take(COLUMNS).collect();
        g = g.child(row().gap(4.0).children(line));
    }
    g
}

fn cell(kit: &Kit, key: String, label: String, selected: bool, child: El) -> El {
    col()
        .key(key)
        .role("radio")
        .label(label.clone())
        .help(label)
        .focusable(true)
        .size(CELL, CELL)
        .center()
        .radius(kit.radius.md)
        .border(
            1.0,
            if selected {
                kit.c.border_strong
            } else {
                Color::TRANSPARENT
            },
        )
        .fill(if selected {
            kit.c.layer_03
        } else {
            Color::TRANSPARENT
        })
        .hover(kit.c.hover)
        .child(child)
}

/// The icon fields on screen: a thread group's while its dialog is open, else a project's.
fn open_picker(state: &mut AppState) -> Option<&mut IconPicker> {
    let asking = crate::groups_ui::asking(state);
    let place = asking.map_or_else(|| state.place.clone(), |s| s.place.clone());
    let state = state.at_mut(&place)?;
    match state.extra.groups.dialog.as_mut() {
        Some(dialog) => dialog.picker.as_mut(),
        None => state.icon_picker.as_mut(),
    }
}

/// [`open_picker`] for a pick, which makes the fields count.
fn picker_mut(state: &mut AppState) -> Option<&mut IconPicker> {
    let picker = open_picker(state)?;
    picker.touched = true;
    Some(picker)
}

pub(crate) fn icon_picker_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(p) = &state.icon_picker else {
        return;
    };
    let body = icon_fields(kit, p).px(16.0);
    let can_save = p.chosen().is_some();
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.icon_picker = None)
                .build(kit),
        )
        .child(
            Button::new(jsx!("Save icon"))
                .disabled(!can_save)
                .on_press(|state: &mut AppState| state.save_project_icon())
                .build(kit)
                .key("icon-save"),
        );
    Dialog::new("project-icon-picker", t!("Choose project icon"))
        .description(jsx!("Choose an icon, emoji, or monogram."))
        .width(512.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.icon_picker = None)
        .child(body)
        .child(actions)
        .build(kit, overlays);
}

/// The icon type, color and choices, for a project's icon and a thread group's.
pub(crate) fn icon_fields(kit: &Kit, p: &IconPicker) -> El {
    let tabs = SegmentedControl::new(
        &[&jsx!("Icons"), &jsx!("Emoji"), &jsx!("Monogram")],
        Some(p.tab),
    )
    .label(t!("Icon type"))
    .fit()
    .on_pick(|state: &mut AppState, i, _| {
        if let Some(p) = picker_mut(state) {
            p.tab = i;
        }
    })
    .build(kit);
    let mut body = col().w_full().gap(12.0).child(tabs);
    if p.tab != 1 {
        let swatches: Vec<El> = PROJECT_ICON_COLORS
            .iter()
            .map(|c| {
                let chosen = p.color == *c;
                let label = title_case(c);
                col()
                    .key(format!("icon-color-{c}"))
                    .role("radio")
                    .label(label.clone())
                    .help(label)
                    .focusable(true)
                    .size(tap(24.0), tap(24.0))
                    .center()
                    .radius(12.0)
                    .border(
                        2.0,
                        if chosen {
                            kit.c.text_base.alpha(0.64)
                        } else {
                            Color::TRANSPARENT
                        },
                    )
                    .on_press(move |state: &mut AppState| {
                        if let Some(p) = picker_mut(state) {
                            p.color = (*c).to_owned();
                        }
                    })
                    .child(el().size(16.0, 16.0).radius(8.0).fill(swatch(c)))
            })
            .collect();
        body = body.child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(jsx!("Color"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_muted),
                )
                .child(
                    row()
                        .label(t!("Icon color"))
                        .gap(2.0)
                        .wrap()
                        .children(swatches),
                ),
        );
    }
    let tint = icon_color(kit, &p.color);
    match p.tab {
        0 => {
            let query = p.search.text.trim().to_lowercase().replace(' ', "-");
            let names: Vec<&str> = if query.is_empty() {
                SUGGESTED_ICONS.to_vec()
            } else {
                lucide()
                    .iter()
                    .map(|(n, _)| *n)
                    .filter(|n| n.contains(&query))
                    .take(60)
                    .collect()
            };
            let cells: Vec<El> = names
                .iter()
                .filter_map(|name| Some((*name, lucide_icon(name)?)))
                .map(|(name, icon)| {
                    let owned = name.to_owned();
                    cell(
                        kit,
                        format!("icon-lucide-{name}"),
                        title_case(name),
                        p.icon == name,
                        glyph(icon, 20.0, tint),
                    )
                    .on_press(move |state: &mut AppState| {
                        if let Some(p) = picker_mut(state) {
                            p.icon = owned.clone();
                        }
                    })
                })
                .collect();
            let list = if cells.is_empty() {
                col().w_full().h(256.0).center().child(
                    text(jsx!("No icons found."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                )
            } else {
                col()
                    .key("icon-grid")
                    .w_full()
                    .h(256.0)
                    .scroll(ScrollSpec::default())
                    .child(grid(cells))
            };
            body = body
                .child(
                    TextInput::new(&p.search)
                        .label(t!("Search Lucide icons"))
                        .placeholder(t!("Search all Lucide icons"))
                        .width(None)
                        .on_edit(|state: &mut AppState| {
                            &mut open_picker(state).expect("icon picker").search
                        })
                        .build(kit)
                        .key("icon-search"),
                )
                .child(list);
        }
        1 => {
            let cells: Vec<El> = EMOJIS
                .iter()
                .map(|(emoji, label)| {
                    cell(
                        kit,
                        format!("icon-emoji-{label}"),
                        (*label).to_owned(),
                        p.emoji == *emoji,
                        text(*emoji).font(TextStyle::new(20.0, 400.0).lh(24.0)),
                    )
                    .on_press(move |state: &mut AppState| {
                        if let Some(p) = picker_mut(state) {
                            p.emoji = (*emoji).to_owned();
                        }
                    })
                })
                .collect();
            body = body.child(grid(cells)).child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(
                        text(jsx!("Or paste any emoji"))
                            .font(kit.ty.small_medium)
                            .color(kit.c.text_muted),
                    )
                    .child(
                        TextInput::new(&p.custom_emoji)
                            .label(t!("Custom emoji"))
                            .placeholder(t!("Paste an emoji"))
                            .width(None)
                            .on_edit(|state: &mut AppState| {
                                &mut open_picker(state).expect("icon picker").custom_emoji
                            })
                            .on_change(|state: &mut AppState, _| {
                                if let Some(p) = picker_mut(state)
                                    && let Some(e) = first_emoji(&p.custom_emoji.text)
                                {
                                    p.emoji = e;
                                }
                            })
                            .build(kit)
                            .key("icon-custom-emoji"),
                    ),
            );
        }
        _ => {
            let letters = p
                .valid_letters()
                .unwrap_or_else(|| monogram(&p.project_name));
            body = body.child(
                row()
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .child(
                        col()
                            .grow(1.0)
                            .gap(6.0)
                            .child(
                                text(jsx!("Letters"))
                                    .font(kit.ty.small_medium)
                                    .color(kit.c.text_base),
                            )
                            .child(
                                TextInput::new(&p.letters)
                                    .label(jsx!("Letters"))
                                    .width(None)
                                    .on_edit(|state: &mut AppState| {
                                        &mut open_picker(state).expect("icon picker").letters
                                    })
                                    .on_change(|state: &mut AppState, _| {
                                        picker_mut(state);
                                    })
                                    .build(kit)
                                    .key("icon-letters"),
                            )
                            .child(
                                text(jsx!("One or two letters or numbers."))
                                    .font(kit.ty.small)
                                    .color(if p.valid_letters().is_some() {
                                        kit.c.text_muted
                                    } else {
                                        kit.c.danger.fg
                                    }),
                            ),
                    )
                    .child(monogram_tile(kit, &letters, &p.color, 48.0)),
            );
        }
    }
    body
}

// ---- The image picker (T3's `ProjectFaviconPickerDialog`) ----

pub(crate) struct FaviconPicker {
    project: ProjectId,
    /// The project's folder, where the file dialog starts (the window's machine hosts it until S16).
    root: String,
    pub(crate) query: TextEdit,
    /// The image files the last query found, by query: the dialog paints from it.
    found: std::sync::Mutex<Option<(String, Option<Vec<String>>)>>,
}

fn is_image(path: &str) -> bool {
    Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .is_some_and(|e| ochre_wire::workspace::ICON_EXTENSIONS.contains(&e.as_str()))
}

pub(crate) fn favicon_picker_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(f) = &state.favicon_picker else {
        return;
    };
    let query = f.query.text.trim().to_owned();
    let mut cached = f.found.lock().unwrap_or_else(|e| e.into_inner());
    if cached.as_ref().is_none_or(|(q, _)| *q != query) {
        // Asked once per query; the dialog paints what it has until the host answers.
        let previous = cached.take().and_then(|(_, images)| images);
        *cached = Some((query.clone(), previous));
        let project = f.project.clone();
        state.call_then::<ochre_wire::method::WorkspaceSearch>(
            ochre_wire::workspace::SearchParams {
                root: ochre_wire::workspace::Root::project(project),
                query: query.clone(),
                kind: Some(ochre_wire::EntryKind::File),
                limit: 2000,
            },
            move |state, found| {
                let images: Vec<String> = found
                    .map(|s| s.entries)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|e| e.path)
                    .filter(|p| is_image(p))
                    .take(200)
                    .collect();
                if let Some(f) = state.favicon_picker.as_ref() {
                    let mut cached = f.found.lock().unwrap_or_else(|e| e.into_inner());
                    if cached.as_ref().is_some_and(|(q, _)| *q == query) {
                        *cached = Some((query, Some(images)));
                    }
                }
            },
        );
    }
    let loaded = cached.as_ref().is_some_and(|(_, images)| images.is_some());
    let images: Vec<&str> = cached
        .iter()
        .flat_map(|(_, images)| images.iter().flatten().map(String::as_str))
        .collect();
    let mut list = col().w_full().gap(2.0);
    if images.is_empty() && loaded {
        list = list.child(
            el().w_full().padding(16.0).center().child(
                text(if f.query.text.trim().is_empty() {
                    t!("No image files found.")
                } else {
                    t!("No matching image files.")
                })
                .font(kit.ty.small)
                .color(kit.c.text_muted),
            ),
        );
    }
    for (i, rel) in images.iter().enumerate() {
        let pixels = state.thumb(
            ochre_wire::workspace::AssetRef::Workspace {
                root: ochre_wire::workspace::Root::project(f.project.clone()),
                path: (*rel).to_owned(),
            },
            48,
        );
        let name = rel.rsplit('/').next().unwrap_or(rel).to_owned();
        let path = (*rel).to_owned();
        list = list.child(
            row()
                .key(format!("favicon-file-{i}"))
                .role("option")
                .label(name.clone())
                .focusable(true)
                .w_full()
                .h(tap(40.0))
                .px(10.0)
                .gap(10.0)
                .center_y()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.set_project_favicon(Some(path.clone())))
                .child(el().size(20.0, 20.0).pixels_fit(&pixels, SurfaceFit::Fit))
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(text(name).font(kit.ty.ui).color(kit.c.text_base).truncate())
                        .child(
                            text(*rel)
                                .font(kit.ty.small)
                                .color(kit.c.text_muted)
                                .truncate(),
                        ),
                ),
        );
    }
    let explorer = crate::browser_capture::system_picker_label();
    let dir = f.root.clone();
    // The system's file dialog shows this machine's files; a page picks from the list above.
    let local = state.platform.capabilities().local_files;
    let footer = row().w_full().padding(12.0).gap(8.0).justify_end().child(
        Button::new(explorer)
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press_tx(move |_: &mut AppState, tx: &mut Tx| {
                let options = rune::FileDialogOptions {
                    title: t!("Choose project icon"),
                    directory: Some(std::path::PathBuf::from(&dir)),
                    ..Default::default()
                };
                crate::dialogs::open_file(tx, options, |state, picked| match picked {
                    Ok(Some(path)) => {
                        state.set_project_favicon(Some(path.to_string_lossy().into_owned()))
                    }
                    Ok(None) => {}
                    Err(e) => state.toast(
                        t!("Could not open image picker"),
                        Some(e),
                        true,
                        ochre_wire::source_control::Cta::None,
                    ),
                });
            })
            .build(kit)
            .key("favicon-browse"),
    );
    let dialog = Dialog::new("project-favicon-picker", t!("Choose project icon"))
        .width(520.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.favicon_picker = None)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .px(12.0)
                .child(
                    TextInput::new(&f.query)
                        .label(t!("Choose project icon"))
                        .placeholder(t!("Search image files\u{2026}"))
                        .width(None)
                        .on_edit(|state: &mut AppState| {
                            &mut state.favicon_picker.as_mut().expect("favicon picker").query
                        })
                        .build(kit)
                        .key("favicon-search"),
                )
                .child(
                    col()
                        .key("favicon-list")
                        .w_full()
                        .max_h(320.0)
                        .scroll(ScrollSpec::default())
                        .child(list),
                ),
        );
    match local {
        true => dialog.child(footer),
        false => dialog,
    }
    .build(kit, overlays);
}

// ---- Remove project (T3's Danger row) ----

pub(crate) fn remove_project_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some(id) = &state.remove_project_confirm else {
        return;
    };
    let Some(project) = state.projects.iter().find(|p| &p.id == id) else {
        return;
    };
    let threads = state
        .threads
        .iter()
        .filter(|s| &s.thread.project_id == id && !s.thread.archived)
        .count();
    let title = match threads {
        0 => t!("Remove project \"{label}\"?", label = project.name),
        count => t!(
            "{count, plural, one {Remove project \"{label}\" and delete its {count} thread?} other {Remove project \"{label}\" and delete its {count} threads?}}",
            count = count,
            label = project.name
        ),
    };
    let threads_line = if threads > 0 {
        t!(
            "Those threads and any archived threads are deleted from Ochre. Provider sessions are kept."
        )
    } else {
        t!("Any archived threads are deleted from Ochre. Provider sessions are kept.")
    };
    let description = t!(
        "Path: {root}\n{threads_line}\nThis removes only the project entries, not the files on disk.\nThis action cannot be undone.",
        root = project.root,
        threads_line = threads_line
    );
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.remove_project_confirm = None)
                .build(kit),
        )
        .child(
            Button::new(t!("Remove project"))
                .variant(ButtonVariant::Danger)
                .on_press(|state: &mut AppState| state.remove_project())
                .build(kit)
                .key("remove-project-confirm"),
        );
    Dialog::new("remove-project", title)
        .description(description)
        .width(480.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.remove_project_confirm = None)
        .child(actions)
        .build(kit, overlays);
}

// ---- Settings: scope and the Projects page ----

/// T3's `SettingsScopeSentence`: "Applying settings for [project]".
pub(crate) fn scope_sentence(state: &AppState, kit: &Kit) -> El {
    // A menu item needs a non-empty id.
    let mut items = vec![("all".to_owned(), t!("All projects"))];
    let mut ordered: Vec<&Project> = state.projects.iter().collect();
    ordered.sort_by_key(|p| (p.archived_at.is_some(), p.pinned_at.is_none()));
    items.extend(ordered.iter().map(|p| {
        let label = if p.archived_at.is_some() {
            format!(
                "{} \u{b7} {}",
                p.name,
                t!("Archived", context = "project state")
            )
        } else {
            p.name.clone()
        };
        (p.id.as_str().to_owned(), label)
    }));
    let current = state
        .settings_project
        .as_ref()
        .map_or_else(|| "all".to_owned(), |p| p.as_str().to_owned());
    let shown = items
        .iter()
        .find(|(id, _)| *id == current)
        .map_or_else(|| t!("All projects"), |(_, l)| l.clone());
    let project = state
        .settings_project
        .as_ref()
        .and_then(|id| state.projects.iter().find(|p| &p.id == id));
    let mut button = row()
        .key("settings-scope-project")
        .role("button")
        .label(t!("Project scope"))
        .focusable(true)
        .h(tap(28.0))
        .px(8.0)
        .gap(6.0)
        .center_y()
        .select_box(kit)
        .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
            state.show_menu(
                tx,
                rune::PopupMenu::picker(items.clone(), &current),
                "settings-scope-project",
                |state: &mut AppState, picked, _| {
                    if let Some(id) = picked {
                        let project = state
                            .projects
                            .iter()
                            .find(|p| p.id.as_str() == id)
                            .map(|p| p.id.clone());
                        state.set_settings_project(project);
                    }
                },
            );
        });
    if let Some(p) = project {
        button = button.child(project_icon(state, kit, p, 14.0));
    }
    button = button
        .child(text(shown).font(kit.ty.ui_medium).color(kit.c.text_base))
        .child(rune::icon(&icons::CHEVRON_DOWN, 12.0).color(kit.c.icon_faint));
    crate::layout::flow(row())
        .w_full()
        .gap(8.0)
        .center_y()
        .child(
            text(t!("Applying settings for"))
                .font(kit.ty.ui)
                .color(kit.c.text_muted),
        )
        .child(button)
}

/// T3's Projects settings page: a project's name, icon, pin and archive, and removing it; with
/// every project in scope, the list to pick one from.
pub(crate) fn projects_page(
    state: &AppState,
    kit: &Kit,
    section: impl Fn(&Kit, &str, &str, Vec<El>) -> El,
    row_of: impl Fn(&Kit, &str, Option<&str>, El) -> El,
) -> El {
    let Some(project) = state
        .settings_project
        .as_ref()
        .and_then(|id| state.projects.iter().find(|p| &p.id == id))
    else {
        let mut rows = vec![];
        if state.projects.is_empty() {
            rows.push(
                el().w_full().padding(16.0).child(
                    text(t!("Add a project from the sidebar to configure it here."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                ),
            );
        }
        for p in &state.projects {
            let id = p.id.clone();
            rows.push(
                row()
                    .key(format!("settings-project-{}", p.id))
                    .role("button")
                    .label(p.name.clone())
                    .focusable(true)
                    .w_full()
                    .px(16.0)
                    .py(10.0)
                    .gap(10.0)
                    .center_y()
                    .hover(kit.c.hover)
                    .on_press(move |state: &mut AppState| {
                        state.set_settings_project(Some(id.clone()))
                    })
                    .child(project_icon(state, kit, p, 16.0))
                    .child(
                        text(p.name.clone())
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text(p.root.clone())
                            .font(kit.ty.small)
                            .color(kit.c.text_muted)
                            .truncate()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    ),
            );
        }
        return section(
            kit,
            &t!("Projects"),
            &t!("Choose a project to manage its name, icon, checkouts and actions."),
            rows,
        );
    };
    let scratch = state.is_scratch(&project.id);
    let name_input = TextInput::new(&state.project_name_edit)
        .label(t!("Project name"))
        .width(Some(256.0))
        .on_edit(|state: &mut AppState| &mut state.project_name_edit)
        .on_submit(|state: &mut AppState, _| state.save_project_name())
        .on_blur(|state: &mut AppState, _| state.save_project_name())
        .build(kit)
        .key("settings-project-name");
    // T3 brings back the built-in name of "No project" with a reset beside the field.
    let name = if scratch && project.name != crate::scratch_ui::NO_PROJECT {
        row().gap(8.0).center_y().child(name_input).child(
            el().key("settings-project-name-reset")
                .role("button")
                .label(t!("Reset project name to default"))
                .help(t!("Reset project name to default"))
                .focusable(true)
                .size(tap(28.0), tap(28.0))
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(|state: &mut AppState| {
                    state
                        .project_name_edit
                        .replace_text(crate::scratch_ui::NO_PROJECT);
                    state.patch_settings_project(
                        ProjectPatch {
                            name: Some(crate::scratch_ui::NO_PROJECT.to_owned()),
                            ..Default::default()
                        },
                        t!("Failed to rename project"),
                    )
                })
                .child(glyph(&icons::UNDO, 14.0, kit.c.icon_faint)),
        )
    } else {
        name_input
    };
    let automatic = if scratch {
        project.favicon_path.is_none()
            && project.icon.as_ref() == Some(&crate::scratch_ui::default_icon())
    } else {
        project.icon.is_none() && project.favicon_path.is_none()
    };
    let mut icon_controls = row()
        .gap(8.0)
        .center_y()
        .child(project_icon(state, kit, project, 24.0))
        .child(
            Button::new(t!("Choose icon"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| state.open_icon_picker())
                .build(kit)
                .label(t!("Choose a project icon"))
                .key("settings-project-choose-icon"),
        )
        .child(
            Button::new(jsx!("Choose file"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| state.open_favicon_picker())
                .build(kit)
                .label(t!("Choose a project icon file"))
                .key("settings-project-choose-file"),
        );
    if !automatic {
        icon_controls = icon_controls.child(
            el().key("settings-project-icon-reset")
                .role("button")
                .label(t!("Reset project icon to default"))
                .help(t!("Reset project icon to default"))
                .focusable(true)
                .size(tap(28.0), tap(28.0))
                .center()
                .radius(kit.radius.md)
                .hover(kit.c.hover)
                .on_press(|state: &mut AppState| state.reset_project_icon())
                .child(glyph(&icons::UNDO, 14.0, kit.c.icon_faint)),
        );
    }
    let pinned = project.pinned_at.is_some();
    let archived = project.archived_at.is_some();
    let note = row()
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .center_y()
        .radius(kit.radius.lg)
        .fill(kit.c.layer_02)
        .child(glyph(&icons::INFO, 14.0, kit.c.icon_faint))
        .child(
            text(jsx!("Can't find a setting? Keep this project picked above and hop to any other settings page."))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .wrap()
                .grow(1.0)
                .shrink()
                .min_w(0.0),
        );
    col()
        .w_full()
        .gap(24.0)
        .child(note)
        .child(section(
            kit,
            &t!("Project"),
            &t!("Its name, icon and place in project pickers."),
            vec![
                row_of(
                    kit,
                    &t!("Name"),
                    Some(&t!(
                        "The shared name for this project group in the sidebar and thread lists."
                    )),
                    name,
                ),
                row_of(
                    kit,
                    &t!("Project icon"),
                    Some(&icon_summary(project)),
                    icon_controls,
                ),
                row_of(
                    kit,
                    &t!("Pin"),
                    Some(&t!("Pinned projects come first in project pickers.")),
                    Switch::new(pinned)
                        .web()
                        .label(t!("Pin project"))
                        .hide_label()
                        .on_toggle(move |state: &mut AppState| {
                            state.patch_settings_project(
                                ProjectPatch {
                                    pinned: Some(!pinned),
                                    ..Default::default()
                                },
                                if pinned {
                                    t!("Failed to unpin project")
                                } else {
                                    t!("Failed to pin project")
                                },
                            )
                        })
                        .build(kit)
                        .key("settings-project-pin"),
                ),
                row_of(
                    kit,
                    &t!("Archive"),
                    Some(&if archived {
                        t!("Hidden from project pickers. Threads and files are kept.")
                    } else {
                        t!("Hides the project from project pickers. Threads and files are kept.")
                    }),
                    Button::new(if archived {
                        t!("Unarchive")
                    } else {
                        t!("Archive")
                    })
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Small)
                    .on_press(move |state: &mut AppState| {
                        state.patch_settings_project(
                            ProjectPatch {
                                archived: Some(!archived),
                                ..Default::default()
                            },
                            if archived {
                                t!("Failed to unarchive project")
                            } else {
                                t!("Failed to archive project")
                            },
                        )
                    })
                    .build(kit)
                    .key("settings-project-archive"),
                ),
            ]
            .into_iter()
            .chain((!scratch).then(|| {
                row_of(
                    kit,
                    &t!("Grouping rule"),
                    Some(&t!(
                        "Grouping rule decides how each checkout joins project groups in the sidebar. Changing it can move a checkout to a different project."
                    )),
                    crate::project_groups::rule_select(state, kit, project),
                )
            }))
            .collect(),
        ))
        .children((!scratch).then(|| {
            crate::repositories_ui::settings_section(state, kit, project, &section, &row_of)
        }))
        .children(if scratch {
            None
        } else {
            crate::repositories_ui::layout_section(state, kit, project, &section, &row_of)
        })
        .child(section(
            kit,
            &t!("Danger"),
            &t!("Removing a project cannot be undone."),
            vec![row_of(
                kit,
                &t!("Remove project"),
                Some(&t!(
                    "Deletes the project entry and its threads. Files on disk are not touched."
                )),
                Button::new(t!("Remove project"))
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState| {
                        state.remove_project_confirm = state.settings_project.clone();
                    })
                    .build(kit)
                    .key("settings-project-remove"),
            )],
        ))
}

// ---- Behavior ----

impl AppState {
    /// Picks the project whose settings the settings pages show (`None`: every project).
    pub(crate) fn set_settings_project(&mut self, project: Option<ProjectId>) {
        self.settings_project = project;
        let name = self
            .settings_project
            .as_ref()
            .and_then(|id| self.projects.iter().find(|p| &p.id == id))
            .map(|p| p.name.clone())
            .unwrap_or_default();
        self.project_name_edit.replace_text(&name);
        self.reseed_scoped_edits();
    }

    fn settings_project_ref(&self) -> Option<&Project> {
        let id = self.settings_project.as_ref()?;
        self.projects.iter().find(|p| &p.id == id)
    }

    pub(crate) fn patch_settings_project(&mut self, patch: ProjectPatch, failure: String) {
        let Some(id) = self.settings_project.clone() else {
            return;
        };
        self.patch_project(id, patch, failure);
    }

    pub(crate) fn patch_project(&mut self, id: ProjectId, patch: ProjectPatch, failure: String) {
        let client = self.client.clone();
        self.spawn_message(async move {
            match client
                .call::<ochre_wire::method::ProjectUpdate>(ochre_wire::projects::UpdateParams {
                    project_id: id,
                    patch,
                })
                .await
            {
                Ok(_) => Incoming::Done,
                Err(e) => Incoming::Toast {
                    title: failure,
                    description: Some(crate::client_calls::engine_text(&e)),
                },
            }
        });
    }

    pub(crate) fn save_project_name(&mut self) {
        let Some(project) = self.settings_project_ref() else {
            return;
        };
        let (id, current) = (project.id.clone(), project.name.clone());
        let typed = self.project_name_edit.text.trim().to_owned();
        if typed == current {
            return;
        }
        if typed.is_empty() {
            self.project_name_edit.replace_text(&current);
            self.toast(
                t!("Project title cannot be empty"),
                None,
                true,
                ochre_wire::source_control::Cta::None,
            );
            return;
        }
        self.patch_project(
            id,
            ProjectPatch {
                name: Some(typed),
                ..Default::default()
            },
            t!("Failed to rename project"),
        );
    }

    pub(crate) fn open_icon_picker(&mut self) {
        if let Some(p) = self.settings_project_ref() {
            self.icon_picker = Some(IconPicker::new(p));
        }
    }

    pub(crate) fn save_project_icon(&mut self) {
        let Some(picker) = self.icon_picker.take() else {
            return;
        };
        let (Some(project), Some(icon)) = (picker.project.clone(), picker.chosen()) else {
            self.icon_picker = Some(picker);
            return;
        };
        self.patch_project(
            project,
            ProjectPatch {
                icon: Some(Some(icon)),
                favicon_path: Some(None),
                ..Default::default()
            },
            t!("Failed to update project icon"),
        );
    }

    pub(crate) fn reset_project_icon(&mut self) {
        let scratch = self
            .settings_project
            .as_ref()
            .is_some_and(|id| self.is_scratch(id));
        self.patch_settings_project(
            ProjectPatch {
                icon: Some(scratch.then(crate::scratch_ui::default_icon)),
                favicon_path: Some(None),
                ..Default::default()
            },
            t!("Failed to update project icon"),
        );
    }

    pub(crate) fn open_favicon_picker(&mut self) {
        if let Some(p) = self.settings_project_ref() {
            self.favicon_picker = Some(FaviconPicker {
                project: p.id.clone(),
                root: p.root.clone(),
                query: TextEdit::default(),
                found: Default::default(),
            });
        }
    }

    pub(crate) fn set_project_favicon(&mut self, path: Option<String>) {
        let Some(picker) = self.favicon_picker.take() else {
            return;
        };
        self.patch_project(
            picker.project,
            ProjectPatch {
                icon: Some(None),
                favicon_path: Some(path),
                ..Default::default()
            },
            t!("Failed to update project icon"),
        );
    }

    pub(crate) fn remove_project(&mut self) {
        let Some(id) = self.remove_project_confirm.take() else {
            return;
        };
        if self.settings_project.as_ref() == Some(&id) {
            self.set_settings_project(None);
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            match client
                .call::<ochre_wire::method::ProjectDelete>(ochre_wire::projects::ProjectParams {
                    project_id: id,
                })
                .await
            {
                Ok(_) => Incoming::Done,
                Err(e) => Incoming::Toast {
                    title: t!("Failed to remove project"),
                    description: Some(crate::client_calls::engine_text(&e)),
                },
            }
        });
    }

    /// T3's "Pin project" / "Unpin project" on a project.
    pub(crate) fn toggle_project_pin(&mut self, id: ProjectId) {
        let pinned = self
            .projects
            .iter()
            .find(|p| p.id == id)
            .is_some_and(|p| p.pinned_at.is_some());
        self.pin_project(id, !pinned);
    }

    pub(crate) fn pin_project(&mut self, id: ProjectId, pin: bool) {
        self.patch_project(
            id,
            ProjectPatch {
                pinned: Some(pin),
                ..Default::default()
            },
            if pin {
                t!("Failed to pin project")
            } else {
                t!("Failed to unpin project")
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monograms_and_colors_follow_t3() {
        assert_eq!(monogram("t3coderust"), "T3");
        assert_eq!(monogram("Ochre UI"), "OU");
        assert_eq!(monogram("demo"), "DO");
        assert_eq!(monogram("a"), "AA");
        assert_eq!(monogram("  "), "PR");
        assert_eq!(monogram("東京 app"), "東");
        assert!(PROJECT_ICON_COLORS.contains(&auto_color("ochre")));
        assert_eq!(auto_color(""), auto_color("project"));
    }

    #[test]
    fn lucide_has_every_suggested_icon() {
        for name in SUGGESTED_ICONS {
            assert!(lucide_icon(name).is_some(), "{name}");
        }
        assert!(lucide().len() > 1500);
    }

    #[test]
    fn pasted_emoji_take_their_joiners() {
        assert_eq!(first_emoji("🚀 go").as_deref(), Some("🚀"));
        assert_eq!(first_emoji("👩‍💻!").as_deref(), Some("👩‍💻"));
        assert_eq!(first_emoji("🇯🇵").as_deref(), Some("🇯🇵"));
        assert_eq!(first_emoji("abc"), None);
    }
}
