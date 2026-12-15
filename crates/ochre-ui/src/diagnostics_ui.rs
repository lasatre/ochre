//! T3's Diagnostics page (`DiagnosticsSettings.tsx`): a sub-page of Maintenance whose sections
//! read the local trace file. The process-monitor sections go above the trace ones in `sections`.

use ochre_i18n::{jsx, t};
use std::collections::HashSet;
use std::time::Duration;

use ochre_wire::method;
use ochre_wire::trace_diagnostics::TraceDiagnostics;
use rune::{El, TextStyle, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Spinner};

use crate::app::{AppState, Incoming};
use crate::icons;

/// T3's `max-w-6xl` page less its side padding.
pub(crate) const PAGE_WIDTH: f32 = 1104.0;

/// The Diagnostics sub-page's state.
#[derive(Default)]
pub(crate) struct DiagnosticsPage {
    pub(crate) open: bool,
    seq: u64,
    loading: bool,
    data: Option<TraceDiagnostics>,
    open_error: Option<String>,
    expanded: HashSet<String>,
    copied: Option<String>,
    pub(crate) processes: crate::process_monitor_ui::ProcessPanel,
}

impl AppState {
    pub(crate) fn open_diagnostics(&mut self) {
        self.diagnostics.open = true;
        self.load_trace_diagnostics();
    }

    pub(crate) fn close_diagnostics(&mut self) {
        let page = &mut *self.diagnostics;
        page.open = false;
        page.seq += 1;
        page.loading = false;
        page.data = None;
        page.open_error = None;
        page.expanded.clear();
        page.copied = None;
    }

    /// Reads the trace files off the UI thread; the shown tables stay until it answers.
    pub(crate) fn load_trace_diagnostics(&mut self) {
        let page = &mut *self.diagnostics;
        page.seq += 1;
        page.loading = true;
        let (client, seq) = (self.client.clone(), page.seq);
        self.spawn_message(async move {
            let data = client
                .call::<method::TraceDiagnosticsMethod>(Default::default())
                .await;
            Incoming::TraceDiagnostics {
                seq,
                data: Box::new(
                    data.unwrap_or_else(|error| TraceDiagnostics::failed(&error.to_string())),
                ),
            }
        });
    }

    pub(crate) fn trace_diagnostics_loaded(&mut self, seq: u64, data: TraceDiagnostics) {
        let page = &mut *self.diagnostics;
        if page.open && page.seq == seq {
            page.loading = false;
            page.data = Some(data);
        }
    }

    fn copied_trace_id(&mut self, cell: String) {
        self.diagnostics.copied = Some(cell.clone());
        self.spawn_message(async move {
            tokio::time::sleep(Duration::from_millis(1_200)).await;
            Incoming::TraceIdCopyDone(cell)
        });
    }

    pub(crate) fn trace_id_copy_done(&mut self, cell: String) {
        if self.diagnostics.copied.as_deref() == Some(&cell) {
            self.diagnostics.copied = None;
        }
    }
}

/// T3's `formatDiagnosticsDuration`.
pub(crate) fn format_duration(value: f64) -> String {
    let milliseconds = value.round();
    if milliseconds < 1_000.0 {
        return format!("{milliseconds} ms");
    }
    let seconds = if value >= 10_000.0 {
        format!("{:.1}", value / 1_000.0)
    } else {
        format!("{:.2}", value / 1_000.0)
    };
    let trimmed = match seconds.split_once('.') {
        Some((whole, fraction)) if fraction.bytes().all(|b| b == b'0') => whole,
        _ => &seconds,
    };
    format!("{trimmed} s")
}

/// T3's `shortenTraceId`.
pub(crate) fn shorten_trace_id(trace_id: &str) -> String {
    let chars: Vec<char> = trace_id.chars().collect();
    if chars.len() <= 32 {
        return trace_id.to_owned();
    }
    let head: String = chars[..18].iter().collect();
    let tail: String = chars[chars.len() - 10..].iter().collect();
    format!("{head}...{tail}")
}

/// `Intl.NumberFormat`'s grouping for whole numbers, in the user's locale.
fn format_count(value: u64) -> String {
    ochre_i18n::format::Formats::current().integer(value as i64)
}

/// T3's `DiagnosticsLastChecked` text.
fn checked_label(read_at: Option<&str>, now: i64) -> String {
    let Some(read_at) = read_at else {
        return jsx!("Checking");
    };
    let label = crate::diff_sources::relative_time(read_at, now);
    if label.is_empty() {
        jsx!("Checked unavailable")
    } else {
        t!("Checked {time}", time = label)
    }
}

fn ended(iso: &str, now: i64) -> String {
    crate::diff_sources::relative_time(iso, now).replace(' ', "\u{a0}")
}

// ---- The Maintenance page's entry ----

/// T3's Maintenance "Diagnostics" section.
pub(crate) fn entry_section(kit: &Kit) -> El {
    crate::settings_view::section(
        kit,
        &t!("Diagnostics"),
        &t!("Logs and traces Ochre keeps on this machine."),
        vec![crate::settings_view::settings_row(
            kit,
            &t!("Diagnostics"),
            Some(&t!(
                "Inspect processes, resource use, and logs on this environment."
            )),
            Button::new(jsx!("View diagnostics"))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(|state: &mut AppState| state.open_diagnostics())
                .build(kit)
                .key("settings-view-diagnostics"),
        )],
    )
}

/// T3's `SettingsBreadcrumb`: "Settings > Diagnostics".
pub(crate) fn breadcrumb(kit: &Kit) -> El {
    row()
        .key("settings-breadcrumb")
        .gap(6.0)
        .center_y()
        .child(text(t!("Settings")).font(kit.ty.ui).color(kit.c.text_muted))
        .child(rune::icon(&icons::CHEVRON_RIGHT, 12.0).color(kit.c.icon_faint))
        .child(
            text(t!("Diagnostics"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
}

// ---- The page ----

pub(crate) fn page(state: &AppState, kit: &Kit) -> El {
    let mut page = col().key("diagnostics-page").w_full().gap(40.0);
    for section in sections(state, kit) {
        page = page.child(section);
    }
    page
}

fn sections(state: &AppState, kit: &Kit) -> Vec<El> {
    let data = state.diagnostics.data.as_ref();
    let loading = state.diagnostics.loading && data.is_none();
    let now = chrono::Utc::now().timestamp_millis();
    let mut sections = crate::process_monitor_ui::sections(state, kit, now);
    sections.extend([
        trace_section(state, kit, now),
        latest_failures(state, kit, data, loading, now),
        common_failures(state, kit, data, loading, now),
        slowest_spans(state, kit, data, loading, now),
        span_logs(state, kit, data, loading, now),
        top_span_names(state, kit, data, loading),
    ]);
    sections
}

/// T3's `SettingsSection`: a title with header actions over a bordered card.
fn card_section(kit: &Kit, key: &'static str, title: &str, action: Option<El>, body: El) -> El {
    card_section_icon(kit, key, title, None, action, body)
}

/// [`card_section`] with the icon some of T3's sections put before the title.
pub(crate) fn card_section_icon(
    kit: &Kit,
    key: &'static str,
    title: &str,
    icon: Option<&'static rune::Icon>,
    action: Option<El>,
    body: El,
) -> El {
    col()
        .key(key)
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .min_h(28.0)
                .px(12.0)
                .gap(16.0)
                .center_y()
                .children(icon.map(|icon| rune::icon(icon, 16.0).color(kit.c.icon_muted)))
                .child(
                    text(title)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .truncate(),
                )
                .children(action),
        )
        .child(
            col()
                .w_full()
                .radius(kit.radius.xl)
                .border(1.0, kit.c.border_muted)
                .fill(kit.c.layer_01)
                .child(body),
        )
}

pub(crate) fn header_icon(
    kit: &Kit,
    key: &'static str,
    icon: &'static rune::Icon,
    label: &str,
    busy: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    el().key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .size(24.0, 24.0)
        .center()
        .radius(kit.radius.sm)
        .focusable(true)
        .hover(kit.c.hover)
        .on_press_tx(on_press)
        .child(if busy {
            Spinner::new().size(12.0).color(kit.c.icon_muted).build(kit)
        } else {
            rune::icon(icon, 14.0).color(kit.c.icon_muted)
        })
}

#[derive(Clone, Copy, PartialEq)]
enum Tone {
    Plain,
    Warning,
    Danger,
}

fn stat_block(
    kit: &Kit,
    label: &str,
    value: String,
    tone: Tone,
    tip: Option<String>,
    divider: bool,
) -> El {
    let ink = match tone {
        Tone::Plain => kit.c.text_base,
        Tone::Warning => kit.c.warning.fg,
        Tone::Danger => kit.c.danger.fg,
    };
    let mut block = col()
        .grow(1.0)
        .min_w(0.0)
        .px(20.0)
        .py(12.0)
        .gap(4.0)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(
                    text(label.to_uppercase())
                        .font(TextStyle::new(11.0, 500.0))
                        .color(kit.c.text_faint)
                        .truncate(),
                )
                .children(tip.map(|tip| {
                    el().help(tip)
                        .size(14.0, 14.0)
                        .center()
                        .child(rune::icon(&icons::INFO, 12.0).color(kit.c.icon_faint))
                })),
        )
        .child(
            text(value)
                .font(TextStyle::new(18.0, 600.0).mono())
                .color(ink)
                .truncate(),
        );
    if divider {
        block = block.border_sides([0.0, 0.0, 0.0, 1.0], kit.c.border_muted);
    }
    block
}

fn strip(kit: &Kit, warning: bool, message: String) -> El {
    let ink = if warning {
        kit.c.warning.fg
    } else {
        kit.c.danger.fg
    };
    row()
        .gap(8.0)
        .items_start()
        .child(rune::icon(&icons::ALERT, 14.0).color(ink))
        .child(
            text(message)
                .font(kit.ty.small)
                .color(ink)
                .wrap()
                .grow(1.0)
                .min_w(0.0),
        )
}

fn trace_section(state: &AppState, kit: &Kit, now: i64) -> El {
    let page = &*state.diagnostics;
    let data = page.data.as_ref();
    let count = |value: Option<u64>| value.map_or_else(|| "...".to_owned(), format_count);
    let tone = |value: Option<u64>, tone| match value {
        Some(n) if n > 0 => tone,
        _ => Tone::Plain,
    };
    let tip = match data {
        Some(d) => t!(
            "Spans with a duration of {duration} or longer.",
            duration = format_duration(d.slow_span_threshold_ms as f64)
        ),
        None => t!("Spans at or above the configured slow-span threshold."),
    };
    let stats = row()
        .w_full()
        .child(stat_block(
            kit,
            &t!("Spans"),
            count(data.map(|d| d.record_count)),
            Tone::Plain,
            None,
            false,
        ))
        .child(stat_block(
            kit,
            &t!("Failures"),
            count(data.map(|d| d.failure_count)),
            tone(data.map(|d| d.failure_count), Tone::Danger),
            None,
            true,
        ))
        .child(stat_block(
            kit,
            &t!("Slow Spans"),
            count(data.map(|d| d.slow_span_count)),
            tone(data.map(|d| d.slow_span_count), Tone::Warning),
            Some(tip),
            true,
        ))
        .child(stat_block(
            kit,
            &t!("Parse Errors"),
            count(data.map(|d| d.parse_error_count)),
            tone(data.map(|d| d.parse_error_count), Tone::Warning),
            None,
            true,
        ));

    let mut strips = col().w_full().px(20.0).py(12.0).gap(8.0);
    let mut any = false;
    if let Some(message) = &page.open_error {
        strips = strips.child(strip(kit, false, message.clone()));
        any = true;
    }
    if let Some(error) = data.and_then(|d| d.error.as_ref()) {
        let partial = data.and_then(|d| d.partial_failure).unwrap_or(false);
        strips = strips.child(strip(
            kit,
            partial,
            if partial {
                t!(
                    "Some trace files could not be read, so diagnostics may be incomplete. {message}",
                    message = error.message.clone()
                )
            } else {
                error.message.clone()
            },
        ));
        any = true;
    }

    let checked = text(checked_label(data.map(|d| d.read_at.as_str()), now))
        .font(TextStyle::new(11.0, 400.0))
        .color(kit.c.text_faint);
    let actions = row()
        .gap(6.0)
        .center_y()
        .child(checked)
        .child(header_icon(
            kit,
            "diagnostics-open-logs",
            &icons::FOLDER_OPEN,
            &t!("Open logs folder"),
            false,
            |state, tx| {
                let dir = state
                    .client
                    .call_blocking::<method::LogsDir>(Default::default())
                    .map(|dir| std::path::PathBuf::from(dir.path))
                    .unwrap_or_default();
                state.diagnostics.open_error = tx
                    .open_path(dir)
                    .err()
                    .map(|_| t!("Unable to open logs folder."));
            },
        ))
        .child(header_icon(
            kit,
            "diagnostics-refresh-traces",
            &icons::REFRESH,
            &t!("Refresh trace diagnostics"),
            page.loading,
            |state, _| {
                if !state.diagnostics.loading {
                    state.load_trace_diagnostics();
                }
            },
        ));
    card_section(
        kit,
        "diagnostics-trace",
        &t!("Trace Diagnostics"),
        Some(actions),
        col()
            .w_full()
            .child(stats)
            .children(any.then(|| strips.border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted))),
    )
}

// ---- Tables ----

fn table(kit: &Kit, headers: &[(String, f32)], rows: Vec<Vec<El>>) -> El {
    let cell = |weight: f32, child: El| el().grow(weight).min_w(0.0).px(16.0).py(12.0).child(child);
    let mut head = row()
        .w_full()
        .px(4.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], kit.c.border_muted);
    for (title, weight) in headers {
        head = head.child(
            el().grow(*weight).min_w(0.0).px(16.0).py(10.0).child(
                text(title.to_uppercase())
                    .font(TextStyle::new(11.0, 600.0))
                    .color(kit.c.text_faint)
                    .nowrap(),
            ),
        );
    }
    let mut out = col().w_full().child(head);
    for (index, cells) in rows.into_iter().enumerate() {
        let mut line = row().w_full().px(4.0);
        if index > 0 {
            line = line.border_sides([1.0, 0.0, 0.0, 0.0], kit.c.border_muted);
        }
        for ((_, weight), child) in headers.iter().zip(cells) {
            line = line.child(cell(*weight, child));
        }
        out = out.child(line);
    }
    out
}

fn empty_rows(kit: &Kit, label: String) -> El {
    el().w_full()
        .px(20.0)
        .py(16.0)
        .child(text(label).font(kit.ty.small).color(kit.c.text_muted))
}

fn name_cell(kit: &Kit, name: &str) -> El {
    text(name)
        .font(kit.ty.small_medium)
        .color(kit.c.text_base)
        .wrap()
}

fn mono_cell(kit: &Kit, value: String, muted: bool) -> El {
    text(value)
        .font(TextStyle::new(12.0, 400.0).mono())
        .color(if muted {
            kit.c.text_muted
        } else {
            kit.c.text_base
        })
        .nowrap()
}

/// T3's `ExpandableText`: long or multi-line text clamps with a "show full" toggle.
fn expandable(
    state: &AppState,
    kit: &Kit,
    id: String,
    body: &str,
    lines: usize,
    expand_label: String,
) -> El {
    let can_expand = body.chars().count() > 180 || body.contains('\n');
    let open = state.diagnostics.expanded.contains(&id);
    let shown = text(body).font(kit.ty.small).color(kit.c.text_muted);
    let toggle_id = id.clone();
    col()
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(if can_expand && !open {
            shown.max_lines(lines)
        } else {
            shown.wrap()
        })
        .children(can_expand.then(|| {
            let label = if open { t!("Show less") } else { expand_label };
            el().key(format!("diagnostics-expand-{id}"))
                .role("button")
                .label(label.clone())
                .focusable(true)
                .self_start()
                .radius(4.0)
                .hover(kit.c.hover)
                .on_press(move |state: &mut AppState| {
                    let expanded = &mut state.diagnostics.expanded;
                    if !expanded.remove(&toggle_id) {
                        expanded.insert(toggle_id.clone());
                    }
                })
                .child(
                    text(label)
                        .font(TextStyle::new(11.0, 500.0))
                        .color(kit.c.text_faint),
                )
        }))
}

/// T3's `TraceIdCell`: the shortened id (full on hover) and a copy button.
fn trace_cell(state: &AppState, kit: &Kit, cell: String, trace_id: &str) -> El {
    let copied = state.diagnostics.copied.as_deref() == Some(&cell);
    let id = trace_id.to_owned();
    let key = format!("diagnostics-copy-{cell}");
    row()
        .w_full()
        .gap(8.0)
        .items_start()
        .child(
            text(shorten_trace_id(trace_id))
                .font(TextStyle::new(11.0, 400.0).mono())
                .color(kit.c.text_muted)
                .truncate()
                .grow(1.0)
                .min_w(0.0)
                .help(trace_id),
        )
        .child(
            el().key(key)
                .role("button")
                .label(if copied {
                    t!("Copied trace ID")
                } else {
                    t!("Copy trace ID")
                })
                .help(if copied {
                    t!("Copied")
                } else {
                    t!("Copy full trace ID")
                })
                .size(20.0, 20.0)
                .center()
                .radius(4.0)
                .focusable(true)
                .hover(kit.c.hover)
                .on_press_tx(move |state: &mut AppState, tx: &mut Tx| {
                    tx.copy(id.clone());
                    state.copied_trace_id(cell.clone());
                })
                .child(
                    rune::icon(if copied { &icons::CHECK } else { &icons::COPY }, 12.0)
                        .color(kit.c.icon_muted),
                ),
        )
}

fn latest_failures(
    state: &AppState,
    kit: &Kit,
    data: Option<&TraceDiagnostics>,
    loading: bool,
    now: i64,
) -> El {
    let failures = data.map(|d| d.latest_failures.as_slice()).unwrap_or(&[]);
    let body = if failures.is_empty() {
        empty_rows(
            kit,
            if loading {
                t!("Loading failures...")
            } else {
                t!("No failed spans found.")
            },
        )
    } else {
        let rows = failures
            .iter()
            .enumerate()
            .map(|(i, f)| {
                vec![
                    name_cell(kit, &f.name),
                    expandable(
                        state,
                        kit,
                        format!("latest-{i}"),
                        &f.cause,
                        3,
                        t!("Show full error"),
                    ),
                    mono_cell(kit, format_duration(f.duration_ms), false),
                    mono_cell(kit, ended(&f.ended_at, now), true),
                ]
            })
            .collect();
        table(
            kit,
            &[
                (t!("Span"), 30.0),
                (t!("Cause"), 40.0),
                (t!("Duration"), 12.0),
                (t!("Ended"), 12.0),
            ],
            rows,
        )
    };
    card_section(
        kit,
        "diagnostics-latest-failures",
        &t!("Latest Failures"),
        None,
        body,
    )
}

fn common_failures(
    state: &AppState,
    kit: &Kit,
    data: Option<&TraceDiagnostics>,
    loading: bool,
    now: i64,
) -> El {
    let failures = data.map(|d| d.common_failures.as_slice()).unwrap_or(&[]);
    let body = if failures.is_empty() {
        empty_rows(
            kit,
            if loading {
                t!("Loading failure groups...")
            } else {
                t!("No repeated failures found.")
            },
        )
    } else {
        let rows = failures
            .iter()
            .enumerate()
            .map(|(i, f)| {
                vec![
                    name_cell(kit, &f.name),
                    mono_cell(kit, format_count(f.count), false),
                    expandable(
                        state,
                        kit,
                        format!("common-{i}"),
                        &f.cause,
                        3,
                        t!("Show full error"),
                    ),
                    mono_cell(kit, ended(&f.last_seen_at, now), true),
                ]
            })
            .collect();
        table(
            kit,
            &[
                (t!("Span"), 30.0),
                (t!("Count"), 8.0),
                (t!("Cause"), 46.0),
                (t!("Last Seen"), 12.0),
            ],
            rows,
        )
    };
    card_section(
        kit,
        "diagnostics-common-failures",
        &t!("Most Common Failures"),
        None,
        body,
    )
}

fn slowest_spans(
    state: &AppState,
    kit: &Kit,
    data: Option<&TraceDiagnostics>,
    loading: bool,
    now: i64,
) -> El {
    let spans = data.map(|d| d.slowest_spans.as_slice()).unwrap_or(&[]);
    let body = if spans.is_empty() {
        empty_rows(
            kit,
            if loading {
                t!("Loading slow spans...")
            } else {
                t!("No spans found.")
            },
        )
    } else {
        let rows = spans
            .iter()
            .enumerate()
            .map(|(i, s)| {
                vec![
                    name_cell(kit, &s.name),
                    mono_cell(kit, format_duration(s.duration_ms), false),
                    mono_cell(kit, ended(&s.ended_at, now), true),
                    trace_cell(state, kit, format!("slow-{i}"), &s.trace_id),
                ]
            })
            .collect();
        table(
            kit,
            &[
                (t!("Span"), 44.0),
                (t!("Duration"), 14.0),
                (t!("Ended"), 12.0),
                (t!("Trace"), 30.0),
            ],
            rows,
        )
    };
    card_section(
        kit,
        "diagnostics-slowest-spans",
        &t!("Slowest Spans"),
        None,
        body,
    )
}

fn level_pill(kit: &Kit, level: &str) -> El {
    row().items_start().child(
        el().px(6.0).py(2.0).radius(4.0).fill(kit.c.layer_03).child(
            text(level.to_uppercase())
                .font(TextStyle::new(11.0, 500.0).mono())
                .color(kit.c.text_base)
                .nowrap(),
        ),
    )
}

fn span_logs(
    state: &AppState,
    kit: &Kit,
    data: Option<&TraceDiagnostics>,
    loading: bool,
    now: i64,
) -> El {
    let events = data
        .map(|d| d.latest_warning_and_error_logs.as_slice())
        .unwrap_or(&[]);
    let body = if events.is_empty() {
        empty_rows(
            kit,
            if loading {
                t!("Loading recent logs...")
            } else {
                t!("No warnings or errors found.")
            },
        )
    } else {
        let rows = events
            .iter()
            .enumerate()
            .map(|(i, e)| {
                vec![
                    mono_cell(kit, ended(&e.seen_at, now), true),
                    level_pill(kit, &e.level),
                    text(&e.span_name)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .truncate(),
                    expandable(
                        state,
                        kit,
                        format!("log-{i}"),
                        &e.message,
                        2,
                        t!("Show full message"),
                    ),
                    trace_cell(state, kit, format!("log-{i}"), &e.trace_id),
                ]
            })
            .collect();
        table(
            kit,
            &[
                (jsx!("Time"), 11.0),
                (jsx!("Level"), 9.0),
                (jsx!("Span"), 24.0),
                (jsx!("Message"), 26.0),
                (jsx!("Trace"), 30.0),
            ],
            rows,
        )
    };
    card_section(kit, "diagnostics-span-logs", &t!("Span Logs"), None, body)
}

fn top_span_names(
    _state: &AppState,
    kit: &Kit,
    data: Option<&TraceDiagnostics>,
    loading: bool,
) -> El {
    let spans = data.map(|d| d.top_spans_by_count.as_slice()).unwrap_or(&[]);
    let body = if spans.is_empty() {
        empty_rows(
            kit,
            if loading {
                t!("Loading span names...")
            } else {
                t!("No spans found.")
            },
        )
    } else {
        let rows = spans
            .iter()
            .map(|s| {
                vec![
                    name_cell(kit, &s.name),
                    mono_cell(kit, format_count(s.count), false),
                    mono_cell(kit, format_count(s.failure_count), false),
                    mono_cell(kit, format_duration(s.average_duration_ms), false),
                    mono_cell(kit, format_duration(s.max_duration_ms), false),
                ]
            })
            .collect();
        table(
            kit,
            &[
                (t!("Span"), 48.0),
                (t!("Count"), 13.0),
                (t!("Failures"), 13.0),
                (t!("Average"), 13.0),
                (t!("Max"), 13.0),
            ],
            rows,
        )
    };
    card_section(
        kit,
        "diagnostics-top-spans",
        &t!("Top Span Names"),
        None,
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_match_t3() {
        assert_eq!(format_duration(0.0), "0 ms");
        assert_eq!(format_duration(12.4), "12 ms");
        assert_eq!(format_duration(999.4), "999 ms");
        assert_eq!(format_duration(1_000.0), "1 s");
        assert_eq!(format_duration(1_234.0), "1.23 s");
        assert_eq!(format_duration(1_500.0), "1.50 s");
        assert_eq!(format_duration(9_994.0), "9.99 s");
        assert_eq!(format_duration(10_000.0), "10 s");
        assert_eq!(format_duration(12_345.0), "12.3 s");
        assert_eq!(format_duration(125_000.0), "125 s");
    }

    #[test]
    fn long_trace_ids_keep_both_ends() {
        let short = "a".repeat(32);
        assert_eq!(shorten_trace_id(&short), short);
        let long: String = ('a'..='z').chain('a'..='h').collect();
        assert_eq!(long.len(), 34);
        assert_eq!(
            shorten_trace_id(&long),
            format!("{}...{}", &long[..18], &long[24..])
        );
    }

    #[test]
    fn counts_group_thousands() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_000), "1,000");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }

    #[test]
    fn last_checked_reads_like_t3() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-03T12:00:00Z")
            .map(|d| d.timestamp_millis())
            .unwrap_or_default();
        assert_eq!(checked_label(None, now), "Checking");
        assert_eq!(
            checked_label(Some("2026-12-03T11:59:50.000Z"), now),
            "Checked just now"
        );
        assert_eq!(
            checked_label(Some("2026-12-03T11:55:00.000Z"), now),
            "Checked 5m ago"
        );
        assert_eq!(checked_label(Some("nonsense"), now), "Checked unavailable");
    }
}
