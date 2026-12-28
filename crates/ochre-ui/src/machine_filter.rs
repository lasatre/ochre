//! Which machines the sidebar lists, after T3's `SidebarEnvironmentFilter.tsx`. This computer
//! remembers the ones left out, so a machine that is added shows without being asked for.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use ochre_i18n::t;
use rune::{El, Tx, col, row, text};
use rune_kit::{Checkbox, Kit};

use crate::app::AppState;
use crate::icons;
use crate::layout::tap;
use crate::machines::Place;
use crate::platform::Platform;
use crate::view::glyph;

const FILE: &str = "sidebar-machines.json";

/// The machines left out. Clones share it: the disk is read and written off the window's thread.
#[derive(Clone)]
pub(crate) struct Filter(Arc<Inner>);

struct Inner {
    path: PathBuf,
    out: Mutex<Out>,
    /// Held while the file is written, so that the last one written is the last one chosen.
    writing: Mutex<()>,
}

#[derive(Default)]
struct Out {
    places: HashSet<Place>,
    /// The file was read, or someone chose before it was.
    known: bool,
}

impl Filter {
    pub(crate) fn new(platform: &dyn Platform) -> Self {
        Self(Arc::new(Inner {
            path: platform.data_dir().join(FILE),
            out: Mutex::default(),
            writing: Mutex::default(),
        }))
    }

    fn with<T>(&self, act: impl FnOnce(&mut Out) -> T) -> T {
        act(&mut self.0.out.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Waits for the disk, the first time.
    pub(crate) fn read(&self, platform: &dyn Platform) {
        if self.with(|out| out.known) {
            return;
        }
        let kept: Vec<Place> = platform
            .read(&self.0.path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        self.with(|out| {
            if !std::mem::replace(&mut out.known, true) {
                out.places = kept.into_iter().collect();
            }
        });
    }

    pub(crate) fn hides(&self, place: &Place) -> bool {
        self.with(|out| out.places.contains(place))
    }

    fn set(&self, platform: &Arc<dyn Platform>, places: HashSet<Place>) {
        let changed = self.with(|out| {
            out.known = true;
            let changed = out.places != places;
            out.places = places;
            changed
        });
        if changed {
            let (filter, files) = (self.clone(), platform.clone());
            platform.spawn_blocking(Box::new(move || filter.write(&*files)));
        }
    }

    fn write(&self, platform: &dyn Platform) {
        let _writing = self.0.writing.lock();
        let mut places: Vec<Place> = self.with(|out| out.places.iter().cloned().collect());
        places.sort_unstable();
        if let Ok(bytes) = serde_json::to_vec(&places) {
            let _ = platform.write_atomic(&self.0.path, &bytes);
        }
    }

    /// Forgets the machines `gone` names; with none left to choose from, everything shows.
    pub(crate) fn forget(
        &self,
        platform: &Arc<dyn Platform>,
        none_left: bool,
        gone: impl Fn(&Place) -> bool,
    ) {
        let mut places = self.with(|out| out.places.clone());
        if none_left {
            places.clear();
        }
        places.retain(|place| !gone(place));
        self.set(platform, places);
    }
}

impl AppState {
    /// Whether the sidebar leaves out the machine at `place`.
    pub(crate) fn place_hidden(&self, place: &Place) -> bool {
        self.has_machines() && self.fleet.as_ref().is_some_and(|f| f.filter.hides(place))
    }

    /// Whether the sidebar leaves out any machine.
    pub(crate) fn machines_filtered(&self) -> bool {
        self.has_machines() && self.places().iter().any(|place| self.place_hidden(place))
    }

    pub(crate) fn show_all_machines(&mut self) {
        self.leave_out(HashSet::new());
    }

    pub(crate) fn leave_out(&mut self, places: HashSet<Place>) {
        let Some(fleet) = &self.fleet else { return };
        fleet.filter.set(&fleet.platform, places);
        self.clear_selection();
    }

    fn toggle_machine(&mut self, place: &Place) {
        let mut out = self.left_out();
        if !out.remove(place) {
            out.insert(place.clone());
        }
        self.leave_out(out);
    }

    fn toggle_all_machines(&mut self) {
        let out = if self.machines_filtered() {
            HashSet::new()
        } else {
            self.places().into_iter().collect()
        };
        self.leave_out(out);
    }

    fn left_out(&self) -> HashSet<Place> {
        let places = self.places().into_iter();
        places.filter(|place| self.place_hidden(place)).collect()
    }
}

/// T3's words for the machines shown: all, none, the one, or how many.
pub(crate) fn label(state: &AppState) -> String {
    let places = state.places();
    let shown: Vec<&Place> = places.iter().filter(|p| !state.place_hidden(p)).collect();
    match shown.as_slice() {
        [] => t!("No environments"),
        all if all.len() == places.len() => t!("All environments"),
        [one] => crate::machines_ui::called(state, one),
        some => t!("{count} environments", count = some.len()),
    }
}

/// The machines, at the foot of the project filter. `open` lists them.
pub(crate) fn section(state: &AppState, open: bool, kit: &Kit) -> Option<El> {
    if !state.has_machines() {
        return None;
    }
    let places = state.places();
    let hidden = places.iter().filter(|p| state.place_hidden(p)).count();
    let line = |key: String| {
        row()
            .key(key)
            .w_full()
            .h(tap(28.0))
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(kit.radius.sm)
            .hover(kit.c.text_base.alpha(0.06))
    };
    let name = |words: String| {
        text(words)
            .font(kit.ty.ui)
            .color(kit.c.text_base)
            .truncate()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
    };
    let label = label(state);
    let head = line("machine-filter".to_owned())
        .role("button")
        .label(label.clone())
        .expanded(open)
        .focusable(true)
        .on_press(|state: &mut AppState| {
            if let Some(picker) = &mut state.scope_picker {
                picker.machines_open = !picker.machines_open;
            }
        })
        .child(glyph(
            crate::machines_ui::server_icon(),
            16.0,
            kit.c.icon_muted,
        ))
        .child(name(label))
        .child(glyph(
            if open {
                &icons::CHEVRON_UP
            } else {
                &icons::CHEVRON_DOWN
            },
            14.0,
            kit.c.icon_muted,
        ));
    let mut out = col()
        .w_full()
        .padding(4.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
        .child(head);
    if !open {
        return Some(out);
    }
    let all = line("machine-filter-all".to_owned())
        .role("checkbox")
        .label(t!("All environments"))
        .focusable(true)
        .on_press(AppState::toggle_all_machines)
        .child(
            Checkbox::new(hidden == 0)
                .indeterminate(hidden > 0 && hidden < places.len())
                .label(t!("All environments"))
                .hide_label()
                .build(kit),
        )
        .child(name(t!("All environments")));
    let machines = places.iter().enumerate().map(|(index, place)| {
        let called = crate::machines_ui::called(state, place);
        let pressed = place.clone();
        let (about, bad) = crate::machines_ui::standing(state, place);
        line(format!("machine-filter-{index}"))
            .role("checkbox")
            .label(called.clone())
            .focusable(true)
            .on_press(move |state: &mut AppState| state.toggle_machine(&pressed))
            .child(
                Checkbox::new(!state.place_hidden(place))
                    .label(called.clone())
                    .hide_label()
                    .build(kit),
            )
            .child(glyph(state.icon_of(place), 14.0, kit.c.icon_muted))
            .child(name(called))
            .child(text(about).font(kit.ty.small).color(if bad {
                kit.c.danger.fg
            } else {
                kit.c.text_muted
            }))
    });
    let command = |key: &str, icon, words: String| {
        line(key.to_owned())
            .role("button")
            .label(words.clone())
            .focusable(true)
            .child(glyph(icon, 16.0, kit.c.icon_muted))
            .child(name(words))
    };
    out = out
        .child(
            col()
                .key("machine-filter-list")
                .role("group")
                .label(t!("Filter environments"))
                .w_full()
                .max_h(224.0)
                .scroll(rune::ScrollSpec::default())
                .child(all)
                .children(machines),
        )
        .child(
            command("machine-filter-add", &icons::PLUS, t!("Add environment")).on_press_tx(
                |state: &mut AppState, tx: &mut Tx| {
                    state.close_scope_picker();
                    state.open_pairing(None, tx);
                },
            ),
        )
        .child(
            command(
                "machine-filter-manage",
                &icons::SETTINGS,
                t!("Manage environments"),
            )
            .on_press(|state: &mut AppState| {
                state.close_scope_picker();
                state.manage_machines();
            }),
        );
    Some(out)
}
