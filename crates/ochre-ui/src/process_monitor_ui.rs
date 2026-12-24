//! T3's process monitor sections of the Diagnostics page (`ResourceTelemetryDiagnostics.tsx`):
//! the Resource monitor stats, the Resource timeline and the Live process tree.
//!
//! The page holds a [`ProcessMonitorGuard`] while it is on screen, so the engine samples every
//! second only then; the UI repaints when a new reading arrives (`process_monitor_tick`).

use ochre_i18n::{jsx, t};
use std::collections::HashSet;
use std::sync::Arc;

use crate::dialog::Dialog;
use ochre_client::TopicWatch;
use ochre_wire::method;
use ochre_wire::process_monitor::{
    self as monitor_data, Health, History, ProcessCategory, ProcessEntry, ProcessSignal,
    ProcessSnapshot, ProcessSummary, SignalResult, Status as MonitorStatus,
};
use rune::{Color, El, TextStyle, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, Kit};

use crate::app::{AppState, Incoming};
use crate::diagnostics_ui::{card_section_icon, header_icon};
use crate::icons;
use crate::settings_view::format_bytes;

/// T3's `HISTORY_WINDOWS`: the choice and the bucket it is drawn in.
const WINDOWS: [(&str, u64, u64); 4] = [
    ("5m", 5 * 60_000, 15_000),
    ("15m", 15 * 60_000, 30_000),
    ("30m", 30 * 60_000, 60_000),
    ("1h", 60 * 60_000, 2 * 60_000),
];
const DEFAULT_WINDOW: usize = 1;
/// T3 re-reads the history while the page is open.
const HISTORY_REFRESH_SECONDS: f64 = 5.0;
/// `h-32` less the chart's `pt-3` and `pb-2`.
const CHART_BARS_HEIGHT: f32 = 108.0;

/// The process sections' state.
pub(crate) struct ProcessPanel {
    guard: Option<TopicWatch>,
    snapshot: Option<Arc<ProcessSnapshot>>,
    health: Option<Health>,
    seen_seq: u64,
    next_check: f64,
    history: Option<History>,
    window: usize,
    history_at: f64,
    collapsed: HashSet<(u32, u64)>,
    signaling: HashSet<(u32, u64)>,
    /// A SIGKILL waiting for the user's yes (pid, start time).
    confirm_kill: Option<(u32, u64)>,
    refreshing: bool,
    /// "Retry monitor" is restarting the sampler.
    retrying: bool,
}

impl Default for ProcessPanel {
    fn default() -> Self {
        Self {
            guard: None,
            snapshot: None,
            health: None,
            seen_seq: 0,
            next_check: 0.0,
            history: None,
            window: DEFAULT_WINDOW,
            history_at: 0.0,
            collapsed: HashSet::new(),
            signaling: HashSet::new(),
            confirm_kill: None,
            refreshing: false,
            retrying: false,
        }
    }
}

impl AppState {
    /// Subscribes to the monitor while the Diagnostics page is on screen and takes each new
    /// reading; returns whether anything changed.
    pub(crate) fn process_monitor_tick(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let visible = self.settings_open
            && self.diagnostics.open
            && crate::settings_view::PAGES.get(self.settings_page) == Some(&"Maintenance");
        let panel = &mut self.diagnostics.processes;
        if !visible {
            if panel.guard.is_some() {
                panel.guard = None;
                panel.snapshot = None;
                panel.health = None;
                panel.history = None;
                panel.seen_seq = 0;
                panel.confirm_kill = None;
            }
            return false;
        }
        let client = self.client.clone();
        let panel = &mut self.diagnostics.processes;
        if panel.guard.is_none() {
            panel.guard = Some(client.watch_topic(monitor_data::TOPIC));
            panel.history_at = f64::NEG_INFINITY;
            // The host state shows what the machine is doing now.
            self.host_reading_due();
        }
        let panel = &mut self.diagnostics.processes;
        let mut changed = false;
        let arrivals = client.topic_arrivals(monitor_data::TOPIC);
        if arrivals != panel.seen_seq {
            panel.seen_seq = arrivals;
            if let Some((_, feed)) = client.topic_as::<monitor_data::Feed>(monitor_data::TOPIC) {
                panel.snapshot = feed.snapshot.map(Arc::new);
                panel.health = Some(feed.health);
            }
            changed = true;
        }
        if panel.snapshot.is_some() && clock - panel.history_at >= HISTORY_REFRESH_SECONDS {
            self.read_process_history(clock);
            changed = true;
        }
        crate::app::wake_every(clock, &mut self.diagnostics.processes.next_check, 0.5, tx);
        changed
    }

    /// The header's refresh: one reading now, then the tick shows it.
    fn refresh_process_snapshot(&mut self) {
        if std::mem::replace(&mut self.diagnostics.processes.refreshing, true) {
            return;
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            let _ = client
                .call::<method::ProcessSampleNow>(Default::default())
                .await;
            Incoming::ProcessRead
        });
    }

    pub(crate) fn process_read_done(&mut self) {
        self.diagnostics.processes.refreshing = false;
        self.diagnostics.processes.retrying = false;
    }

    /// T3's "Retry monitor": restarts the sampler and reads once.
    fn retry_process_monitor(&mut self) {
        if std::mem::replace(&mut self.diagnostics.processes.retrying, true) {
            return;
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            let _ = client
                .call::<method::ProcessRetry>(Default::default())
                .await;
            Incoming::ProcessRead
        });
    }

    fn signal_process_now(&mut self, pid: u32, start_time_ms: u64, signal: ProcessSignal) {
        if !self
            .diagnostics
            .processes
            .signaling
            .insert((pid, start_time_ms))
        {
            return;
        }
        let client = self.client.clone();
        self.spawn_message(async move {
            let result = client
                .call::<method::ProcessSignalMethod>(monitor_data::SignalParams {
                    pid,
                    start_time_ms,
                    signal,
                })
                .await
                .unwrap_or_else(|error| SignalResult {
                    pid,
                    signal: signal.name().to_owned(),
                    signaled: false,
                    message: Some(error.to_string()),
                });
            Incoming::ProcessSignaled {
                start_time_ms,
                signal,
                result,
            }
        });
    }

    pub(crate) fn process_signaled(
        &mut self,
        start_time_ms: u64,
        signal: ProcessSignal,
        result: SignalResult,
    ) {
        self.diagnostics
            .processes
            .signaling
            .remove(&(result.pid, start_time_ms));
        if !result.signaled {
            let message = result.message.unwrap_or_else(|| {
                t!(
                    "Failed to send {signal} to process {pid}.",
                    signal = signal.name(),
                    pid = result.pid
                )
            });
            self.toast(
                t!("Could not send {signal}", signal = signal.name()),
                Some(message),
                true,
                ochre_wire::source_control::Cta::None,
            );
        }
        // The row goes away on the next reading.
        self.refresh_process_snapshot();
    }

    fn set_history_window(&mut self, index: usize) {
        self.diagnostics.processes.window = index;
        self.read_process_history(self.clock);
    }

    /// Asks the host for the chart's history; it lands when the answer does.
    fn read_process_history(&mut self, clock: f64) {
        let (_, window_ms, bucket_ms) = WINDOWS[self.diagnostics.processes.window];
        self.diagnostics.processes.history_at = clock;
        self.call_then::<method::ProcessHistory>(
            monitor_data::HistoryParams {
                window_ms,
                bucket_ms,
            },
            |state, answer| state.diagnostics.processes.history = answer.ok(),
        );
    }
}

// ---- Formatting (T3's `ResourceTelemetryDiagnostics.logic.ts`) ----

fn format_rate(bytes_per_second: f64) -> String {
    format!(
        "{}/s",
        format_bytes(bytes_per_second.max(0.0).round() as u64)
    )
}

/// JavaScript's `toFixed` then `.replace(/\.0+$/, "")`.
fn trimmed(value: f64, decimals: usize) -> String {
    let fixed = format!("{value:.decimals$}");
    match fixed.split_once('.') {
        Some((whole, fraction)) if fraction.bytes().all(|b| b == b'0') => whole.to_owned(),
        _ => fixed,
    }
}

/// T3's `formatCpuTime`, picking the unit after rounding so 59.97 seconds never reads "60s".
pub(crate) fn format_cpu_time(seconds: f64) -> String {
    let format = |value: f64| trimmed(value, if value >= 10.0 { 1 } else { 2 });
    let short_seconds = format(seconds);
    if short_seconds.parse::<f64>().unwrap_or(0.0) < 60.0 {
        return t!(
            "{value}s",
            context = "CPU time in seconds",
            value = short_seconds
        );
    }
    let short_minutes = format(seconds / 60.0);
    if short_minutes.parse::<f64>().unwrap_or(0.0) < 60.0 {
        return t!(
            "{value}m",
            context = "CPU time in minutes",
            value = short_minutes
        );
    }
    t!(
        "{value}h",
        context = "CPU time in hours",
        value = trimmed(seconds / 3_600.0, 2)
    )
}

/// T3's `formatSamplingStatus`.
pub(crate) fn format_sampling_status(interval_ms: u64) -> String {
    if interval_ms == 0 {
        return t!("Sampling on demand");
    }
    if interval_ms < 1_000 {
        return t!("Sampling every {ms} ms", ms = interval_ms);
    }
    let seconds = interval_ms as f64 / 1_000.0;
    let shown = ochre_i18n::format::Formats::current().decimal(seconds, 1);
    t!(
        "{count, plural, one {Sampling every {seconds} second} other {Sampling every {seconds} seconds}}",
        count = seconds,
        seconds = shown
    )
}

/// T3's `categoryLabel` for the categories Ochre has.
fn category_label(category: ProcessCategory) -> String {
    match category {
        ProcessCategory::Server => t!("Server"),
        ProcessCategory::ServerChild => t!("Backend child"),
    }
}

/// T3's `resourceHistoryBarHeight`, as a share of the chart.
fn bar_share(value: f64, max: f64, minimum_visible_percent: f64) -> f64 {
    if value <= 0.0 {
        return 0.0;
    }
    (value / max.max(1.0) * 100.0).max(minimum_visible_percent) / 100.0
}

/// T3's `visibleResourceTelemetryProcesses`: collapsing a row hides what is under it.
fn visible_processes<'a>(
    processes: &'a [ProcessEntry],
    collapsed: &HashSet<(u32, u64)>,
) -> Vec<&'a ProcessEntry> {
    let mut by_parent: std::collections::HashMap<u32, Vec<&ProcessEntry>> = Default::default();
    for p in processes {
        by_parent.entry(p.ppid).or_default().push(p);
    }
    let mut hidden: HashSet<(u32, u64)> = HashSet::new();
    fn hide(
        pid: u32,
        by_parent: &std::collections::HashMap<u32, Vec<&ProcessEntry>>,
        hidden: &mut HashSet<(u32, u64)>,
    ) {
        for child in by_parent.get(&pid).into_iter().flatten() {
            // Depth 0 rows are their own roots.
            if child.depth == 0 {
                continue;
            }
            if hidden.insert((child.pid, child.start_time_ms)) {
                hide(child.pid, by_parent, hidden);
            }
        }
    }
    for p in processes {
        if collapsed.contains(&(p.pid, p.start_time_ms)) {
            hide(p.pid, &by_parent, &mut hidden);
        }
    }
    processes
        .iter()
        .filter(|p| !hidden.contains(&(p.pid, p.start_time_ms)))
        .collect()
}

// ---- The sections ----

pub(crate) fn sections(state: &AppState, kit: &Kit, now: i64) -> Vec<El> {
    vec![
        monitor_section(state, kit, now),
        host_section(state, kit),
        timeline_section(state, kit),
        tree_section(state, kit),
    ]
}

/// T3's `LastSampleLabel`.
fn last_sample(kit: &Kit, sampled_at: Option<u64>, now: i64) -> El {
    let (label, color) = match sampled_at {
        Some(at) => (
            t!(
                "Updated {time}",
                time = crate::diff_sources::relative_ms(at as i64, now)
            ),
            kit.c.text_faint,
        ),
        None => (jsx!("Waiting for sample"), kit.c.text_faint),
    };
    text(label)
        .font(TextStyle::new(11.0, 400.0))
        .color(color)
        .nowrap()
}

fn icon_stat(
    kit: &Kit,
    icon: &'static rune::Icon,
    label: &str,
    value: String,
    detail: Option<String>,
    tone_color: Option<Color>,
    divider: bool,
) -> El {
    let mut block = col()
        .grow(1.0)
        .min_w(0.0)
        .px(14.0)
        .py(14.0)
        .gap(6.0)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(rune::icon(icon, 14.0).color(kit.c.icon_faint))
                .child(
                    text(label.to_uppercase())
                        .font(TextStyle::new(11.0, 600.0))
                        .color(kit.c.text_faint)
                        .truncate(),
                ),
        )
        .child(
            el().h(32.0).center_y().child(
                text(value)
                    .font(TextStyle::new(19.0, 600.0).mono())
                    .color(tone_color.unwrap_or(kit.c.text_base))
                    .truncate(),
            ),
        );
    if let Some(detail) = detail {
        block = block.child(
            text(detail)
                .font(TextStyle::new(11.0, 400.0))
                .color(kit.c.text_faint)
                .wrap(),
        );
    }
    if divider {
        block = block.border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted);
    }
    block
}

fn monitor_section(state: &AppState, kit: &Kit, now: i64) -> El {
    let panel = &state.diagnostics.processes;
    let snapshot = panel.snapshot.as_deref();
    let total = snapshot.map(|s| &s.total);
    let actions = row()
        .gap(8.0)
        .center_y()
        .child(last_sample(kit, snapshot.map(|s| s.sampled_at_ms), now))
        .child(header_icon(
            kit,
            "diagnostics-refresh-processes",
            &icons::REFRESH,
            &t!("Refresh resource telemetry"),
            panel.refreshing,
            |state, _| state.refresh_process_snapshot(),
        ));

    let interval = snapshot.map(|s| s.sample_interval_ms);
    let status = row()
        .gap(8.0)
        .center_y()
        .child(
            el().size(6.0, 6.0)
                .radius(3.0)
                .fill(if interval.is_some_and(|i| i > 0) {
                    kit.c.success.icon
                } else {
                    kit.c.icon_faint
                }),
        )
        .child(
            text(match interval {
                Some(ms) => format_sampling_status(ms),
                None => t!("Sampling every ..."),
            })
            .font(TextStyle::new(11.0, 400.0))
            .color(kit.c.text_faint)
            .nowrap(),
        );
    let intro = row()
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(12.0)
        .center_y()
        .flex_wrap()
        .fill(kit.alpha(kit.c.layer_03, 0.45))
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(jsx!("Ochre system footprint").to_uppercase())
                        .font(TextStyle::new(11.0, 600.0))
                        .color(kit.c.text_faint),
                )
                .child(
                    text(jsx!("Live counters for Ochre, its agents and terminals."))
                        .font(kit.ty.small)
                        .color(kit.c.text_muted)
                        .wrap(),
                ),
        )
        .child(status);

    let observed =
        |v: Option<u64>| v.map(|bytes| t!("{bytes} observed", bytes = format_bytes(bytes)));
    let write_rate = total.map_or(0.0, |t| t.io_write_bytes_per_second);
    let write_tone = if write_rate >= 10.0 * 1_024.0 * 1_024.0 {
        Some(kit.c.danger.fg)
    } else if write_rate >= 1_024.0 * 1_024.0 {
        Some(kit.c.warning.fg)
    } else {
        None
    };
    let dots = "...".to_owned();
    let stats = row()
        .w_full()
        .child(icon_stat(
            kit,
            &icons::CPU,
            &t!("Current CPU"),
            total.map_or(dots.clone(), |t| format!("{:.1}%", t.current_cpu_percent)),
            total.map(|t| {
                t!(
                    "{time} observed CPU time",
                    time = format_cpu_time(t.cpu_time_ms as f64 / 1_000.0)
                )
            }),
            None,
            false,
        ))
        .child(icon_stat(
            kit,
            &icons::MEMORY_STICK,
            &t!("Resident memory"),
            total.map_or(dots.clone(), |t| format_bytes(t.current_rss_bytes)),
            total.map(|t| {
                t!(
                    "{bytes} combined process peaks",
                    bytes = format_bytes(t.peak_rss_bytes)
                )
            }),
            None,
            true,
        ))
        .child(icon_stat(
            kit,
            &icons::ACTIVITY,
            &t!("Process count"),
            total.map_or(dots.clone(), |t| t.process_count.to_string()),
            total.map(|t| {
                t!(
                    "{processStarts, plural, one {{processStarts} start} other {{processStarts} starts}} · {processExits, plural, one {{processExits} exit} other {{processExits} exits}}",
                    processStarts = t.process_starts,
                    processExits = t.process_exits
                )
            }),
            None,
            true,
        ))
        .child(icon_stat(
            kit,
            &icons::HARD_DRIVE,
            &t!("Read throughput"),
            total.map_or(dots.clone(), |t| format_rate(t.io_read_bytes_per_second)),
            observed(total.map(|t| t.io_read_bytes)),
            None,
            true,
        ))
        .child(icon_stat(
            kit,
            &icons::DATABASE,
            &t!("Write throughput"),
            total.map_or(dots, |t| format_rate(t.io_write_bytes_per_second)),
            observed(total.map(|t| t.io_write_bytes)),
            write_tone,
            true,
        ))
        .child(icon_stat(
            kit,
            &icons::GAUGE,
            &t!("CPU speed limit"),
            match (snapshot.is_some(), state.host_reading().speed_limit) {
                (false, _) => "...".to_owned(),
                (true, None) => t!("Unknown"),
                (true, Some(limit)) => format!("{limit}%"),
            },
            snapshot.map(|_| t!("{thermalState} thermal state", thermalState = "unknown")),
            state
                .host_reading()
                .speed_limit
                .filter(|limit| *limit < 80)
                .map(|_| kit.c.warning.fg),
            true,
        ));

    let mut body = col().w_full().child(intro).child(stats);
    if let Some(note) = snapshot.and_then(|s| s.note.as_ref()) {
        body = body.child(
            row()
                .w_full()
                .px(20.0)
                .py(12.0)
                .gap(8.0)
                .items_start()
                .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted)
                .child(rune::icon(&icons::ALERT, 14.0).color(kit.c.warning.fg))
                .child(
                    text(note.clone())
                        .font(kit.ty.small)
                        .color(kit.c.warning.fg)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    card_section_icon(
        kit,
        "diagnostics-resource-monitor",
        &t!("Resource monitor"),
        Some(&icons::ACTIVITY),
        Some(actions),
        body,
    )
}

// ---- Host & collection ----

/// T3's `DetailRow`: a label and a value, a rule above every row but the first.
fn detail_row(kit: &Kit, label: String, value: String, tone: Option<Color>, first: bool) -> El {
    let mut r = row()
        .w_full()
        .gap(16.0)
        .py(10.0)
        .center_y()
        .child(
            text(label)
                .font(TextStyle::new(11.0, 400.0))
                .color(kit.c.text_muted)
                .grow(1.0),
        )
        .child(
            text(value)
                .font(TextStyle::new(11.0, 400.0).mono())
                .color(tone.unwrap_or(kit.c.text_base))
                .truncate()
                .min_w(0.0),
        );
    if !first {
        r = r.border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted);
    }
    r
}

fn column_heading(kit: &Kit, icon: &'static rune::Icon, title: String) -> El {
    row()
        .gap(8.0)
        .center_y()
        .child(
            el().size(24.0, 24.0)
                .center()
                .radius(6.0)
                .fill(kit.c.layer_02)
                .child(rune::icon(icon, 14.0).color(kit.c.icon_muted)),
        )
        .child(
            text(title.to_uppercase())
                .font(TextStyle::new(11.0, 600.0))
                .color(kit.c.text_faint),
        )
}

/// T3's `formatDurationMicros`.
fn format_micros(value: u64) -> String {
    let v = value as f64;
    if v < 1_000.0 {
        format!("{} \u{b5}s", v.round())
    } else if v < 1_000_000.0 {
        format!("{} ms", trimmed(v / 1_000.0, 2))
    } else {
        format!("{} s", trimmed(v / 1_000_000.0, 2))
    }
}

fn host_section(state: &AppState, kit: &Kit) -> El {
    let host = state.host_reading();
    let panel = &state.diagnostics.processes;
    let health = panel.health.unwrap_or(Health {
        status: MonitorStatus::Starting,
        collection_micros: 0,
        restarts: 0,
    });
    let unknown = || t!("Unknown");
    let flag = |value: Option<bool>, yes: String, no: String| match value {
        Some(true) => yes,
        Some(false) => no,
        None => unknown(),
    };
    let idle = format!(
        "{}{}",
        flag(
            host.idle(),
            t!("Idle", context = "host power state"),
            t!("Active", context = "host power state")
        ),
        host.idle_secs
            .map_or(String::new(), |secs| format!(" \u{b7} {secs}s"))
    );
    let hosted = col()
        .grow(1.0)
        .min_w(0.0)
        .px(20.0)
        .py(16.0)
        .gap(4.0)
        .child(column_heading(kit, &icons::BATTERY, jsx!("Host state")))
        .child(detail_row(
            kit,
            t!("Power source"),
            flag(host.on_battery, t!("Battery"), t!("External power")),
            None,
            true,
        ))
        .child(detail_row(
            kit,
            t!("Low power mode"),
            flag(host.low_power, t!("Enabled"), t!("Disabled")),
            None,
            false,
        ))
        .child(detail_row(kit, t!("Idle"), idle, None, false))
        .child(detail_row(
            kit,
            t!("Session"),
            flag(host.locked, t!("Locked"), t!("Unlocked")),
            None,
            false,
        ))
        .child(detail_row(
            kit,
            t!("Thermal"),
            "unknown".to_owned(),
            None,
            false,
        ));
    let (badge, badge_color) = match health.status {
        MonitorStatus::Healthy => (health.status.word(), kit.c.success.fg),
        MonitorStatus::Starting | MonitorStatus::Degraded => {
            (health.status.word(), kit.c.warning.fg)
        }
        _ => (health.status.word(), kit.c.danger.fg),
    };
    let note = state
        .diagnostics
        .processes
        .snapshot
        .as_deref()
        .and_then(|s| s.note.clone())
        .unwrap_or_else(|| t!("No reported errors"));
    let source = row()
        .w_full()
        .gap(16.0)
        .py(10.0)
        .items_start()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(t!("Native process monitor"))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base),
                )
                .child(
                    text(note)
                        .font(TextStyle::new(11.0, 400.0))
                        .color(kit.c.text_muted)
                        .wrap(),
                ),
        )
        .child(
            text(badge.to_uppercase())
                .font(TextStyle::new(11.0, 600.0))
                .color(badge_color),
        );
    let collection = col()
        .grow(1.0)
        .min_w(0.0)
        .px(20.0)
        .py(16.0)
        .gap(4.0)
        .border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted)
        .child(column_heading(
            kit,
            &icons::GAUGE,
            jsx!("Collection health"),
        ))
        .child(source)
        .child(detail_row(
            kit,
            t!("Collection time"),
            format_micros(health.collection_micros),
            None,
            false,
        ))
        .child(detail_row(
            kit,
            t!("Restarts"),
            health.restarts.to_string(),
            None,
            false,
        ));
    let retry = health.status.needs_retry().then(|| {
        let mut button = Button::new(jsx!("Retry monitor"))
            .control_size(rune_kit::ControlSize::Small)
            .variant(ButtonVariant::Outline);
        if !panel.retrying {
            button = button.on_press(|state: &mut AppState| state.retry_process_monitor());
        }
        button
            .disabled(panel.retrying)
            .build(kit)
            .key("diagnostics-retry-monitor")
    });
    card_section_icon(
        kit,
        "diagnostics-host-collection",
        &t!("Host & collection"),
        Some(&icons::GAUGE),
        retry,
        row().w_full().child(hosted).child(collection),
    )
}

// ---- Resource timeline ----

fn window_toggle(state: &AppState, kit: &Kit) -> El {
    let selected = state.diagnostics.processes.window;
    let mut group = row()
        .gap(2.0)
        .padding(2.0)
        .radius(kit.radius.md)
        .border(1.0, kit.c.border_muted)
        .fill(kit.c.layer_02);
    for (index, (label, _, _)) in WINDOWS.iter().enumerate() {
        let on = index == selected;
        group = group.child(
            el().key(format!("diagnostics-window-{label}"))
                .role("button")
                .label(label.to_string())
                .focusable(true)
                .h(24.0)
                .px(10.0)
                .center()
                .radius(kit.radius.sm)
                .fill(if on {
                    kit.c.layer_04
                } else {
                    Color::TRANSPARENT
                })
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| state.set_history_window(index))
                .child(
                    text(*label)
                        .font(TextStyle::new(12.0, 500.0))
                        .color(if on {
                            kit.c.text_base
                        } else {
                            kit.c.text_muted
                        })
                        .nowrap(),
                ),
        );
    }
    group
}

fn legend_item(kit: &Kit, color: Color, label: &str) -> El {
    row()
        .gap(6.0)
        .center_y()
        .child(el().size(12.0, 6.0).radius(3.0).fill(color))
        .child(
            text(label)
                .font(TextStyle::new(11.0, 400.0))
                .color(kit.c.text_faint)
                .nowrap(),
        )
}

fn bar(height: f32, color: Color) -> El {
    el().grow(1.0).h(height).radius(1.5).fill(color).self_end()
}

fn chart(kit: &Kit, history: Option<&History>) -> El {
    let buckets = history.map_or(&[][..], |h| h.buckets.as_slice());
    let cpu_color = kit.alpha(kit.c.text_base, 0.65);
    let read_color = kit.alpha(kit.c.info.fg, 0.7);
    let write_color = kit.alpha(kit.c.warning.fg, 0.8);
    let max_cpu = buckets
        .iter()
        .map(|b| b.avg_cpu_percent)
        .fold(1.0_f64, f64::max);
    let max_io = buckets
        .iter()
        .map(|b| (b.io_read_bytes + b.io_write_bytes) as f64)
        .fold(1.0_f64, f64::max);
    let height = |share: f64| (share as f32 * CHART_BARS_HEIGHT).max(0.0);

    let mut bars = row()
        .w_full()
        .h(128.0)
        .px(8.0)
        .pt(12.0)
        .pb(8.0)
        .gap(4.0)
        .items_end()
        .radius(kit.radius.lg)
        .border(1.0, kit.alpha(kit.c.border_muted, 0.8));
    for bucket in buckets {
        let cpu = height(bar_share(bucket.avg_cpu_percent, max_cpu, 2.0));
        let read = height(bar_share(bucket.io_read_bytes as f64, max_io, 1.0));
        let write = height(bar_share(bucket.io_write_bytes as f64, max_io, 1.0));
        let tip = [
            t!(
                "CPU avg {percent}%",
                percent = format!("{:.1}", bucket.avg_cpu_percent)
            ),
            t!(
                "CPU peak {percent}%",
                percent = format!("{:.1}", bucket.max_cpu_percent)
            ),
            t!("Read {bytes}", bytes = format_bytes(bucket.io_read_bytes)),
            t!("Write {bytes}", bytes = format_bytes(bucket.io_write_bytes)),
        ]
        .join("\n");
        bars = bars.child(
            row()
                .grow(1.0)
                .min_w(4.0)
                .h_full()
                .gap(1.0)
                .items_end()
                .help(tip)
                .child(bar(cpu, cpu_color))
                .child(bar(read, read_color))
                .child(bar(write, write_color)),
        );
    }
    col()
        .w_full()
        .px(20.0)
        .py(16.0)
        .gap(12.0)
        .child(
            row()
                .gap(16.0)
                .flex_wrap()
                .child(legend_item(kit, cpu_color, &jsx!("CPU average")))
                .child(legend_item(kit, read_color, &jsx!("I/O reads")))
                .child(legend_item(kit, write_color, &jsx!("I/O writes"))),
        )
        .child(bars)
}

/// A column: a title and its share of the row (`weight`) or a fixed width.
#[derive(Clone, Copy)]
struct Column {
    title: fn() -> String,
    weight: f32,
    fixed: Option<f32>,
    right: bool,
}

const fn col_w(title: fn() -> String, weight: f32, right: bool) -> Column {
    Column {
        title,
        weight,
        fixed: None,
        right,
    }
}

const fn fixed_w(title: fn() -> String, width: f32, right: bool) -> Column {
    Column {
        title,
        weight: 0.0,
        fixed: Some(width),
        right,
    }
}

fn cell(column: &Column, child: El) -> El {
    let cell = el().min_w(0.0).px(8.0).py(8.0).center_y();
    let cell = match column.fixed {
        Some(w) => cell.w(w),
        None => cell.grow(column.weight),
    };
    cell.child(if column.right {
        row().w_full().justify_end().child(child)
    } else {
        row().w_full().child(child)
    })
}

fn grid_header(kit: &Kit, columns: &[Column]) -> El {
    let mut head = row()
        .w_full()
        .px(8.0)
        .border_sides([1.0, 0.0, 1.0, 0.0], kit.c.border_muted);
    for column in columns {
        head = head.child(cell(
            column,
            text((column.title)().to_uppercase())
                .font(TextStyle::new(10.0, 600.0))
                .color(kit.c.text_faint)
                .truncate(),
        ));
    }
    head
}

fn grid_row(kit: &Kit, columns: &[Column], cells: Vec<El>) -> El {
    let mut line = row()
        .w_full()
        .px(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.alpha(kit.c.border_muted, 0.7))
        .hover(kit.alpha(kit.c.hover, 0.5));
    for (column, child) in columns.iter().zip(cells) {
        line = line.child(cell(column, child));
    }
    line
}

fn mono(kit: &Kit, value: String, color: Color) -> El {
    let _ = kit;
    text(value)
        .font(TextStyle::new(12.0, 400.0).mono())
        .color(color)
        .nowrap()
}

fn history_table(kit: &Kit, history: Option<&History>) -> El {
    let columns = [
        col_w(|| jsx!("Process"), 24.0, false),
        fixed_w(|| jsx!("Category"), 104.0, false),
        col_w(|| jsx!("CPU Time"), 10.0, true),
        col_w(|| jsx!("Peak CPU"), 10.0, true),
        col_w(|| jsx!("Peak Mem"), 11.0, true),
        col_w(|| jsx!("Read"), 11.0, true),
        col_w(|| jsx!("Write"), 11.0, true),
        col_w(|| jsx!("Samples"), 7.0, true),
        col_w(|| jsx!("PID"), 5.0, true),
    ];
    let processes: &[ProcessSummary] = history.map_or(&[][..], |h| h.top_processes.as_slice());
    let mut table = col().w_full().child(grid_header(kit, &columns));
    if processes.is_empty() {
        table = table.child(
            el().w_full().px(20.0).py(16.0).child(
                text(jsx!("No retained process samples in this window."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        );
    }
    for p in processes {
        let name = if p.name.is_empty() {
            &p.command
        } else {
            &p.name
        };
        let tip = if p.command.is_empty() {
            p.name.clone()
        } else {
            p.command.clone()
        };
        table = table.child(grid_row(
            kit,
            &columns,
            vec![
                text(name)
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .truncate()
                    .help(tip),
                text(category_label(p.category))
                    .font(TextStyle::new(11.0, 400.0))
                    .color(kit.c.text_muted)
                    .truncate(),
                mono(
                    kit,
                    format_cpu_time(p.cpu_time_ms as f64 / 1_000.0),
                    kit.c.text_base,
                ),
                mono(kit, format!("{:.1}%", p.max_cpu_percent), kit.c.text_base),
                mono(kit, format_bytes(p.peak_rss_bytes), kit.c.text_base),
                mono(kit, format_bytes(p.io_read_bytes), kit.c.info.fg),
                mono(kit, format_bytes(p.io_write_bytes), kit.c.warning.fg),
                mono(kit, p.sample_count.to_string(), kit.c.text_muted),
                mono(kit, p.pid.to_string(), kit.c.text_muted),
            ],
        ));
    }
    table
}

fn timeline_section(state: &AppState, kit: &Kit) -> El {
    let history = state.diagnostics.processes.history.as_ref();
    let actions = row()
        .gap(8.0)
        .center_y()
        .child(window_toggle(state, kit))
        .child(header_icon(
            kit,
            "diagnostics-refresh-history",
            &icons::REFRESH,
            &t!("Refresh resource history"),
            false,
            |state, _| {
                let index = state.diagnostics.processes.window;
                state.set_history_window(index);
            },
        ));
    card_section_icon(
        kit,
        "diagnostics-resource-timeline",
        &t!("Resource timeline"),
        Some(&icons::HARD_DRIVE),
        Some(actions),
        col()
            .w_full()
            .child(chart(kit, history))
            .child(
                el().w_full()
                    .border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted),
            )
            .child(history_table(kit, history)),
    )
}

// ---- Live process tree ----

fn text_button(
    kit: &Kit,
    key: String,
    label: &'static str,
    tip: String,
    color: Color,
    disabled: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let button = el()
        .key(key)
        .role("button")
        .label(tip.clone())
        .help(tip)
        .focusable(true)
        .h(20.0)
        .px(6.0)
        .center()
        .radius(4.0)
        .child(
            text(label)
                .font(TextStyle::new(11.0, 500.0))
                .color(color)
                .nowrap(),
        );
    if disabled {
        button.dim(0.5)
    } else {
        button.hover(kit.c.hover).on_press(on_press)
    }
}

fn name_cell(kit: &Kit, p: &ProcessEntry, collapsed: bool) -> El {
    let key = (p.pid, p.start_time_ms);
    let name = p.display_name();
    let dot = match p.category {
        ProcessCategory::Server => rune::color::hex("#8b5cf6").unwrap_or(kit.c.text_accent),
        ProcessCategory::ServerChild => kit.c.success.icon,
    };
    let chevron = if p.child_pids.is_empty() {
        el().size(20.0, 20.0)
    } else {
        el().key(format!("diagnostics-collapse-{}", p.pid))
            .role("button")
            .label(if collapsed {
                t!("Expand {name}", name = name.clone())
            } else {
                t!("Collapse {name}", name = name.clone())
            })
            .focusable(true)
            .size(20.0, 20.0)
            .center()
            .radius(4.0)
            .hover(kit.c.hover)
            .on_press(move |state: &mut AppState| {
                let set = &mut state.diagnostics.processes.collapsed;
                if !set.remove(&key) {
                    set.insert(key);
                }
            })
            .child(
                rune::icon(
                    if collapsed {
                        &icons::CHEVRON_RIGHT
                    } else {
                        &icons::CHEVRON_DOWN
                    },
                    14.0,
                )
                .color(kit.c.icon_muted),
            )
    };
    let tip = if p.command.is_empty() {
        p.name.clone()
    } else {
        p.command.clone()
    };
    row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .pl(p.depth.min(7) as f32 * 10.0)
        .child(chevron)
        .child(el().size(6.0, 6.0).radius(3.0).fill(dot))
        .child(
            text(name)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(tip),
        )
}

fn kill_cell(state: &AppState, kit: &Kit, p: &ProcessEntry) -> El {
    if p.category != ProcessCategory::ServerChild {
        return text("-")
            .font(TextStyle::new(11.0, 400.0))
            .color(kit.alpha(kit.c.text_faint, 0.7));
    }
    let id = (p.pid, p.start_time_ms);
    let busy = state.diagnostics.processes.signaling.contains(&id);
    let (pid, start) = id;
    row()
        .gap(6.0)
        .child(text_button(
            kit,
            format!("diagnostics-int-{pid}"),
            "INT",
            t!("Send SIGINT"),
            kit.c.text_muted,
            busy,
            move |state| state.signal_process_now(pid, start, ProcessSignal::Interrupt),
        ))
        .child(text_button(
            kit,
            format!("diagnostics-kill-{pid}"),
            "KILL",
            t!("Send SIGKILL"),
            kit.c.danger.fg,
            busy,
            move |state| state.diagnostics.processes.confirm_kill = Some((pid, start)),
        ))
}

fn tree_table(state: &AppState, kit: &Kit, snapshot: Option<&ProcessSnapshot>) -> El {
    let columns = [
        col_w(|| jsx!("Process"), 20.0, false),
        fixed_w(|| jsx!("Category"), 104.0, false),
        col_w(|| jsx!("CPU"), 6.0, true),
        col_w(|| jsx!("CPU Time"), 8.0, true),
        col_w(|| jsx!("Memory"), 8.0, true),
        col_w(|| jsx!("Read/s"), 9.0, true),
        col_w(|| jsx!("Write/s"), 9.0, true),
        col_w(|| jsx!("Read Total"), 10.0, true),
        col_w(|| jsx!("Write Total"), 10.0, true),
        col_w(|| jsx!("PID"), 6.0, true),
        Column {
            title: || jsx!("Kill"),
            weight: 0.0,
            fixed: Some(88.0),
            right: true,
        },
    ];
    let panel = &state.diagnostics.processes;
    let processes = snapshot.map_or(&[][..], |s| s.processes.as_slice());
    let visible = visible_processes(processes, &panel.collapsed);
    let semantics = if cfg!(windows) {
        t!("All I/O bytes")
    } else {
        t!("Storage bytes")
    };
    let mut table = col().w_full().child(grid_header(kit, &columns));
    if visible.is_empty() {
        table = table.child(
            el().w_full().px(20.0).py(16.0).child(
                text(jsx!("Waiting for the process monitor."))
                    .font(kit.ty.small)
                    .color(kit.c.text_muted),
            ),
        );
    }
    for p in visible {
        let collapsed = panel.collapsed.contains(&(p.pid, p.start_time_ms));
        table = table.child(grid_row(
            kit,
            &columns,
            vec![
                name_cell(kit, p, collapsed),
                text(category_label(p.category))
                    .font(TextStyle::new(11.0, 400.0))
                    .color(kit.c.text_muted)
                    .truncate(),
                mono(kit, format!("{:.1}%", p.cpu_percent), kit.c.text_base),
                mono(
                    kit,
                    format_cpu_time(p.cpu_time_ms as f64 / 1_000.0),
                    kit.c.text_base,
                ),
                mono(kit, format_bytes(p.resident_bytes), kit.c.text_base),
                mono(kit, format_rate(p.io_read_bytes_per_second), kit.c.info.fg),
                mono(
                    kit,
                    format_rate(p.io_write_bytes_per_second),
                    kit.c.warning.fg,
                ),
                mono(kit, format_bytes(p.io_read_bytes), kit.c.text_muted),
                mono(kit, format_bytes(p.io_write_bytes), kit.c.text_muted).help(semantics.clone()),
                mono(kit, p.pid.to_string(), kit.c.text_muted),
                kill_cell(state, kit, p),
            ],
        ));
    }
    table
}

fn tree_section(state: &AppState, kit: &Kit) -> El {
    let snapshot = state.diagnostics.processes.snapshot.as_deref();
    let action = snapshot.map(|_| {
        row()
            .gap(4.0)
            .child(
                text(jsx!("Identity: "))
                    .font(TextStyle::new(11.0, 400.0))
                    .color(kit.alpha(kit.c.text_faint, 0.85)),
            )
            .child(
                text(jsx!("PID + start time"))
                    .font(TextStyle::new(11.0, 400.0).mono())
                    .color(kit.alpha(kit.c.text_faint, 0.85)),
            )
    });
    card_section_icon(
        kit,
        "diagnostics-process-tree",
        &t!("Live process tree"),
        Some(&icons::CPU),
        action,
        tree_table(state, kit, snapshot),
    )
}

/// T3 asks before sending SIGKILL: "This cannot be handled by the process."
pub(crate) fn kill_dialog(state: &AppState, kit: &Kit, overlays: &mut Vec<El>) {
    let Some((pid, start)) = state.diagnostics.processes.confirm_kill else {
        return;
    };
    let actions = row()
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .justify_end()
        .child(
            Button::new(jsx!("Cancel"))
                .variant(ButtonVariant::Outline)
                .on_press(|state: &mut AppState| state.diagnostics.processes.confirm_kill = None)
                .build(kit)
                .key("diagnostics-kill-cancel"),
        )
        .child(
            Button::new(t!("Send SIGKILL"))
                .variant(ButtonVariant::Danger)
                .on_press(move |state: &mut AppState| {
                    state.diagnostics.processes.confirm_kill = None;
                    state.signal_process_now(pid, start, ProcessSignal::Kill);
                })
                .build(kit)
                .key("diagnostics-kill-confirm"),
        );
    Dialog::new(
        "diagnostics-kill",
        t!(
            "Send SIGKILL to process {pid}? This cannot be handled by the process.",
            pid = pid
        ),
    )
    .width(460.0)
    .fit()
    .open(true)
    .on_close(|state: &mut AppState| state.diagnostics.processes.confirm_kill = None)
    .child(actions)
    .build(kit, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pid: u32, ppid: u32, depth: u32) -> ProcessEntry {
        ProcessEntry {
            pid,
            start_time_ms: pid as u64,
            ppid,
            child_pids: Vec::new(),
            depth,
            name: format!("p{pid}"),
            command: String::new(),
            status: String::new(),
            category: ProcessCategory::ServerChild,
            cpu_percent: 0.0,
            cpu_time_ms: 0,
            resident_bytes: 0,
            peak_resident_bytes: 0,
            virtual_bytes: 0,
            io_read_bytes: 0,
            io_write_bytes: 0,
            io_read_bytes_per_second: 0.0,
            io_write_bytes_per_second: 0.0,
            run_time_ms: 0,
            first_seen_ms: 0,
        }
    }

    #[test]
    fn cpu_time_picks_the_unit_after_rounding() {
        assert_eq!(format_cpu_time(0.0), "0s");
        assert_eq!(format_cpu_time(1.5), "1.50s");
        assert_eq!(format_cpu_time(5.0), "5s");
        assert_eq!(format_cpu_time(12.34), "12.3s");
        assert_eq!(format_cpu_time(59.97), "1m");
        assert_eq!(format_cpu_time(90.0), "1.50m");
        assert_eq!(format_cpu_time(3_600.0), "1h");
        // T3 only trims a zero fraction, so 1.50 stays.
        assert_eq!(format_cpu_time(5_400.0), "1.50h");
    }

    #[test]
    fn sampling_status_reads_like_t3() {
        assert_eq!(format_sampling_status(0), "Sampling on demand");
        assert_eq!(format_sampling_status(500), "Sampling every 500 ms");
        assert_eq!(format_sampling_status(1_000), "Sampling every 1 second");
        assert_eq!(format_sampling_status(5_000), "Sampling every 5 seconds");
        assert_eq!(format_sampling_status(1_500), "Sampling every 1.5 seconds");
    }

    #[test]
    fn bars_keep_a_visible_minimum_and_scale_to_the_max() {
        assert_eq!(bar_share(0.0, 100.0, 2.0), 0.0);
        assert!((bar_share(0.1, 100.0, 2.0) - 0.02).abs() < 1e-9);
        assert!((bar_share(50.0, 100.0, 2.0) - 0.5).abs() < 1e-9);
        // The scale never drops under 1, so tiny values do not fill the chart.
        assert!((bar_share(0.5, 0.0, 1.0) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn collapsing_a_row_hides_what_is_under_it() {
        let processes = vec![
            entry(1, 0, 0),
            entry(2, 1, 1),
            entry(3, 2, 2),
            entry(4, 3, 3),
            entry(5, 1, 1),
        ];
        let shown = |collapsed: &[u32]| -> Vec<u32> {
            let set = collapsed.iter().map(|p| (*p, *p as u64)).collect();
            visible_processes(&processes, &set)
                .iter()
                .map(|p| p.pid)
                .collect()
        };
        assert_eq!(shown(&[]), vec![1, 2, 3, 4, 5]);
        assert_eq!(shown(&[2]), vec![1, 2, 5]);
        assert_eq!(shown(&[1]), vec![1]);
        assert_eq!(shown(&[3]), vec![1, 2, 3, 5]);
    }

    #[test]
    fn rates_use_t3_byte_units() {
        assert_eq!(format_rate(0.0), "0 B/s");
        assert_eq!(format_rate(1_536.0), "1.50 KB/s");
    }
}
