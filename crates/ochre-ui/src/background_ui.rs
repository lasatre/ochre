//! T3's background activity profiles and provider update checks in the window: what the window
//! and the host are doing, the timers that follow the profile, and the settings that choose it
//! (`BackgroundActivitySettings.tsx`, `ProviderUpdatesAction.tsx`).

use std::collections::{BTreeMap, BTreeSet};

use ochre_core::ProviderKind;
use ochre_i18n::{jsx, t};
use ochre_wire::background::{self};
use ochre_wire::background::{BackgroundActivity, Host, Profile, Resolved, Timer, Window};
use ochre_wire::providers::ProviderUpdate as Update;
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};

use crate::app::{AppState, Incoming};
use crate::icons;
use crate::layout::tap;
use crate::view::glyph;

/// What the window and the machine are doing, and the provider updates found.
#[derive(Default)]
pub(crate) struct Background {
    /// The window has focus; a window that never reported is taken to have it.
    pub(crate) focused: Option<bool>,
    pub(crate) visible: Option<bool>,
    last_input: Option<f64>,
    host: Host,
    host_at: Option<f64>,
    host_busy: bool,
    health: Timer,
    /// Newer versions found, by provider.
    pub(crate) updates: BTreeMap<ProviderKind, Update>,
    pub(crate) updating: BTreeSet<ProviderKind>,
    /// The Advanced dialog is open.
    pub(crate) advanced: bool,
    checking: bool,
    next_check: f64,
    /// The thread last marked visited and when, so a busy poll does not repeat it.
    visited: Option<(ochre_core::ThreadId, f64)>,
    /// The open thread the user marked unread: it stays unread while it stays open.
    pub(crate) held_unread: Option<ochre_core::ThreadId>,
}

impl AppState {
    pub(crate) fn background_resolved(&self) -> Resolved {
        self.settings.background_activity.resolve()
    }

    fn background_window(&self) -> Window {
        Window {
            visible: self.bg.visible.unwrap_or(true),
            focused: self.bg.focused.unwrap_or(true),
            last_input: self.bg.last_input,
        }
    }

    /// Whether Git and provider checks may run now (T3's `shouldRunScopeWork`).
    pub(crate) fn background_allows(&self) -> bool {
        background::may_run_scoped(
            &self.background_window(),
            &self.bg.host,
            &self.background_resolved(),
            self.clock,
        )
    }

    pub(crate) fn window_focus_changed(&mut self, focused: bool) {
        self.bg.focused = Some(focused);
        if focused {
            self.bg.last_input = Some(self.clock);
        }
    }

    pub(crate) fn window_visibility_changed(&mut self, visible: bool) {
        self.bg.visible = Some(visible);
        self.painted_follow_window(visible);
    }

    /// Input seen by the window keeps it in the foreground for a while after it loses focus.
    pub(crate) fn note_input(&mut self) {
        self.bg.last_input = Some(self.clock);
    }

    /// Reads the host on the profile's host power intervals and runs the provider health check
    /// on its own, while the policy allows. Returns when to look again.
    pub(crate) fn background_tick(&mut self, tx: &mut Tx) {
        let settings = self.background_resolved();
        let window = self.background_window();
        let due = settings_secs(background::host_poll_secs(&window, &settings, self.clock));
        let next = self.bg.host_at.map_or(self.clock, |at| at + due);
        if !self.bg.host_busy && self.clock >= next {
            self.bg.host_busy = true;
            self.bg.host_at = Some(self.clock);
            let sender = self.sender.clone();
            let wake = self.wake.clone();
            let platform = self.platform.clone();
            self.spawn_blocking(move || {
                let host = platform.power();
                if sender.send(Incoming::HostPower(host)).is_ok() {
                    wake();
                }
            });
        }
        let allowed = self.background_allows();
        if self
            .bg
            .health
            .due(self.clock, settings.provider_health_secs, allowed)
        {
            self.check_enabled_providers();
        }
        // The intervals are 5 s or more, so a look every 5 s is as often as anything is due.
        crate::app::wake_every(self.clock, &mut self.bg.next_check, 5.0, tx);
        self.visit_selected();
        // A stop that landed is done with.
        if let Some((id, _)) = &self.stop_requested
            && !self
                .summary_of(id)
                .is_some_and(|s| s.activity != ochre_core::ThreadActivity::Idle)
        {
            self.stop_requested = None;
        }
    }

    /// T3's `lastVisitedAt`: the open thread counts as looked at while the window has focus,
    /// so a completion in it never reads as unread.
    pub(crate) fn visit_selected(&mut self) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        // A new run ends the hold: its completion is news.
        let idle = self
            .summary_of(&id)
            .is_some_and(|s| s.activity == ochre_core::ThreadActivity::Idle);
        if self
            .bg
            .held_unread
            .as_ref()
            .is_some_and(|held| *held != id || !idle)
        {
            self.bg.held_unread = None;
        }
        if self.bg.focused == Some(false)
            || self.bg.held_unread.is_some()
            || !self.threads.iter().any(|s| s.thread.id == id && s.unread)
            || self
                .bg
                .visited
                .as_ref()
                .is_some_and(|(t, at)| *t == id && self.clock - at < 2.0)
        {
            return;
        }
        self.bg.visited = Some((id.clone(), self.clock));
        self.visit_thread_now(id);
    }

    /// Marks a thread visited.
    pub(crate) fn visit_thread_now(&mut self, id: ochre_core::ThreadId) {
        let client = self.client.clone();
        self.spawn_unit(async move {
            client
                .visit_thread(&id)
                .await
                .map_err(|e| crate::client_calls::engine_text(&e))
        });
    }

    /// The latest reading of the machine (power, idle, lock, speed limit).
    pub(crate) fn host_reading(&self) -> Host {
        self.bg.host
    }

    /// Reads the machine again at the next tick (the Diagnostics page showing it).
    pub(crate) fn host_reading_due(&mut self) {
        if !self.bg.host_busy {
            self.bg.host_at = None;
        }
    }

    pub(crate) fn host_power_read(&mut self, host: Host) {
        self.bg.host_busy = false;
        self.bg.host = host;
    }

    /// The provider health check, for the enabled providers only.
    fn check_enabled_providers(&mut self) {
        for kind in ProviderKind::SUPPORTED {
            if self.settings.provider(kind).enabled {
                self.check_provider(kind, true);
            }
        }
    }

    /// Looks for a newer Claude Code once its status is known: on every health check and when
    /// Refresh is pressed (`manual` reports a failed lookup as T3 does).
    pub(crate) fn check_provider_updates(&mut self, manual: bool) {
        if !self.settings.provider_update_checks {
            self.bg.updates.clear();
            return;
        }
        if self.bg.checking {
            return;
        }
        self.bg.checking = true;
        let (client, sender, wake) = (self.client.clone(), self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            for kind in [
                ProviderKind::ClaudeCode,
                ProviderKind::Codex,
                ProviderKind::Muse,
            ] {
                let result = client
                    .call::<ochre_wire::method::ProviderUpdateCheck>(
                        ochre_wire::providers::UpdateCheck {
                            kind,
                            force: manual,
                        },
                    )
                    .await
                    .map(|found| found.update)
                    .map_err(|e| e.message());
                if sender
                    .send(Incoming::ProviderUpdate {
                        kind,
                        manual,
                        result,
                    })
                    .is_ok()
                {
                    wake();
                }
            }
        });
    }

    pub(crate) fn provider_update_checked(
        &mut self,
        kind: ProviderKind,
        manual: bool,
        result: Result<Option<Update>, String>,
    ) {
        self.bg.checking = false;
        match result {
            Ok(Some(update)) => {
                self.bg.updates.insert(kind, update);
            }
            Ok(None) => {
                self.bg.updates.remove(&kind);
            }
            Err(error) => {
                if manual {
                    self.toast(
                        t!("Could not check provider updates"),
                        Some(format!("{}: {error}", kind.label())),
                        true,
                        ochre_wire::source_control::Cta::None,
                    );
                }
            }
        }
    }

    /// T3's "Update now" / "Update all": runs each provider's update command.
    pub(crate) fn update_providers(&mut self, kinds: Vec<ProviderKind>) {
        let kinds: Vec<ProviderKind> = kinds
            .into_iter()
            .filter(|k| !self.bg.updating.contains(k))
            .collect();
        if kinds.is_empty() {
            return;
        }
        let total = kinds.len();
        self.bg.updating.extend(kinds.iter().copied());
        let (client, sender, wake) = (self.client.clone(), self.sender.clone(), self.wake.clone());
        self.spawn(async move {
            let mut results = Vec::new();
            for kind in kinds {
                let result = client
                    .call::<ochre_wire::method::ProviderUpdateRun>(
                        ochre_wire::providers::UpdateRun { kind },
                    )
                    .await
                    .map(|_| ())
                    .map_err(|e| e.message());
                results.push((kind, result));
            }
            if sender
                .send(Incoming::ProviderUpdated { total, results })
                .is_ok()
            {
                wake();
            }
        });
    }

    pub(crate) fn provider_updated(
        &mut self,
        total: usize,
        results: Vec<(ProviderKind, Result<(), String>)>,
    ) {
        let mut failed = Vec::new();
        for (kind, result) in &results {
            self.bg.updating.remove(kind);
            match result {
                Ok(()) => {
                    self.bg.updates.remove(kind);
                }
                Err(error) => failed.push(format!("{}: {error}", kind.label())),
            }
        }
        for (kind, _) in &results {
            self.check_provider(*kind, true);
        }
        let cta = ochre_wire::source_control::Cta::None;
        if failed.is_empty() {
            self.toast(
                if total == 1 {
                    t!("Provider updated")
                } else {
                    t!(
                        "{count, plural, one {{count} providers updated} other {{count} providers updated}}",
                        count = total
                    )
                },
                Some(if total == 1 {
                    t!("New sessions will use the updated provider.")
                } else {
                    t!("New sessions will use the updated providers.")
                }),
                false,
                cta,
            );
        } else {
            let title = if failed.len() < total {
                t!(
                    "{total, plural, one {{failed} of {total} provider updates failed} other {{failed} of {total} provider updates failed}}",
                    failed = failed.len(),
                    total = total
                )
            } else if total == 1 {
                t!("Provider update failed")
            } else {
                t!("Provider updates failed")
            };
            self.toast(title, Some(failed.join("\n")), true, cta);
        }
    }

    fn set_background(&mut self, change: impl FnOnce(&BackgroundActivity) -> BackgroundActivity) {
        self.settings.background_activity = change(&self.settings.background_activity);
        self.save_settings();
    }
}

fn settings_secs(secs: u64) -> f64 {
    secs.max(1) as f64
}

fn profile_label(profile: Profile) -> String {
    match profile {
        Profile::Balanced => t!("Balanced"),
        Profile::Performance => t!("Performance"),
        Profile::BatterySaver => t!("Battery saver"),
    }
}

fn profile_id(profile: Profile) -> &'static str {
    match profile {
        Profile::Balanced => "balanced",
        Profile::Performance => "performance",
        Profile::BatterySaver => "battery-saver",
    }
}

fn profile_of(id: &str) -> Option<Profile> {
    match id {
        "balanced" => Some(Profile::Balanced),
        "performance" => Some(Profile::Performance),
        "battery-saver" => Some(Profile::BatterySaver),
        _ => None,
    }
}

/// T3's row: the profile select, and the gear that opens the Advanced dialog.
pub(crate) fn activity_row(state: &AppState, kit: &Kit) -> El {
    let activity = state.settings.background_activity.normalized();
    let advanced = activity.is_custom();
    let description = if advanced {
        t!(
            "Uses custom intervals. Shared policy: {profile}.",
            profile = profile_label(activity.base()).as_str()
        )
    } else {
        match activity.base() {
            Profile::Balanced => {
                t!("Pauses probes for idle clients, locked hosts, or low power mode.")
            }
            Profile::Performance => {
                t!("Allows scoped background probes while any subscribed client remains connected.")
            }
            Profile::BatterySaver => {
                t!("Also pauses background probes when the host or client is on battery.")
            }
        }
    };
    let current = if advanced {
        "advanced"
    } else {
        profile_id(activity.base())
    };
    let reset = (activity != BackgroundActivity::default()).then(|| {
        el().key("settings-background-reset")
            .role("button")
            .label(t!("Reset background activity to default"))
            .help(t!("Reset to default"))
            .focusable(true)
            .size(tap(24.0), tap(24.0))
            .center()
            .radius(kit.radius.md)
            .hover(kit.c.hover)
            .on_press(|state: &mut AppState| {
                state.set_background(|_| BackgroundActivity::default())
            })
            .child(rune::icon(&icons::UNDO, 12.0).color(kit.c.icon_muted))
    });
    let gear = advanced.then(|| {
        el().key("settings-background-advanced")
            .role("button")
            .label(t!("Configure advanced background activity"))
            .help(jsx!("Configure background activity"))
            .focusable(true)
            .size(tap(28.0), tap(28.0))
            .center()
            .radius(kit.radius.md)
            .border(1.0, kit.c.border_strong)
            .hover(kit.c.hover)
            .on_press(|state: &mut AppState| state.bg.advanced = true)
            .child(glyph(&icons::SETTINGS, 15.0, kit.c.icon_muted))
    });
    crate::settings_view::settings_row(
        kit,
        &t!("Background activity"),
        Some(&description),
        row()
            .gap(8.0)
            .center_y()
            .children(reset)
            .child(crate::settings_view::menu_select(
                kit,
                "settings-background-profile",
                &t!("Background activity profile"),
                &[
                    ("balanced", &profile_label(Profile::Balanced)),
                    ("performance", &profile_label(Profile::Performance)),
                    ("battery-saver", &profile_label(Profile::BatterySaver)),
                    (
                        "advanced",
                        &t!("Advanced", context = "background activity power profile"),
                    ),
                ],
                current,
                |state, id| match profile_of(id) {
                    Some(profile) => state.set_background(|_| BackgroundActivity::preset(profile)),
                    None => state.bg.advanced = true,
                },
            ))
            .children(gear),
    )
}

/// A seconds stepper with T3's labels.
fn interval_field(
    kit: &Kit,
    key: &'static str,
    labels: [String; 3],
    value: u64,
    min: u64,
    step: u64,
    set: fn(&mut Resolved, u64),
) -> El {
    let button = move |label: &str, key: String, delta: i64| {
        el().key(key)
            .role("button")
            .label(label)
            .help(label)
            .focusable(true)
            .size(tap(28.0), tap(28.0))
            .center()
            .radius(kit.radius.md)
            .border(1.0, kit.c.border_strong)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| {
                let next = (value as i64 + delta).max(min as i64) as u64;
                state.set_background(|a| a.with_overrides(|r| set(r, next)));
            })
            .child(
                text(if delta < 0 { "\u{2212}" } else { "+" })
                    .font(kit.ty.ui)
                    .color(kit.c.text_base),
            )
    };
    row()
        .gap(6.0)
        .center_y()
        .child(button(&labels[0], format!("{key}-less"), -(step as i64)))
        .child(
            text(value.to_string())
                .label(labels[1].clone())
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .min_w(36.0),
        )
        .child(button(&labels[2], format!("{key}-more"), step as i64))
        .child(
            text(jsx!("seconds"))
                .font(kit.ty.small)
                .color(kit.c.text_muted),
        )
}

/// One row of the Advanced dialog.
fn dialog_row(kit: &Kit, title: &str, description: &str, control: El) -> El {
    row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(kit.ty.ui_medium).color(kit.c.text_base))
                .child(
                    text(description)
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                ),
        )
        .child(control)
}

/// T3's "Background Activity" dialog.
pub(crate) fn advanced_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    if !state.bg.advanced {
        return;
    }
    let resolved = state.background_resolved();
    let divide = |el: El| el.border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted);
    let policy = crate::settings_view::menu_select(
        kit,
        "background-shared-policy",
        &t!("Shared background policy"),
        &[
            ("balanced", &profile_label(Profile::Balanced)),
            ("performance", &profile_label(Profile::Performance)),
            ("battery-saver", &profile_label(Profile::BatterySaver)),
        ],
        profile_id(resolved.profile),
        |state, id| {
            if let Some(profile) = profile_of(id) {
                state.set_background(|a| a.with_shared_policy(profile).normalized());
            }
        },
    );
    let switch = |label: String, key: &'static str, on: bool, set: fn(&mut Resolved, bool)| {
        crate::settings_view::switch_row(&label, on, move |state: &mut AppState| {
            state.set_background(|a| a.with_overrides(|r| set(r, !on)));
        })
        .build(kit)
        .key(key)
    };
    let switches = [
        (
            t!("Pause when host is locked"),
            "background-pause-locked",
            resolved.pause_when_host_locked,
            (|r: &mut Resolved, v| r.pause_when_host_locked = v) as fn(&mut Resolved, bool),
        ),
        (
            t!("Pause on host low power"),
            "background-pause-host-low",
            resolved.pause_when_host_low_power,
            |r, v| r.pause_when_host_low_power = v,
        ),
        (
            t!("Pause on client low power"),
            "background-pause-client-low",
            resolved.pause_when_client_low_power,
            |r, v| r.pause_when_client_low_power = v,
        ),
        (
            t!("Pause on battery"),
            "background-pause-battery",
            resolved.pause_when_on_battery,
            |r, v| r.pause_when_on_battery = v,
        ),
    ];
    let mut grid = col().w_full();
    for pair in switches.chunks(2) {
        let mut line = row().w_full();
        for (label, key, on, set) in pair {
            line = line.child(
                row()
                    .grow(1.0)
                    .px(16.0)
                    .py(12.0)
                    .gap(12.0)
                    .center_y()
                    .child(
                        text(label.clone())
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base)
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0),
                    )
                    .child(switch(label.clone(), key, *on, *set)),
            );
        }
        grid = grid.child(divide(line));
    }
    let rows = col()
        .w_full()
        .radius(kit.radius.xl)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_01)
        .child(dialog_row(
            kit,
            &jsx!("Shared policy"),
            &jsx!("Controls whether background work may run after a subscribed interval fires."),
            policy,
        ))
        .child(divide(dialog_row(
            kit,
            &t!("Git fetch interval"),
            &jsx!("Refresh remote branch status in the background."),
            interval_field(
                kit,
                "background-git",
                [
                    t!("Decrease Git fetch interval"),
                    t!("Git fetch interval in seconds"),
                    t!("Increase Git fetch interval"),
                ],
                resolved.git_fetch_secs,
                0,
                5,
                |r, v| r.git_fetch_secs = v,
            ),
        )))
        .child(divide(dialog_row(
            kit,
            &jsx!("Provider health interval"),
            &t!("Refresh provider availability, versions, and auth state."),
            interval_field(
                kit,
                "background-health",
                [
                    t!("Decrease provider health interval"),
                    t!("Provider health interval in seconds"),
                    t!("Increase provider health interval"),
                ],
                resolved.provider_health_secs,
                0,
                30,
                |r, v| r.provider_health_secs = v,
            ),
        )))
        .child(divide(dialog_row(
            kit,
            &jsx!("Host power monitor"),
            &jsx!("Poll host power state while clients are active."),
            interval_field(
                kit,
                "background-host-active",
                [
                    t!("Decrease active host power interval"),
                    t!("Active host power interval in seconds"),
                    t!("Increase active host power interval"),
                ],
                resolved.host_active_secs,
                5,
                5,
                |r, v| r.host_active_secs = v,
            ),
        )))
        .child(divide(dialog_row(
            kit,
            &jsx!("Idle host monitor"),
            &jsx!("Poll host power state when no foreground client is active."),
            interval_field(
                kit,
                "background-host-idle",
                [
                    t!("Decrease idle host power interval"),
                    t!("Idle host power interval in seconds"),
                    t!("Increase idle host power interval"),
                ],
                resolved.host_idle_secs,
                5,
                30,
                |r, v| r.host_idle_secs = v,
            ),
        )))
        .child(divide(grid));
    let actions = row()
        .w_full()
        .pt(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(t!("Reset all"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| {
                    state.set_background(|_| BackgroundActivity::default())
                })
                .build(kit)
                .key("background-reset-all"),
        )
        .child(
            Button::new(t!("Done"))
                .on_press(|state: &mut AppState| state.bg.advanced = false)
                .build(kit)
                .key("background-done"),
        );
    crate::dialog::Dialog::new("background-activity", jsx!("Background Activity"))
        .description(jsx!(
            "Tune the shared power policy and the background intervals that feed it."
        ))
        .width(560.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.bg.advanced = false)
        .child(
            col()
                .w_full()
                .padding(16.0)
                .pt(0.0)
                .child(rows)
                .child(actions),
        )
        .build(kit, overlays);
}

/// The "Updates" section of the Providers page: the check switch, and "Update all".
pub(crate) fn updates_section(state: &AppState, kit: &Kit) -> El {
    let on = state.settings.provider_update_checks;
    let kinds: Vec<ProviderKind> = state.bg.updates.keys().copied().collect();
    let busy = !state.bg.updating.is_empty();
    let all = (on && !kinds.is_empty()).then(|| {
        let names = kinds
            .iter()
            .map(|k| k.label())
            .collect::<Vec<_>>()
            .join(", ");
        Button::new(if busy {
            t!("Updating…")
        } else {
            t!("Update all")
        })
        .control_size(ControlSize::Small)
        .variant(ButtonVariant::Outline)
        .disabled(busy)
        .on_press(move |state: &mut AppState| {
            let kinds = state.bg.updates.keys().copied().collect();
            state.update_providers(kinds)
        })
        .build(kit)
        .key("settings-update-all")
        .help(names)
    });
    crate::settings_view::section(
        kit,
        &t!("Updates"),
        "",
        vec![crate::settings_view::settings_row(
            kit,
            &t!("Provider update checks"),
            Some(&t!(
                "Check installed provider CLIs for newer available versions and fetch model catalog updates. When off, new models may not appear."
            )),
            row().gap(8.0).center_y().children(all).child(
                crate::settings_view::switch_row(
                    &t!("Check provider versions"),
                    on,
                    |state: &mut AppState| {
                        state.settings.provider_update_checks =
                            !state.settings.provider_update_checks;
                        state.save_settings();
                        state.check_provider_updates(false);
                    },
                )
                .build(kit)
                .key("settings-provider-update-checks"),
            ),
        )],
    )
}

/// A provider card's "Update available" row with "Update now".
pub(crate) fn update_row(state: &AppState, kit: &Kit, kind: ProviderKind) -> Option<El> {
    let update = state.bg.updates.get(&kind)?;
    let updating = state.bg.updating.contains(&kind);
    Some(
        row()
            .w_full()
            .gap(8.0)
            .center_y()
            .child(glyph(&icons::ARROW_UP, 14.0, kit.c.warning.fg))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(
                        text(t!("Update available"))
                            .font(kit.ty.ui_medium)
                            .color(kit.c.text_base),
                    )
                    .child(
                        text(t!(
                            "Update available: install {version}.",
                            version = update.latest.as_str()
                        ))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                    ),
            )
            // An install that cannot update itself (Muse on Windows) has no command to run.
            .children((!update.command.is_empty()).then(|| {
                Button::new(if updating {
                    t!("Updating…")
                } else {
                    t!("Update now")
                })
                .control_size(ControlSize::Small)
                .variant(ButtonVariant::Outline)
                .disabled(updating)
                .on_press(move |state: &mut AppState| state.update_providers(vec![kind]))
                .build(kit)
                .key(format!("settings-update-now-{}", kind.label()))
                .help(update.command.clone())
            })),
    )
}
