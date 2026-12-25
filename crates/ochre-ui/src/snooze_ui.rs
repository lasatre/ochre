//! T3's "Snooze options" editor (`SnoozePresetsSettings.tsx`): the choices in every snooze
//! menu, at most eight, each a time from now or a time of day. The menu lists them soonest
//! first; rows here keep the order they were typed in.

use crate::broadcast::TextInput;
use chrono::Local;
use ochre_i18n::{jsx, t};
use ochre_wire::settings::{
    MAX_SNOOZE_PRESET_MINUTES, MAX_SNOOZE_PRESETS, SnoozePreset, default_snooze_presets,
};
use rune::{El, TextEdit, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::AppState;
use crate::icons;
use crate::settings_view::{owned_select, readout, reset_button, section, step_button};

const DAYS: [&str; 9] = [
    "after",
    "today",
    "tomorrow",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];

/// The editor's time fields, one per option, kept beside the settings.
#[derive(Default)]
pub(crate) struct SnoozeEdits {
    times: Vec<TextEdit>,
}

impl AppState {
    /// Starts the time fields from the saved options.
    pub(crate) fn sync_snooze_edits(&mut self) {
        self.extra.snooze.times = self
            .settings
            .snooze_presets
            .iter()
            .map(|p| match p {
                SnoozePreset::At { time, .. } => crate::app::seeded_edit(Some(time)),
                SnoozePreset::After { .. } => crate::app::seeded_edit(Some("09:00")),
            })
            .collect();
    }

    fn edit_snooze(&mut self, change: impl FnOnce(&mut Vec<SnoozePreset>)) {
        change(&mut self.settings.snooze_presets);
        self.sync_snooze_edits();
        self.save_settings();
    }
}

fn day_label(day: &str) -> String {
    match day {
        "after" => t!("In", context = "snooze for a duration, as in: In 2 hours"),
        "today" => t!("Today"),
        "tomorrow" => t!("Tomorrow"),
        "monday" => t!("Monday"),
        "tuesday" => t!("Tuesday"),
        "wednesday" => t!("Wednesday"),
        "thursday" => t!("Thursday"),
        "friday" => t!("Friday"),
        "saturday" => t!("Saturday"),
        _ => t!("Sunday"),
    }
}

fn unit_label(unit: &str, count: u32) -> String {
    match unit {
        "days" => t!("{count, plural, one {day} other {days}}", count = count),
        "hours" => t!("{count, plural, one {hour} other {hours}}", count = count),
        _ => t!(
            "{count, plural, one {minute} other {minutes}}",
            count = count
        ),
    }
}

/// `(amount, unit)` of a duration: the largest unit that divides evenly.
fn split_minutes(minutes: u32) -> (u32, &'static str) {
    if minutes.is_multiple_of(24 * 60) {
        (minutes / (24 * 60), "days")
    } else if minutes.is_multiple_of(60) {
        (minutes / 60, "hours")
    } else {
        (minutes, "minutes")
    }
}

fn unit_minutes(unit: &str) -> u32 {
    match unit {
        "days" => 24 * 60,
        "hours" => 60,
        _ => 1,
    }
}

/// Offered in order when adding, skipping any already in the list.
fn next_candidate(presets: &[SnoozePreset]) -> SnoozePreset {
    let at = |day: &str, time: &str| SnoozePreset::At {
        day: day.into(),
        time: time.into(),
    };
    default_snooze_presets()
        .into_iter()
        .chain([
            SnoozePreset::After { minutes: 30 },
            at("saturday", "09:00"),
            SnoozePreset::After { minutes: 24 * 60 },
        ])
        .find(|c| !presets.contains(c))
        .unwrap_or(SnoozePreset::After { minutes: 60 })
}

fn same_presets(left: &[SnoozePreset], right: &[SnoozePreset]) -> bool {
    let sorted = |p: &[SnoozePreset]| {
        let mut ids: Vec<String> = p.iter().map(|p| format!("{p:?}")).collect();
        ids.sort();
        ids
    };
    sorted(left) == sorted(right)
}

/// The "Snooze" section of the Threads page.
pub(crate) fn section_of(state: &AppState, kit: &Kit) -> El {
    let presets = &state.settings.snooze_presets;
    let now = Local::now();
    let mut seen_labels: Vec<(String, i64)> = Vec::new();
    let mut seen_ids: Vec<&SnoozePreset> = Vec::new();
    let mut list = col().w_full().px(16.0).pb(12.0).gap(6.0);
    for (index, preset) in presets.iter().enumerate() {
        let resolved = crate::shelf::resolve_preset(preset, &now);
        let preview = match &resolved {
            None => Preview::Note(t!("Passed for today")),
            Some(_) if seen_ids.contains(&preset) => {
                Preview::Note(t!("Duplicate of an option above"))
            }
            Some(p) if seen_labels.iter().any(|(_, at)| *at == p.until / 60_000) => {
                Preview::Note(t!("Same time as an option above"))
            }
            Some(p) => {
                seen_labels.push((p.label.clone(), p.until / 60_000));
                Preview::Menu(p.label.clone(), p.detail.clone())
            }
        };
        seen_ids.push(preset);
        list = list.child(option_row(state, kit, index, preset, preview));
    }
    let menu_now = crate::shelf::presets(crate::app::now_ms());
    let line = if menu_now.is_empty() {
        t!("Menus offer only Custom\u{2026}")
    } else {
        t!(
            "Menu now: {options}",
            options = menu_now
                .iter()
                .map(|p| p.label.clone())
                .collect::<Vec<_>>()
                .join(" \u{b7} ")
        )
    };
    list = list.child(text(line).font(kit.ty.small).color(kit.c.text_muted).wrap());
    let full = presets.len() >= MAX_SNOOZE_PRESETS;
    list = list.child(
        row()
            .gap(8.0)
            .center_y()
            .child(
                Button::new(jsx!("Add option"))
                    .control_size(ControlSize::Small)
                    .variant(ButtonVariant::Ghost)
                    .on_press(move |state: &mut AppState| {
                        if !full {
                            state.edit_snooze(|p| {
                                let next = next_candidate(p);
                                p.push(next);
                            });
                        }
                    })
                    .build(kit)
                    .key("snooze-add"),
            )
            .children(full.then(|| {
                text(t!("Up to {max} options", max = MAX_SNOOZE_PRESETS))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
            })),
    );
    let default = state.defaults.snooze_presets.clone();
    let reset = (!same_presets(presets, &default)).then(|| {
        reset_button(
            kit,
            &t!("Reset snooze options to default"),
            move |state: &mut AppState| {
                state.edit_snooze(|p| p.clone_from(&default));
            },
        )
    });
    let head = row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(24.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(t!("Snooze options"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    text(t!(
                        "Choices in every snooze menu, listed soonest first. Weekdays mean the next one after today."
                    ))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .wrap(),
                ),
        )
        .children(reset);
    section(
        kit,
        &t!("Snooze"),
        "",
        vec![col().w_full().child(head).child(list)],
    )
}

enum Preview {
    Menu(String, String),
    Note(String),
}

fn option_row(
    state: &AppState,
    kit: &Kit,
    index: usize,
    preset: &SnoozePreset,
    preview: Preview,
) -> El {
    let when = match preset {
        SnoozePreset::After { .. } => "after".to_owned(),
        SnoozePreset::At { day, .. } => day.clone(),
    };
    let items: Vec<(String, String)> = DAYS
        .iter()
        .map(|d| ((*d).to_owned(), day_label(d)))
        .chain([("sunday".to_owned(), day_label("sunday"))])
        .collect();
    let when_key: &'static str = SNOOZE_WHEN_KEYS[index.min(MAX_SNOOZE_PRESETS - 1)];
    let mut fields = row().gap(8.0).center_y().wrap().min_w(0.0);
    fields = fields.child(owned_select(
        kit,
        when_key,
        &t!("When"),
        items,
        when,
        move |state, id| {
            state.edit_snooze(|p| {
                let Some(slot) = p.get_mut(index) else { return };
                *slot = if id == "after" {
                    match slot {
                        SnoozePreset::After { .. } => slot.clone(),
                        SnoozePreset::At { .. } => SnoozePreset::After { minutes: 60 },
                    }
                } else {
                    SnoozePreset::At {
                        day: id.to_owned(),
                        time: match slot {
                            SnoozePreset::At { time, .. } => time.clone(),
                            SnoozePreset::After { .. } => "09:00".into(),
                        },
                    }
                };
            });
        },
    ));
    match preset {
        SnoozePreset::After { minutes } => {
            let (amount, unit) = split_minutes(*minutes);
            let step = move |up: bool| {
                move |state: &mut AppState| {
                    state.edit_snooze(|p| {
                        if let Some(SnoozePreset::After { minutes }) = p.get_mut(index) {
                            let (amount, unit) = split_minutes(*minutes);
                            let max = MAX_SNOOZE_PRESET_MINUTES / unit_minutes(unit);
                            let next = if up {
                                (amount + 1).min(max)
                            } else {
                                amount.saturating_sub(1).max(1)
                            };
                            *minutes = next * unit_minutes(unit);
                        }
                    });
                }
            };
            fields = fields
                .child(step_button(
                    kit,
                    format!("snooze-less-{index}"),
                    t!("Decrease"),
                    true,
                    step(false),
                ))
                .child(readout(kit, &amount.to_string()).label(t!("Amount")))
                .child(step_button(
                    kit,
                    format!("snooze-more-{index}"),
                    t!("Increase"),
                    false,
                    step(true),
                ))
                .child(owned_select(
                    kit,
                    SNOOZE_UNIT_KEYS[index.min(MAX_SNOOZE_PRESETS - 1)],
                    &t!("Unit", context = "unit of time"),
                    ["minutes", "hours", "days"]
                        .iter()
                        .map(|u| ((*u).to_owned(), unit_label(u, amount)))
                        .collect(),
                    unit.to_owned(),
                    move |state, id| {
                        state.edit_snooze(|p| {
                            if let Some(SnoozePreset::After { minutes }) = p.get_mut(index) {
                                let (amount, _) = split_minutes(*minutes);
                                *minutes =
                                    (amount * unit_minutes(id)).clamp(1, MAX_SNOOZE_PRESET_MINUTES);
                            }
                        });
                    },
                ));
        }
        SnoozePreset::At { .. } => {
            if let Some(edit) = state.extra.snooze.times.get(index) {
                fields = fields
                    .child(
                        text(t!(
                            "at",
                            context = "before a time of day, as in: Monday at 09:00"
                        ))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted),
                    )
                    .child(
                        TextInput::new(edit)
                            .label(t!("Time", context = "time of day"))
                            .placeholder("09:00")
                            .width(Some(96.0))
                            .on_edit(move |state: &mut AppState| {
                                &mut state.extra.snooze.times[index]
                            })
                            .on_change(move |state: &mut AppState, _| {
                                let text = state.extra.snooze.times[index].text.trim().to_owned();
                                if valid_time(&text) {
                                    state.settings.snooze_presets[index] =
                                        match &state.settings.snooze_presets[index] {
                                            SnoozePreset::At { day, .. } => SnoozePreset::At {
                                                day: day.clone(),
                                                time: text,
                                            },
                                            other => other.clone(),
                                        };
                                    state.save_settings();
                                }
                            })
                            .build(kit),
                    );
            }
        }
    }
    let note = match preview {
        Preview::Menu(label, when) => row()
            .gap(8.0)
            .child(text(label).font(kit.ty.small).color(kit.c.text_base))
            .child(text(when).font(kit.ty.small).color(kit.c.text_muted))
            .shrink()
            .min_w(0.0),
        Preview::Note(note) => row()
            .child(
                text(note)
                    .font(kit.ty.small)
                    .color(kit.c.text_muted)
                    .truncate(),
            )
            .shrink()
            .min_w(0.0),
    };
    row()
        .role("group")
        .label(t!("Snooze option {number}", number = index + 1))
        .w_full()
        .gap(8.0)
        .center_y()
        .child(fields)
        .child(el().grow(1.0))
        .child(note)
        .child(
            el().key(format!("snooze-remove-{index}"))
                .role("button")
                .label(t!("Remove snooze option {number}", number = index + 1))
                .focusable(true)
                .size(24.0, 24.0)
                .center()
                .radius(kit.radius.sm)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    state.edit_snooze(|p| {
                        if index < p.len() {
                            p.remove(index);
                        }
                    })
                })
                .child(rune::icon(&icons::CLOSE, 13.0).color(kit.c.icon_muted)),
        )
}

fn valid_time(text: &str) -> bool {
    let Some((h, m)) = text.split_once(':') else {
        return false;
    };
    text.len() == 5
        && h.len() == 2
        && m.len() == 2
        && h.parse::<u32>().is_ok_and(|h| h < 24)
        && m.parse::<u32>().is_ok_and(|m| m < 60)
}

const SNOOZE_WHEN_KEYS: [&str; MAX_SNOOZE_PRESETS] = [
    "snooze-when-0",
    "snooze-when-1",
    "snooze-when-2",
    "snooze-when-3",
    "snooze-when-4",
    "snooze-when-5",
    "snooze-when-6",
    "snooze-when-7",
];
const SNOOZE_UNIT_KEYS: [&str; MAX_SNOOZE_PRESETS] = [
    "snooze-unit-0",
    "snooze-unit-1",
    "snooze-unit-2",
    "snooze-unit-3",
    "snooze-unit-4",
    "snooze-unit-5",
    "snooze-unit-6",
    "snooze-unit-7",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_split_into_the_largest_even_unit() {
        assert_eq!(split_minutes(180), (3, "hours"));
        assert_eq!(split_minutes(90), (90, "minutes"));
        assert_eq!(split_minutes(2 * 24 * 60), (2, "days"));
    }

    #[test]
    fn times_need_two_digits_each_side() {
        assert!(valid_time("09:30"));
        assert!(!valid_time("9:30"));
        assert!(!valid_time("24:00"));
        assert!(!valid_time("12:60"));
    }

    #[test]
    fn adding_offers_the_next_unused_choice() {
        let mut presets = default_snooze_presets();
        assert_eq!(
            next_candidate(&presets),
            SnoozePreset::After { minutes: 30 }
        );
        presets.push(SnoozePreset::After { minutes: 30 });
        assert_eq!(
            next_candidate(&presets),
            SnoozePreset::At {
                day: "saturday".into(),
                time: "09:00".into()
            }
        );
    }
}
