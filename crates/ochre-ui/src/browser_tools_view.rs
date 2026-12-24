//! The find bar and the device toolbar of the Browser tab.

use crate::broadcast::TextInput;
use ochre_i18n::{jsx, t};
use ochre_wire::preview::{PreviewTab, VIEWPORT_PRESETS, Viewport, viewport_preset};
use rune::{El, Tx, el, row, text};
use rune_kit::{Kit, Select, SelectAppearance};

use crate::app::AppState;
use crate::icons;
use crate::view::glyph;

fn small_button(
    key: String,
    icon: &'static rune::Icon,
    label: String,
    enabled: bool,
    kit: &Kit,
    on: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .help(label)
        .size(24.0, 24.0)
        .center()
        .radius(kit.radius.md)
        .child(glyph(
            icon,
            14.0,
            if enabled {
                kit.c.icon_muted
            } else {
                kit.c.icon_faint
            },
        ));
    if enabled {
        button.focusable(true).hover(kit.c.hover).on_press_tx(on)
    } else {
        button.opacity(0.5)
    }
}

/// T3's `PreviewFindBar`: the query, "n/m", previous, next and close.
pub(crate) fn find_bar(state: &AppState, tab_id: &str, kit: &Kit) -> Option<El> {
    let find = state.browser.tools.finds.get(tab_id)?;
    let has_query = !find.edit.text.is_empty();
    let no_results = has_query && find.matches == 0 && find.active == 0 && find.searched;
    let label = if has_query && find.searched {
        format!(
            "{}/{}",
            if find.matches == 0 { 0 } else { find.active },
            find.matches
        )
    } else {
        String::new()
    };
    let can_step = find.matches > 0;
    let (a, b, c, d, e) = (
        tab_id.to_owned(),
        tab_id.to_owned(),
        tab_id.to_owned(),
        tab_id.to_owned(),
        tab_id.to_owned(),
    );
    let input = TextInput::new(&find.edit)
        .label(t!("Find in page"))
        .placeholder(t!("Find in page"))
        .plain()
        .width(None)
        .on_edit(move |state: &mut AppState| {
            &mut state
                .browser
                .tools
                .finds
                .entry(a.clone())
                .or_insert_with(|| crate::browser_tools::Find {
                    edit: rune::TextEdit::default(),
                    active: 0,
                    matches: 0,
                    searched: false,
                })
                .edit
        })
        .on_change(move |state: &mut AppState, _tx: &mut Tx| {
            state.browser_find_run(&b, true, true);
        })
        .on_key(move |state: &mut AppState, event, _tx| match event.key {
            rune::Key::Escape => {
                state.browser_find_close(&c);
                true
            }
            rune::Key::Enter => {
                state.browser_find_run(&c, !event.mods.shift, false);
                true
            }
            _ => false,
        })
        .build(kit)
        .key("browser-find-input")
        .grow(1.0);
    let (prev, next) = (d.clone(), d);
    Some(
        row()
            .key("browser-find")
            .role("search")
            .label(t!("Find in page"))
            .w_full()
            .h(36.0)
            .px(8.0)
            .gap(4.0)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
            .child(input)
            .child(
                text(label)
                    .font(kit.ty.small)
                    .color(if no_results {
                        kit.c.danger.fg
                    } else {
                        kit.c.text_muted
                    })
                    .min_w(40.0),
            )
            .child(small_button(
                "browser-find-previous".to_owned(),
                &icons::CHEVRON_UP,
                t!("Previous match"),
                can_step,
                kit,
                move |state, _| state.browser_find_run(&prev, false, false),
            ))
            .child(small_button(
                "browser-find-next".to_owned(),
                &icons::CHEVRON_DOWN,
                t!("Next match"),
                can_step,
                kit,
                move |state, _| state.browser_find_run(&next, true, false),
            ))
            .child(small_button(
                "browser-find-close".to_owned(),
                &icons::CLOSE,
                t!("Close find"),
                true,
                kit,
                move |state, _| state.browser_find_close(&e),
            )),
    )
}

fn preset_label(preset: &ochre_wire::preview::ViewportPreset) -> String {
    format!(
        "{} ({} \u{d7} {})",
        preset.label, preset.width, preset.height
    )
}

/// T3's lock: a pressed button while the viewport keeps its ratio.
fn aspect_button(
    locked: bool,
    enabled: bool,
    kit: &Kit,
    on: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    let tooltip = if locked {
        jsx!("Unlock aspect ratio")
    } else {
        jsx!("Lock aspect ratio")
    };
    let label = if locked {
        t!("Unlock viewport aspect ratio")
    } else {
        t!("Lock viewport aspect ratio")
    };
    let icon = if locked {
        &icons::LINK_2
    } else {
        &icons::UNLINK_2
    };
    let button = el()
        .key("browser-device-aspect")
        .role("button")
        .label(label)
        .help(tooltip)
        .checked(locked)
        .size(24.0, 24.0)
        .center()
        .radius(kit.radius.md)
        .child(glyph(
            icon,
            14.0,
            if locked {
                kit.c.text_base
            } else if enabled {
                kit.c.icon_muted
            } else {
                kit.c.icon_faint
            },
        ));
    let button = if locked {
        button.fill(kit.c.hover)
    } else {
        button
    };
    if enabled {
        button.focusable(true).hover(kit.c.hover).on_press_tx(on)
    } else {
        button.opacity(0.5)
    }
}

/// The rails around a device viewport (T3's `BrowserViewportResizeHandles`): left, right and
/// bottom edges and the two bottom corners, drawn beside the page in the margin the layout
/// leaves for them, so no native page window covers them.
pub(crate) fn viewport_rails(state: &AppState, tab: &PreviewTab, kit: &Kit) -> Vec<El> {
    let Some(area) = state.browser.tools.areas.get(&tab.tab_id).map(|(a, _)| *a) else {
        return Vec::new();
    };
    if tab.viewport == Viewport::Fill {
        return Vec::new();
    }
    let (bounds, _) = crate::browser_tools::page_bounds(area, &tab.viewport, tab.zoom);
    let rail = ochre_wire::preview::VIEWPORT_RESIZE_RAIL;
    let (left, top) = (bounds.x - area[0], bounds.y - area[1]);
    let (right, bottom) = (left + bounds.width, top + bounds.height);
    let active = state
        .browser
        .tools
        .rail
        .as_ref()
        .is_some_and(|r| r.is_for(&tab.tab_id));
    use ochre_wire::preview::ResizeDirection as D;
    let handles = [
        (
            D::West,
            "west",
            t!("Resize browser viewport from left edge"),
            rune::Cursor::ResizeEw,
            [left - rail, top, rail, bounds.height],
            [3.0, 28.0],
        ),
        (
            D::East,
            "east",
            t!("Resize browser viewport from right edge"),
            rune::Cursor::ResizeEw,
            [right, top, rail, bounds.height],
            [3.0, 28.0],
        ),
        (
            D::South,
            "south",
            t!("Resize browser viewport from bottom edge"),
            rune::Cursor::ResizeNs,
            [left, bottom, bounds.width, rail],
            [28.0, 3.0],
        ),
        (
            D::SouthWest,
            "southwest",
            t!("Resize browser viewport from bottom-left corner"),
            rune::Cursor::ResizeNesw,
            [left - rail, bottom, rail, rail],
            [6.0, 6.0],
        ),
        (
            D::SouthEast,
            "southeast",
            t!("Resize browser viewport from bottom-right corner"),
            rune::Cursor::ResizeNwse,
            [right, bottom, rail, rail],
            [6.0, 6.0],
        ),
    ];
    handles
        .into_iter()
        .map(|(direction, name, label, cursor, [x, y, w, h], [gw, gh])| {
            let (drag_tab, key_tab) = (tab.tab_id.clone(), tab.tab_id.clone());
            el().key(format!("browser-viewport-rail-{name}"))
                .role("button")
                .label(t!(
                    "{label}. Use arrow keys to resize.",
                    label = label.as_str()
                ))
                .absolute(x, y)
                .size(w, h)
                .center()
                .hit()
                .cursor(cursor)
                .focusable(true)
                .hover(kit.c.hover)
                .on_drag(
                    move |state: &mut AppState, drag: &mut rune::Drag, _tx: &mut Tx| {
                        state.viewport_rail_drag(&drag_tab, direction, drag);
                    },
                )
                .on_key(move |state: &mut AppState, event, _tx| {
                    state.viewport_rail_key(&key_tab, direction, event)
                })
                .child(el().size(gw, gh).radius(2.0).fill(if active {
                    kit.c.text_base
                } else {
                    kit.c.icon_faint
                }))
        })
        .collect()
}

/// T3's `BrowserDeviceToolbar`: preset, width \u{d7} height, rotate, close.
pub(crate) fn device_toolbar(
    state: &AppState,
    tab: &PreviewTab,
    kit: &Kit,
    overlays: &mut Vec<El>,
) -> El {
    let responsive = t!(
        "Responsive",
        context = "browser viewport preset that follows the panel size"
    );
    let mut labels = vec![responsive.clone()];
    labels.extend(VIEWPORT_PRESETS.iter().map(preset_label));
    let current = match &tab.viewport {
        Viewport::Preset { id, .. } => viewport_preset(id).map(preset_label),
        _ => None,
    }
    .unwrap_or_else(|| responsive.clone());
    let id = tab.tab_id.clone();
    let choose_labels = labels.clone();
    let preset = Select::new("browser-device-preset", &labels)
        .appearance(SelectAppearance::Field)
        .width(200.0)
        .label(t!("Browser device preset"))
        .current(Some(current.as_str()))
        .open(state.browser.tools.preset_open)
        .on_toggle(|state: &mut AppState| {
            state.browser.tools.preset_open = !state.browser.tools.preset_open;
        })
        .on_close(|state: &mut AppState| state.browser.tools.preset_open = false)
        .on_choose({
            let id = id.clone();
            move |state: &mut AppState, option, _| {
                state.browser.tools.preset_open = false;
                state.browser.tools.fields_for = None;
                let picked = choose_labels.iter().position(|l| l == option);
                match picked {
                    Some(0) | None => state.browser_set_viewport(&id, Viewport::Fill),
                    Some(i) => {
                        let p = &VIEWPORT_PRESETS[i - 1];
                        if let Some(ratio) = state.browser.tools.aspect.get_mut(&id) {
                            *ratio = f64::from(p.width) / f64::from(p.height);
                        }
                        state.browser_set_viewport(
                            &id,
                            Viewport::Preset {
                                id: p.id.to_owned(),
                                width: p.width,
                                height: p.height,
                            },
                        );
                    }
                }
            }
        })
        .build(&crate::fields::select_kit(kit), overlays);
    let (width_id, height_id) = (id.clone(), id.clone());
    let field =
        |edit: &rune::TextEdit, label: String, key: &'static str, tab: String, width: bool| {
            TextInput::new(edit)
                .label(label)
                .width(Some(64.0))
                .on_edit(move |state: &mut AppState| {
                    if width {
                        &mut state.browser.tools.width
                    } else {
                        &mut state.browser.tools.height
                    }
                })
                .on_submit({
                    let tab = tab.clone();
                    move |state: &mut AppState, _| state.commit_device_fields(&tab)
                })
                .on_change(move |state: &mut AppState, _| state.device_field_typed(&tab, width))
                .build(kit)
                .key(key)
        };
    let (rotate_id, close_id, aspect_id) = (id.clone(), id.clone(), id);
    let locked = state.browser.tools.aspect.contains_key(&aspect_id);
    row()
        .key("browser-device-toolbar")
        .role("toolbar")
        .label(t!("Browser device toolbar"))
        .w_full()
        .h(38.0)
        .px(8.0)
        .gap(6.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(
            text(jsx!("Dimensions"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
        .child(preset)
        .child(
            el().role("group")
                .label(t!("Viewport dimensions"))
                .gap(6.0)
                .center_y()
                .child(field(
                    &state.browser.tools.width,
                    t!("Viewport width"),
                    "browser-device-width",
                    width_id,
                    true,
                ))
                .child(text("\u{d7}").font(kit.ty.small).color(kit.c.text_muted))
                .child(field(
                    &state.browser.tools.height,
                    t!("Viewport height"),
                    "browser-device-height",
                    height_id,
                    false,
                )),
        )
        .child(el().grow(1.0))
        .child(aspect_button(
            locked,
            tab.viewport != Viewport::Fill,
            kit,
            move |state, _| state.browser_toggle_aspect(&aspect_id),
        ))
        .child(small_button(
            "browser-device-rotate".to_owned(),
            &icons::REFRESH,
            t!("Rotate viewport"),
            tab.viewport != Viewport::Fill,
            kit,
            move |state, _| state.browser_rotate(&rotate_id),
        ))
        .child(small_button(
            "browser-device-close".to_owned(),
            &icons::CLOSE,
            t!("Close device toolbar"),
            true,
            kit,
            move |state, _| state.browser_toggle_device_toolbar(&close_id),
        ))
}
