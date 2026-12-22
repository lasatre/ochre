//! T3's background activity profiles (`packages/shared/src/backgroundActivitySettings.ts`) and
//! the policy that decides whether background work may run (`BackgroundPolicy.ts`).
//!
//! Ochre has one client, its own window, so T3's per-client leases collapse into one
//! [`Window`] and T3's host power monitor into one [`Host`] sample. Everything here is pure and
//! takes the time as an argument, so tests use a fake clock; `ochre_os::host_power` reads the host.

use serde::{Deserialize, Serialize};

/// T3's `RECENT_INTERACTION_WINDOW_MS` (its client lease length): input this recent keeps a
/// window that has lost focus in the foreground.
pub const RECENT_INTERACTION_SECS: f64 = 45.0;

/// T3's presets, `performance`, `balanced` and `battery-saver`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Profile {
    Performance,
    #[default]
    Balanced,
    BatterySaver,
}

/// Everything a profile decides (T3's `ResolvedBackgroundActivitySettings`). Intervals are in
/// seconds; a Git fetch interval of 0 turns the fetch off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub profile: Profile,
    pub git_fetch_secs: u64,
    pub provider_health_secs: u64,
    pub host_active_secs: u64,
    pub host_idle_secs: u64,
    pub pause_when_host_locked: bool,
    pub pause_when_host_low_power: bool,
    pub pause_when_client_low_power: bool,
    pub pause_when_on_battery: bool,
}

/// T3's preset table.
pub fn preset(profile: Profile) -> Resolved {
    match profile {
        Profile::Performance => Resolved {
            profile,
            git_fetch_secs: 15,
            provider_health_secs: 60,
            host_active_secs: 30,
            host_idle_secs: 2 * 60,
            pause_when_host_locked: true,
            pause_when_host_low_power: false,
            pause_when_client_low_power: false,
            pause_when_on_battery: false,
        },
        Profile::Balanced => Resolved {
            profile,
            git_fetch_secs: 30,
            provider_health_secs: 5 * 60,
            host_active_secs: 30,
            host_idle_secs: 5 * 60,
            pause_when_host_locked: true,
            pause_when_host_low_power: true,
            pause_when_client_low_power: true,
            pause_when_on_battery: false,
        },
        Profile::BatterySaver => Resolved {
            profile,
            git_fetch_secs: 0,
            provider_health_secs: 15 * 60,
            host_active_secs: 60,
            host_idle_secs: 10 * 60,
            pause_when_host_locked: true,
            pause_when_host_low_power: true,
            pause_when_client_low_power: true,
            pause_when_on_battery: true,
        },
    }
}

/// The saved choice: a preset, or `custom` (T3's "Advanced") over a base preset with overrides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Choice {
    Performance,
    #[default]
    Balanced,
    BatterySaver,
    Custom,
}

/// What an Advanced setup changes from its base preset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Overrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_fetch_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_health_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_active_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_idle_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_when_host_locked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_when_host_low_power: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_when_client_low_power: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause_when_on_battery: Option<bool>,
}

/// T3's `BackgroundActivitySettings`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BackgroundActivity {
    pub profile: Choice,
    /// With `Custom`: the preset the overrides apply to.
    pub base_profile: Option<Profile>,
    pub overrides: Overrides,
}

impl BackgroundActivity {
    pub fn preset(profile: Profile) -> Self {
        Self {
            profile: match profile {
                Profile::Performance => Choice::Performance,
                Profile::Balanced => Choice::Balanced,
                Profile::BatterySaver => Choice::BatterySaver,
            },
            ..Self::default()
        }
    }

    /// The preset a custom setup builds on (T3's `getBackgroundActivityBaseProfile`).
    pub fn base(&self) -> Profile {
        match self.profile {
            Choice::Custom => self.base_profile.unwrap_or_default(),
            Choice::Performance => Profile::Performance,
            Choice::Balanced => Profile::Balanced,
            Choice::BatterySaver => Profile::BatterySaver,
        }
    }

    pub fn is_custom(&self) -> bool {
        self.profile == Choice::Custom
    }

    /// T3's `resolveBackgroundActivitySettings`.
    pub fn resolve(&self) -> Resolved {
        let base = preset(self.base());
        let o = if self.is_custom() {
            self.overrides
        } else {
            Overrides::default()
        };
        Resolved {
            profile: base.profile,
            git_fetch_secs: o.git_fetch_secs.unwrap_or(base.git_fetch_secs),
            provider_health_secs: o.provider_health_secs.unwrap_or(base.provider_health_secs),
            host_active_secs: o.host_active_secs.unwrap_or(base.host_active_secs),
            host_idle_secs: o.host_idle_secs.unwrap_or(base.host_idle_secs),
            pause_when_host_locked: o
                .pause_when_host_locked
                .unwrap_or(base.pause_when_host_locked),
            pause_when_host_low_power: o
                .pause_when_host_low_power
                .unwrap_or(base.pause_when_host_low_power),
            pause_when_client_low_power: o
                .pause_when_client_low_power
                .unwrap_or(base.pause_when_client_low_power),
            pause_when_on_battery: o
                .pause_when_on_battery
                .unwrap_or(base.pause_when_on_battery),
        }
    }

    /// Saving a shared policy keeps the overrides and changes their base (T3's
    /// `backgroundActivitySharedPolicySettings`).
    pub fn with_shared_policy(&self, profile: Profile) -> Self {
        Self {
            profile: Choice::Custom,
            base_profile: Some(profile),
            overrides: if self.is_custom() {
                self.overrides
            } else {
                Overrides::default()
            },
        }
    }

    /// Changes some values: the result is a custom setup over the same base that holds every
    /// resolved value (T3's `backgroundActivityOverrideSettings`), then [`Self::normalized`].
    pub fn with_overrides(&self, change: impl FnOnce(&mut Resolved)) -> Self {
        let mut resolved = self.resolve();
        change(&mut resolved);
        let overrides = Overrides {
            git_fetch_secs: Some(resolved.git_fetch_secs),
            provider_health_secs: Some(resolved.provider_health_secs),
            host_active_secs: Some(resolved.host_active_secs),
            host_idle_secs: Some(resolved.host_idle_secs),
            pause_when_host_locked: Some(resolved.pause_when_host_locked),
            pause_when_host_low_power: Some(resolved.pause_when_host_low_power),
            pause_when_client_low_power: Some(resolved.pause_when_client_low_power),
            pause_when_on_battery: Some(resolved.pause_when_on_battery),
        };
        Self {
            profile: Choice::Custom,
            base_profile: Some(self.base()),
            overrides,
        }
        .normalized()
    }

    /// T3's `normalizeBackgroundActivitySettings`: a custom setup that equals its base is that
    /// preset; otherwise only what differs from the base is kept. Matching another preset changes
    /// nothing, so the chosen policy stays.
    pub fn normalized(&self) -> Self {
        if !self.is_custom() {
            return Self::preset(self.base());
        }
        let resolved = self.resolve();
        let base = preset(self.base());
        if resolved == base {
            return Self::preset(self.base());
        }
        Self {
            profile: Choice::Custom,
            base_profile: Some(self.base()),
            overrides: Overrides {
                git_fetch_secs: differs(resolved.git_fetch_secs, base.git_fetch_secs),
                provider_health_secs: differs(
                    resolved.provider_health_secs,
                    base.provider_health_secs,
                ),
                host_active_secs: differs(resolved.host_active_secs, base.host_active_secs),
                host_idle_secs: differs(resolved.host_idle_secs, base.host_idle_secs),
                pause_when_host_locked: differs(
                    resolved.pause_when_host_locked,
                    base.pause_when_host_locked,
                ),
                pause_when_host_low_power: differs(
                    resolved.pause_when_host_low_power,
                    base.pause_when_host_low_power,
                ),
                pause_when_client_low_power: differs(
                    resolved.pause_when_client_low_power,
                    base.pause_when_client_low_power,
                ),
                pause_when_on_battery: differs(
                    resolved.pause_when_on_battery,
                    base.pause_when_on_battery,
                ),
            },
        }
    }
}

fn differs<T: PartialEq>(a: T, b: T) -> Option<T> {
    (a != b).then_some(a)
}

/// One reading of the machine (T3's `HostPowerSnapshot`); `None` is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Host {
    /// The session is locked.
    pub locked: Option<bool>,
    pub on_battery: Option<bool>,
    /// Windows' Battery saver (T3's low power mode).
    pub low_power: Option<bool>,
    /// Seconds since the last input anywhere on the machine.
    pub idle_secs: Option<u64>,
    /// The processors' speed limit as a percent of their maximum (T3's "CPU speed limit").
    pub speed_limit: Option<u8>,
}

/// T3's idle threshold: no input on the machine for a minute.
pub const IDLE_THRESHOLD_SECS: u64 = 60;

impl Host {
    /// T3's `idle` state: whether the person has been away from the machine for a minute (a
    /// locked session counts as idle); `None` when the idle time is not known.
    pub fn idle(&self) -> Option<bool> {
        if self.locked == Some(true) {
            return Some(true);
        }
        self.idle_secs.map(|s| s >= IDLE_THRESHOLD_SECS)
    }
}

/// What the window is doing (T3's client lease: `visible`, `focused`, `recentlyInteracted`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Window {
    pub visible: bool,
    pub focused: bool,
    /// When Ochre last saw input, on the clock the caller passes as `now`.
    pub last_input: Option<f64>,
}

impl Window {
    /// T3's `isForegroundLease`.
    pub fn foreground(&self, now: f64) -> bool {
        self.visible
            && (self.focused
                || self
                    .last_input
                    .is_some_and(|at| at <= now && now - at <= RECENT_INTERACTION_SECS))
    }
}

/// T3's `isHostConstrained`. A reading that is not known pauses nothing.
pub fn host_constrained(host: &Host, settings: &Resolved) -> bool {
    (settings.pause_when_host_locked && host.locked == Some(true))
        || (settings.pause_when_host_low_power && host.low_power == Some(true))
        || (settings.pause_when_on_battery && host.on_battery == Some(true))
}

/// T3's `shouldRunScopeWork` for the one window: Git status and provider health refreshes run
/// when the host allows, the window is not on low power (Windows has one Battery saver for both),
/// and the window is in the foreground; the performance profile ignores the foreground.
pub fn may_run_scoped(window: &Window, host: &Host, settings: &Resolved, now: f64) -> bool {
    if host_constrained(host, settings) {
        return false;
    }
    if settings.pause_when_client_low_power && host.low_power == Some(true) {
        return false;
    }
    settings.profile == Profile::Performance || window.foreground(now)
}

/// T3's `shouldRunHostWork`: host state only.
pub fn may_run_host_work(host: &Host, settings: &Resolved) -> bool {
    !host_constrained(host, settings)
}

/// How long to wait before reading the host again: the active interval while the window is in
/// the foreground, the idle one otherwise (T3's "Host power monitor" and "Idle host monitor").
pub fn host_poll_secs(window: &Window, settings: &Resolved, now: f64) -> u64 {
    if window.foreground(now) {
        settings.host_active_secs
    } else {
        settings.host_idle_secs
    }
}

/// A recurring job on a fake-clock-friendly schedule: due once its interval has passed since it
/// last ran, and never while paused.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timer {
    last: Option<f64>,
}

impl Timer {
    /// Whether the job runs now; when it does the timer restarts. `interval_secs` 0 turns it off.
    pub fn due(&mut self, now: f64, interval_secs: u64, allowed: bool) -> bool {
        if interval_secs == 0 || !allowed {
            return false;
        }
        let ready = self
            .last
            .is_none_or(|at| now < at || now - at >= interval_secs as f64);
        if ready {
            self.last = Some(now);
        }
        ready
    }

    /// Makes the next [`Self::due`] fire at once, as after a refresh asked for by hand.
    pub fn restart(&mut self, now: f64) {
        self.last = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(visible: bool, focused: bool, last_input: Option<f64>) -> Window {
        Window {
            visible,
            focused,
            last_input,
        }
    }

    #[test]
    fn presets_are_t3s_table() {
        let p = preset(Profile::Performance);
        assert_eq!((p.git_fetch_secs, p.provider_health_secs), (15, 60));
        assert_eq!((p.host_active_secs, p.host_idle_secs), (30, 120));
        assert!(p.pause_when_host_locked && !p.pause_when_host_low_power);
        let b = preset(Profile::Balanced);
        assert_eq!((b.git_fetch_secs, b.provider_health_secs), (30, 300));
        assert_eq!((b.host_active_secs, b.host_idle_secs), (30, 300));
        assert!(b.pause_when_host_low_power && b.pause_when_client_low_power);
        assert!(!b.pause_when_on_battery);
        let s = preset(Profile::BatterySaver);
        assert_eq!((s.git_fetch_secs, s.provider_health_secs), (0, 900));
        assert_eq!((s.host_active_secs, s.host_idle_secs), (60, 600));
        assert!(s.pause_when_on_battery);
        assert_eq!(BackgroundActivity::default().resolve(), b);
    }

    #[test]
    fn values_that_match_another_preset_keep_the_chosen_policy() {
        let saver = BackgroundActivity::default().with_shared_policy(Profile::BatterySaver);
        let b = preset(Profile::Balanced);
        let same = saver.with_overrides(|r| {
            *r = Resolved {
                profile: r.profile,
                ..b
            }
        });
        assert!(same.is_custom());
        assert_eq!(same.base(), Profile::BatterySaver);
        assert_eq!(same.resolve().git_fetch_secs, b.git_fetch_secs);
    }

    #[test]
    fn overrides_normalize_like_t3() {
        let base = BackgroundActivity::default();
        // A change makes a custom setup that keeps only what differs.
        let custom = base.with_overrides(|r| r.git_fetch_secs = 45);
        assert!(custom.is_custom());
        assert_eq!(custom.base(), Profile::Balanced);
        assert_eq!(
            custom.overrides,
            Overrides {
                git_fetch_secs: Some(45),
                ..Overrides::default()
            }
        );
        assert_eq!(custom.resolve().git_fetch_secs, 45);
        // Putting it back collapses to the preset.
        assert_eq!(
            custom.with_overrides(|r| r.git_fetch_secs = 30),
            BackgroundActivity::default()
        );
        // The shared policy changes the base and keeps the overrides.
        let shared = custom.with_shared_policy(Profile::Performance);
        assert_eq!(shared.base(), Profile::Performance);
        assert_eq!(shared.resolve().git_fetch_secs, 45);
        assert_eq!(shared.resolve().provider_health_secs, 60);
    }

    #[test]
    fn the_host_pauses_work_by_the_profile() {
        let locked = Host {
            locked: Some(true),
            ..Host::default()
        };
        let battery = Host {
            on_battery: Some(true),
            ..Host::default()
        };
        let saver_on = Host {
            low_power: Some(true),
            ..Host::default()
        };
        let unknown = Host::default();
        let balanced = preset(Profile::Balanced);
        let performance = preset(Profile::Performance);
        let battery_saver = preset(Profile::BatterySaver);
        assert!(host_constrained(&locked, &balanced));
        assert!(host_constrained(&locked, &performance));
        assert!(!host_constrained(&battery, &balanced));
        assert!(host_constrained(&battery, &battery_saver));
        assert!(host_constrained(&saver_on, &balanced));
        assert!(!host_constrained(&saver_on, &performance));
        assert!(!host_constrained(&unknown, &battery_saver));
        assert!(!may_run_host_work(&locked, &balanced));
        assert!(may_run_host_work(&battery, &balanced));
    }

    #[test]
    fn scoped_work_follows_the_window_unless_performance() {
        let host = Host::default();
        let balanced = preset(Profile::Balanced);
        let performance = preset(Profile::Performance);
        let now = 1000.0;
        assert!(may_run_scoped(
            &window(true, true, None),
            &host,
            &balanced,
            now
        ));
        // Hidden or minimized: only performance carries on.
        assert!(!may_run_scoped(
            &window(false, true, Some(now)),
            &host,
            &balanced,
            now
        ));
        assert!(may_run_scoped(
            &window(false, false, None),
            &host,
            &performance,
            now
        ));
        // Visible but unfocused: recent input keeps it in the foreground for 45 s.
        let unfocused = |at| window(true, false, Some(at));
        assert!(may_run_scoped(
            &unfocused(now - 45.0),
            &host,
            &balanced,
            now
        ));
        assert!(!may_run_scoped(
            &unfocused(now - 46.0),
            &host,
            &balanced,
            now
        ));
        assert!(!may_run_scoped(
            &window(true, false, None),
            &host,
            &balanced,
            now
        ));
        // The host wins over the window, even for performance.
        let locked = Host {
            locked: Some(true),
            ..Host::default()
        };
        assert!(!may_run_scoped(
            &window(true, true, None),
            &locked,
            &performance,
            now
        ));
        // Battery saver pauses scoped work through the client rule as well.
        let saver_on = Host {
            low_power: Some(true),
            ..Host::default()
        };
        let mut custom = balanced;
        custom.pause_when_host_low_power = false;
        assert!(!may_run_scoped(
            &window(true, true, None),
            &saver_on,
            &custom,
            now
        ));
        custom.pause_when_client_low_power = false;
        assert!(may_run_scoped(
            &window(true, true, None),
            &saver_on,
            &custom,
            now
        ));
    }

    #[test]
    fn the_host_is_read_more_slowly_when_nobody_is_looking() {
        let balanced = preset(Profile::Balanced);
        let now = 500.0;
        assert_eq!(
            host_poll_secs(&window(true, true, None), &balanced, now),
            30
        );
        assert_eq!(
            host_poll_secs(&window(false, false, None), &balanced, now),
            300
        );
    }

    #[test]
    fn a_timer_runs_once_per_interval_and_not_while_paused() {
        let mut t = Timer::default();
        assert!(t.due(0.0, 30, true));
        assert!(!t.due(29.0, 30, true));
        // Paused time does not count as a run: it fires as soon as work is allowed again.
        assert!(!t.due(31.0, 30, false));
        assert!(t.due(32.0, 30, true));
        assert!(!t.due(40.0, 30, true));
        // Zero is off, and a clock that went back restarts it.
        assert!(!t.due(100.0, 0, true));
        assert!(t.due(10.0, 30, true));
        t.restart(100.0);
        assert!(!t.due(110.0, 30, true));
        assert!(t.due(130.0, 30, true));
    }

    #[test]
    fn settings_round_trip_in_t3s_shape() {
        let custom = BackgroundActivity::default().with_overrides(|r| {
            r.git_fetch_secs = 45;
            r.pause_when_on_battery = true;
        });
        let json = serde_json::to_string(&custom).expect("serialize");
        assert_eq!(
            json,
            r#"{"profile":"custom","baseProfile":"balanced","overrides":{"gitFetchSecs":45,"pauseWhenOnBattery":true}}"#
        );
        assert_eq!(
            serde_json::from_str::<BackgroundActivity>(&json).expect("parse"),
            custom
        );
        assert_eq!(
            serde_json::from_str::<BackgroundActivity>("{}").expect("parse"),
            BackgroundActivity::default()
        );
    }
}
