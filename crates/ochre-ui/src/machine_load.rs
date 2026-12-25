//! T3's Machine load block of the thread details card (`chat/ThreadDetailsMachineLoad.tsx`):
//! CPU, memory and disk on the machine the thread runs on, colored by whether work there
//! stalls. The sampler runs only while the block is on screen; the UI repaints only when a
//! reading differs from the last.

use std::sync::Arc;

use ochre_client::TopicWatch;
use ochre_i18n::t;
use ochre_wire::host_resources::{self, Level, Reading};
use rune::{El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::settings_view::format_bytes;

/// What the block holds while it is on screen.
#[derive(Default)]
pub(crate) struct MachineLoad {
    guard: Option<TopicWatch>,
    seen_seq: u64,
    next_check: f64,
    reading: Option<Arc<Reading>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Normal,
    Warning,
    Error,
}

fn tone_of(level: Level) -> Tone {
    match level {
        Level::Severe => Tone::Error,
        Level::Elevated => Tone::Warning,
        Level::None => Tone::Normal,
    }
}

/// One row, as T3's `UsageRow` shows it.
#[derive(Debug, PartialEq)]
struct Row {
    label: &'static str,
    /// Bar fill from 0 to 100; none hides the bar.
    fill: Option<u32>,
    tone: Tone,
    value: String,
    tooltip: String,
}

fn percent(fraction: f64) -> u32 {
    (fraction.clamp(0.0, 1.0) * 100.0).round() as u32
}

/// T3's rows. CPU and storage stalls both slow work down, so the CPU row carries the worse of
/// the two; the disk row is left out when the volume could not be read.
fn rows(reading: &Reading) -> Vec<Row> {
    let (s, p) = (&reading.snapshot, &reading.pressure);
    let used = s
        .total_memory_bytes
        .saturating_sub(s.available_memory_bytes);
    let cpu_tone = tone_of(p.cpu.max(p.io));
    let mut out = vec![
        Row {
            label: "CPU",
            fill: s.cpu_utilization.map(percent),
            tone: cpu_tone,
            value: s
                .cpu_utilization
                .map_or_else(|| t!("Unavailable"), |u| format!("{}%", percent(u))),
            tooltip: if cpu_tone == Tone::Normal {
                t!(
                    "{count, plural, one {{count} CPU} other {{count} CPUs}}",
                    count = s.cpu_count
                )
            } else {
                t!("Work waits for a free CPU or for the disk, so agents run slowly.")
            },
        },
        Row {
            label: "Memory",
            fill: (s.total_memory_bytes > 0)
                .then(|| percent(used as f64 / s.total_memory_bytes as f64)),
            tone: tone_of(p.memory),
            value: format!(
                "{} / {}",
                format_bytes(used),
                format_bytes(s.total_memory_bytes)
            ),
            tooltip: if p.memory == Level::None {
                t!(
                    "{available} available",
                    available = format_bytes(s.available_memory_bytes)
                )
            } else {
                t!("Agents keep waiting while the system frees up memory.")
            },
        },
    ];
    if let (Some(free), Some(total)) = (s.disk_free_bytes, s.disk_total_bytes)
        && total > 0
    {
        out.push(Row {
            label: "Disk",
            fill: Some(percent(total.saturating_sub(free) as f64 / total as f64)),
            tone: tone_of(p.disk),
            value: t!("{free} free", free = format_bytes(free)),
            tooltip: t!("Where Ochre keeps its data and worktrees"),
        });
    }
    out
}

impl AppState {
    /// Samples the machine while the block is on screen and takes each new reading; returns
    /// whether anything changed.
    pub(crate) fn machine_load_tick(&mut self, tx: &mut Tx) -> bool {
        let a = &self.settings.appearance;
        let visible = self.details_shown()
            && self.thread.is_some()
            && self.page_drawn().is_none()
            && crate::details_items::visible(a, "machineLoad");
        if !visible {
            let held = &mut self.machine_load;
            if held.guard.is_none() && held.reading.is_none() {
                return false;
            }
            // T3 hides the block until a reading arrives, so it starts clean next time.
            **held = MachineLoad::default();
            return true;
        }
        let held = &mut self.machine_load;
        if held.guard.is_none() {
            held.guard = Some(self.client.watch_topic(host_resources::TOPIC));
        }
        let mut changed = false;
        if let Some((_, feed)) = self
            .client
            .topic_as::<host_resources::Feed>(host_resources::TOPIC)
            && feed.seq != held.seen_seq
        {
            held.seen_seq = feed.seq;
            held.reading = feed.reading.map(Arc::new);
            changed = true;
        }
        let clock = self.clock;
        crate::app::wake_every(clock, &mut self.machine_load.next_check, 1.0, tx);
        changed
    }
}

/// The block: none until the first reading arrives.
pub(crate) fn block(state: &AppState, kit: &Kit) -> Option<El> {
    let reading = state.machine_load.reading.as_ref()?;
    let rows = rows(reading);
    let mut out = col().key("thread-details-machine-load").w_full();
    for row_ in rows {
        out = out.child(usage_row(row_, kit));
    }
    Some(out)
}

fn label_text(label: &str) -> String {
    match label {
        "CPU" => t!("CPU", context = "machine load row label"),
        "Memory" => t!("Memory", context = "machine load row label"),
        _ => t!("Disk", context = "machine load row label"),
    }
}

fn usage_row(r: Row, kit: &Kit) -> El {
    let bar_color = match r.tone {
        Tone::Error => kit.c.danger.fg,
        Tone::Warning => kit.c.warning.fg,
        Tone::Normal => kit.c.text_muted,
    };
    let value_color = match r.tone {
        Tone::Error => kit.c.danger.fg,
        Tone::Warning => kit.c.warning.fg,
        Tone::Normal if r.fill.is_some() => kit.c.text_base.alpha(0.8),
        Tone::Normal => kit.c.text_muted,
    };
    let track = kit.c.text_muted.alpha(0.25);
    let bar = match r.fill {
        Some(fill) => rune::canvas_with(move |[w, h], _| {
            let mut s = rune::shape::Shape::new().rounded_rect([0.0, 0.0, w, h], h / 2.0, track);
            if fill > 0 {
                let filled = (w * fill as f32 / 100.0).max(6.0).min(w);
                s = s.rounded_rect([0.0, 0.0, filled, h], h / 2.0, bar_color);
            }
            s
        })
        .grow(1.0)
        .min_w(48.0)
        .h(3.0),
        None => el().grow(1.0),
    };
    row()
        .key(format!("thread-details-machine-{}", r.label.to_lowercase()))
        .role("meter")
        .label(format!("{}: {}", label_text(r.label), r.value))
        .help(r.tooltip)
        .w_full()
        .h(24.0)
        .px(10.0)
        .gap(12.0)
        .center_y()
        .radius(8.0)
        .hover(kit.c.text_base.alpha(0.08))
        .child(
            text(label_text(r.label))
                .font(kit.ty.small)
                .color(kit.c.text_muted)
                .w(46.0),
        )
        .child(bar)
        .child(
            row()
                .w(108.0)
                .child(el().grow(1.0))
                .child(text(r.value).font(kit.ty.small_medium).color(value_color)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ochre_wire::host_resources::{Pressure, Snapshot};

    const GB: u64 = 1024 * 1024 * 1024;

    fn reading(pressure: Pressure, disk: Option<(u64, u64)>) -> Reading {
        Reading {
            snapshot: Snapshot {
                sampled_at_ms: 0,
                cpu_utilization: Some(0.426),
                cpu_count: 8,
                available_memory_bytes: 6 * GB,
                total_memory_bytes: 16 * GB,
                disk_free_bytes: disk.map(|d| d.0),
                disk_total_bytes: disk.map(|d| d.1),
            },
            pressure,
        }
    }

    #[test]
    fn calm_rows_read_like_t3s() {
        let r = rows(&reading(Pressure::default(), Some((120 * GB, 500 * GB))));
        assert_eq!(
            r,
            vec![
                Row {
                    label: "CPU",
                    fill: Some(43),
                    tone: Tone::Normal,
                    value: "43%".into(),
                    tooltip: "8 CPUs".into()
                },
                Row {
                    label: "Memory",
                    fill: Some(63),
                    tone: Tone::Normal,
                    value: "10.0 GB / 16.0 GB".into(),
                    tooltip: "6.00 GB available".into()
                },
                Row {
                    label: "Disk",
                    fill: Some(76),
                    tone: Tone::Normal,
                    value: "120 GB free".into(),
                    tooltip: "Where Ochre keeps its data and worktrees".into()
                },
            ]
        );
    }

    #[test]
    fn pressure_colors_rows_and_changes_their_words() {
        let pressure = Pressure {
            io: Level::Elevated,
            memory: Level::Severe,
            disk: Level::Elevated,
            ..Default::default()
        };
        let r = rows(&reading(pressure, Some((10 * GB, 500 * GB))));
        // Storage waits show on the CPU row.
        assert_eq!(r[0].tone, Tone::Warning);
        assert_eq!(
            r[0].tooltip,
            "Work waits for a free CPU or for the disk, so agents run slowly."
        );
        assert_eq!(r[1].tone, Tone::Error);
        assert_eq!(
            r[1].tooltip,
            "Agents keep waiting while the system frees up memory."
        );
        assert_eq!(r[2].tone, Tone::Warning);
    }

    #[test]
    fn unreadable_values_say_so_or_drop_out() {
        let mut one = reading(Pressure::default(), None);
        one.snapshot.cpu_utilization = None;
        one.snapshot.cpu_count = 1;
        let r = rows(&one);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].fill, r[0].value.as_str()), (None, "Unavailable"));
        assert_eq!(r[0].tooltip, "1 CPU");
    }
}
